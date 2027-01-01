//! Isolated `--vision-worker` subprocess client and server loop for Apple Vision OCR.
//!
//! Routes Vision inference into a short-lived child process (reusing the same
//! executable) that exits automatically after 25 seconds of inactivity so Apple
//! Vision's 50–140 MiB `Espresso`/`BNNS` model buffers are returned to macOS
//! rather than staying resident in the main process.

use std::ffi::c_char;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::MetadataExt;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use apus_core::coords::PhysicalSize;
use objc2::rc::autoreleasepool;

use super::ocr::{
    detect_barcodes_rgba_in_process, recognize_and_detect_barcodes_in_process,
    recognize_rgba_in_process,
};
use crate::error::PlatformError;
use crate::ocr_worker::{
    VISION_WORKER_FLAG, VisionWorkerOp, read_barcode_response, read_response, read_typed_request,
    write_barcode_request, write_barcode_response, write_combined_request, write_request,
    write_response,
};
use crate::traits::{BarcodeDetection, CombinedOcrResult, OcrBlock};

const STDIN_FILENO: i32 = 0;
const STDOUT_FILENO: i32 = 1;
const O_WRONLY: i32 = 0x0001;
const O_NONBLOCK: i32 = 0x0004;
const F_GETFL: i32 = 3;
const F_SETFL: i32 = 4;
const POLLIN: i16 = 0x0001;
const POLLOUT: i16 = 0x0004;
const POLLERR: i16 = 0x0008;
const POLLHUP: i16 = 0x0010;
const POLLNVAL: i16 = 0x0020;
const SIGPIPE: i32 = 13;
const SIG_IGN: usize = 1;

/// Default idle timeout before the isolated `--vision-worker` subprocess exits
/// and returns Vision/Espresso model memory to macOS.
const WORKER_IDLE_TIMEOUT_MS: i32 = 25_000;

/// Resolves the worker idle timeout, allowing bounded overrides in E2E tests
/// via `APUS_VISION_WORKER_IDLE_MS` (`500..=60_000` ms).
fn worker_idle_timeout_ms() -> i32 {
    std::env::var("APUS_VISION_WORKER_IDLE_MS")
        .ok()
        .and_then(|raw| raw.trim().parse::<i32>().ok())
        .map(|ms| ms.clamp(500, 60_000))
        .unwrap_or(WORKER_IDLE_TIMEOUT_MS)
}

/// Single end-to-end IPC deadline covering both request writes and response reads.
const WORKER_REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// Graceful exit wait before sending `SIGKILL` to a Vision worker subprocess.
const WORKER_SHUTDOWN_GRACE: Duration = Duration::from_millis(100);

/// Bounded wait after `SIGKILL` so shutdown can never block indefinitely.
const WORKER_REAP_TIMEOUT: Duration = Duration::from_millis(500);

static WORKER_ENABLED: AtomicBool = AtomicBool::new(false);
static WORKER_CLIENT: OnceLock<Mutex<Option<WorkerHandle>>> = OnceLock::new();
static STARTUP_EXE_IDENTITY: OnceLock<Option<ExeIdentity>> = OnceLock::new();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ExeIdentity {
    dev: u64,
    ino: u64,
    len: u64,
    modified: Option<SystemTime>,
}

impl ExeIdentity {
    fn from_metadata(meta: &fs::Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
            len: meta.len(),
            modified: meta.modified().ok(),
        }
    }
}

fn capture_exe_identity() -> Option<ExeIdentity> {
    let exe = std::env::current_exe().ok()?;
    let meta = fs::metadata(exe).ok()?;
    Some(ExeIdentity::from_metadata(&meta))
}

fn verify_exe_identity(
    expected: Option<ExeIdentity>,
    actual: Option<ExeIdentity>,
) -> io::Result<()> {
    if let Some(expected) = expected
        && actual != Some(expected)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "vision worker executable changed on disk; restart Apus to resume OCR",
        ));
    }
    Ok(())
}

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

// SAFETY: Standard POSIX / Darwin libc syscall declarations matching LP64 macOS ABI.
unsafe extern "C" {
    fn dup(fildes: i32) -> i32;
    fn dup2(fildes: i32, fildes2: i32) -> i32;
    fn fcntl(fildes: i32, cmd: i32, ...) -> i32;
    fn open(path: *const c_char, oflag: i32, ...) -> i32;
    fn close(fildes: i32) -> i32;
    fn poll(fds: *mut PollFd, nfds: u32, timeout: i32) -> i32;
    fn signal(sig: i32, handler: usize) -> usize;
    fn _exit(status: i32) -> !;
}

fn remaining_timeout_ms(deadline: Instant) -> io::Result<i32> {
    let rem = deadline.saturating_duration_since(Instant::now());
    if rem.is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "vision worker IPC timed out",
        ));
    }
    let ms = rem.as_millis();
    if ms == 0 {
        Ok(1)
    } else {
        Ok(ms.min(i32::MAX as u128) as i32)
    }
}

fn poll_fd(fd: i32, events: i16, deadline: Instant) -> io::Result<i16> {
    loop {
        let timeout_ms = remaining_timeout_ms(deadline)?;
        let mut pfd = PollFd {
            fd,
            events,
            revents: 0,
        };
        // SAFETY: `pfd` points to a single valid `PollFd` struct for `nfds = 1`.
        let rc = unsafe { poll(&mut pfd, 1, timeout_ms) };
        if rc > 0 {
            return Ok(pfd.revents);
        }
        if rc == 0 {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "vision worker IPC timed out",
            ));
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

fn set_nonblocking(fd: i32, nonblocking: bool) -> io::Result<()> {
    // SAFETY: `F_GETFL` takes no extra arguments on a valid open fd.
    let flags = unsafe { fcntl(fd, F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    let next = if nonblocking {
        flags | O_NONBLOCK
    } else {
        flags & !O_NONBLOCK
    };
    if next == flags {
        return Ok(());
    }
    // SAFETY: `F_SETFL` accepts the integer flags bitmask retrieved from `F_GETFL`.
    let rc = unsafe { fcntl(fd, F_SETFL, next) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Write adapter that enforces a shared `Instant` deadline via `poll(POLLOUT)`.
struct DeadlineWriter<'a, W> {
    inner: &'a mut W,
    deadline: Instant,
}

impl<'a, W: AsRawFd + Write> DeadlineWriter<'a, W> {
    fn new(inner: &'a mut W, deadline: Instant) -> Self {
        Self { inner, deadline }
    }
}

impl<W: AsRawFd + Write> Write for DeadlineWriter<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let fd = self.inner.as_raw_fd();
        loop {
            let revents = poll_fd(fd, POLLOUT, self.deadline)?;
            if (revents & POLLNVAL) != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "vision worker stdin descriptor is invalid",
                ));
            }
            if (revents & (POLLERR | POLLHUP)) != 0 && (revents & POLLOUT) == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "vision worker stdin pipe closed",
                ));
            }
            match self.inner.write(buf) {
                Ok(n) => return Ok(n),
                Err(err)
                    if err.kind() == io::ErrorKind::Interrupted
                        || err.kind() == io::ErrorKind::WouldBlock =>
                {
                    continue;
                }
                Err(err) => return Err(err),
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Read adapter that enforces a shared `Instant` deadline via `poll(POLLIN)`.
///
/// Wrapping this inside `BufReader` ensures already-buffered bytes are drained
/// immediately without polling while every underlying syscall honors `deadline`.
struct DeadlineReader<R> {
    inner: R,
    deadline: Instant,
}

impl<R> DeadlineReader<R> {
    fn new(inner: R, deadline: Instant) -> Self {
        Self { inner, deadline }
    }

    fn set_deadline(&mut self, deadline: Instant) {
        self.deadline = deadline;
    }
}

impl<R: AsRawFd + Read> Read for DeadlineReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let fd = self.inner.as_raw_fd();
        loop {
            let revents = poll_fd(fd, POLLIN, self.deadline)?;
            if (revents & POLLNVAL) != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "vision worker stdout descriptor is invalid",
                ));
            }
            match self.inner.read(buf) {
                Ok(n) => return Ok(n),
                Err(err)
                    if err.kind() == io::ErrorKind::Interrupted
                        || err.kind() == io::ErrorKind::WouldBlock =>
                {
                    continue;
                }
                Err(err) => return Err(err),
            }
        }
    }
}

fn wait_child_bounded(child: &mut Child, timeout: Duration, poll_interval: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return true,
            Ok(None) => {
                if Instant::now() >= deadline {
                    return false;
                }
                std::thread::sleep(poll_interval);
            }
        }
    }
}

struct WorkerHandle {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<DeadlineReader<ChildStdout>>,
}

impl WorkerHandle {
    fn spawn() -> io::Result<Self> {
        let exe = std::env::current_exe()?;
        let expected = *STARTUP_EXE_IDENTITY.get_or_init(capture_exe_identity);
        let actual = fs::metadata(&exe)
            .ok()
            .map(|meta| ExeIdentity::from_metadata(&meta));
        verify_exe_identity(expected, actual)?;

        let mut child = Command::new(exe)
            .arg(VISION_WORKER_FLAG)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("vision worker missing stdin pipe"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("vision worker missing stdout pipe"))?;
        if let Err(err) = set_nonblocking(stdin.as_raw_fd(), true)
            .and_then(|()| set_nonblocking(stdout.as_raw_fd(), true))
        {
            drop(stdin);
            drop(stdout);
            let _ = child.kill();
            let _ = wait_child_bounded(&mut child, WORKER_REAP_TIMEOUT, Duration::from_millis(5));
            return Err(err);
        }
        Ok(Self {
            child,
            stdin,
            stdout: BufReader::new(DeadlineReader::new(
                stdout,
                Instant::now() + WORKER_REQUEST_TIMEOUT,
            )),
        })
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn request(
        &mut self,
        rgba: &[u8],
        size: PhysicalSize,
    ) -> io::Result<Result<Vec<OcrBlock>, PlatformError>> {
        let deadline = Instant::now() + WORKER_REQUEST_TIMEOUT;
        self.stdout.get_mut().set_deadline(deadline);
        let mut writer = DeadlineWriter::new(&mut self.stdin, deadline);
        write_request(&mut writer, size, rgba)?;
        read_response(&mut self.stdout)
    }

    fn request_barcodes(
        &mut self,
        rgba: &[u8],
        size: PhysicalSize,
    ) -> io::Result<Result<Vec<BarcodeDetection>, PlatformError>> {
        let deadline = Instant::now() + WORKER_REQUEST_TIMEOUT;
        self.stdout.get_mut().set_deadline(deadline);
        let mut writer = DeadlineWriter::new(&mut self.stdin, deadline);
        write_barcode_request(&mut writer, size, rgba)?;
        read_barcode_response(&mut self.stdout)
    }

    fn request_combined(
        &mut self,
        rgba: &[u8],
        size: PhysicalSize,
    ) -> io::Result<CombinedOcrResult> {
        let deadline = Instant::now() + WORKER_REQUEST_TIMEOUT;
        self.stdout.get_mut().set_deadline(deadline);
        let mut writer = DeadlineWriter::new(&mut self.stdin, deadline);
        write_combined_request(&mut writer, size, rgba)?;
        let text = read_response(&mut self.stdout)?;
        let barcodes = read_barcode_response(&mut self.stdout)?;
        Ok((text, barcodes))
    }

    fn shutdown(mut self) {
        drop(self.stdin);
        drop(self.stdout);
        if wait_child_bounded(
            &mut self.child,
            WORKER_SHUTDOWN_GRACE,
            Duration::from_millis(10),
        ) {
            return;
        }
        let _ = self.child.kill();
        if !wait_child_bounded(
            &mut self.child,
            WORKER_REAP_TIMEOUT,
            Duration::from_millis(5),
        ) {
            tracing::warn!("vision worker did not exit within reap timeout after SIGKILL");
        }
    }
}

pub(super) fn is_vision_worker_enabled() -> bool {
    WORKER_ENABLED.load(Ordering::Acquire)
}

/// Enables routing [`super::ocr::MacVisionOcrEngine`] calls through the isolated
/// `--vision-worker` subprocess.
///
/// Called once at startup by `apus-app` (not in unit-test harnesses whose
/// test binaries do not handle `--vision-worker`).
pub fn enable_vision_worker_subprocess() {
    if std::env::var_os("APUS_OCR_IN_PROCESS").is_some() {
        return;
    }
    let _ = STARTUP_EXE_IDENTITY.get_or_init(capture_exe_identity);
    WORKER_ENABLED.store(true, Ordering::Release);
}

/// Closes any running `--vision-worker` subprocess pipe so it exits promptly.
pub fn shutdown_vision_worker() {
    if let Some(lock) = WORKER_CLIENT.get() {
        let mut guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(handle) = guard.take() {
            handle.shutdown();
        }
    }
}

/// Entry point for the isolated `--vision-worker` subprocess.
///
/// Serves framed OCR requests on `stdin`/`stdout` and exits after 25 seconds
/// of inactivity (or parent pipe EOF) so all Vision/Espresso allocations are
/// reclaimed by macOS.
pub fn run_vision_worker_loop() -> ExitCode {
    // SAFETY: Ignoring `SIGPIPE` prevents abrupt signal termination if the
    // parent closes the pipe mid-response.
    let _ = unsafe { signal(SIGPIPE, SIG_IGN) };

    // Duplicate `stdout` for binary protocol frames and redirect fd 1 to
    // `/dev/null` so stray Apple Vision / CoreML logs never corrupt frames.
    // SAFETY: `STDOUT_FILENO` is a valid standard file descriptor.
    let resp_fd = unsafe { dup(STDOUT_FILENO) };
    if resp_fd < 0 {
        return ExitCode::FAILURE;
    }
    // SAFETY: `c"/dev/null"` is NUL-terminated for `open`.
    let dev_null = unsafe { open(c"/dev/null".as_ptr(), O_WRONLY) };
    if dev_null >= 0 {
        // SAFETY: `dev_null` is a valid open descriptor and `STDOUT_FILENO` is fd 1.
        unsafe {
            let _ = dup2(dev_null, STDOUT_FILENO);
            let _ = close(dev_null);
        }
    }

    let stdin = io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    // SAFETY: `resp_fd` is an owned descriptor returned by `dup(STDOUT_FILENO)`.
    let resp_file = unsafe { File::from_raw_fd(resp_fd) };
    let mut writer = BufWriter::new(resp_file);
    let idle_timeout_ms = worker_idle_timeout_ms();

    while !reader.buffer().is_empty() || poll_stdin_ready(idle_timeout_ms) {
        let req = match read_typed_request(&mut reader) {
            Ok(Some(req)) => req,
            Ok(None) | Err(_) => break,
        };
        let write_result = match req.op {
            VisionWorkerOp::RecognizeText => {
                let outcome = autoreleasepool(|_| {
                    recognize_rgba_in_process(&req.rgba, req.size).map_err(|err| err.to_string())
                });
                write_response(&mut writer, &outcome)
            }
            VisionWorkerOp::DetectBarcodes => {
                let outcome = autoreleasepool(|_| {
                    detect_barcodes_rgba_in_process(&req.rgba, req.size)
                        .map_err(|err| err.to_string())
                });
                write_barcode_response(&mut writer, &outcome)
            }
            VisionWorkerOp::RecognizeTextAndBarcodes => {
                let (text_out, barcode_out) = autoreleasepool(|_| {
                    let (t, b) = recognize_and_detect_barcodes_in_process(&req.rgba, req.size);
                    (t.map_err(|e| e.to_string()), b.map_err(|e| e.to_string()))
                });
                write_response(&mut writer, &text_out)
                    .and_then(|()| write_barcode_response(&mut writer, &barcode_out))
            }
        };
        if write_result.is_err() {
            break;
        }
    }

    drop(writer);
    drop(reader);
    // SAFETY: Exiting directly via `_exit(0)` avoids slow Vision/CoreML atexit
    // teardown and guarantees immediate full process memory reclamation.
    unsafe { _exit(0) }
}

fn poll_stdin_ready(timeout_ms: i32) -> bool {
    loop {
        let mut pfd = PollFd {
            fd: STDIN_FILENO,
            events: POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` points to a single valid `PollFd` struct for `nfds = 1`.
        let rc = unsafe { poll(&mut pfd, 1, timeout_ms) };
        if rc > 0 {
            return true;
        }
        if rc == 0 {
            return false;
        }
        if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return false;
        }
    }
}

fn run_with_worker_policy<H, T, S, A, D, F>(
    slot: &mut Option<H>,
    op_name: &str,
    mut spawn: S,
    mut is_alive: A,
    mut shutdown: D,
    mut call: F,
) -> Option<Result<T, PlatformError>>
where
    S: FnMut() -> io::Result<H>,
    A: FnMut(&mut H) -> bool,
    D: FnMut(H),
    F: FnMut(&mut H) -> io::Result<Result<T, PlatformError>>,
{
    let mut saw_worker_failure = false;

    for attempt in 0..2 {
        let mut spawned_this_attempt = false;
        let needs_spawn = match slot.as_mut() {
            Some(handle) => !is_alive(handle),
            None => true,
        };
        if needs_spawn {
            if let Some(stale) = slot.take() {
                shutdown(stale);
            }
            match spawn() {
                Ok(handle) => {
                    *slot = Some(handle);
                    spawned_this_attempt = true;
                }
                Err(err) if err.kind() == io::ErrorKind::InvalidData => {
                    tracing::warn!(
                        op = op_name,
                        error = %err,
                        "--vision-worker binary mismatch; refusing to spawn or fall back in-process"
                    );
                    return Some(Err(PlatformError::Backend(format!(
                        "vision worker unavailable ({op_name}): {err}"
                    ))));
                }
                Err(err) if err.kind() == io::ErrorKind::TimedOut => {
                    tracing::warn!(
                        op = op_name,
                        attempt,
                        error = %err,
                        "--vision-worker IPC timed out; terminating hung worker without retry or in-process fallback"
                    );
                    if let Some(hung) = slot.take() {
                        shutdown(hung);
                    }
                    return Some(Err(PlatformError::Backend(format!(
                        "vision worker timed out ({op_name}): {err}"
                    ))));
                }
                Err(err) => {
                    if saw_worker_failure {
                        tracing::warn!(
                            op = op_name,
                            error = %err,
                            "failed to respawn --vision-worker after crash; refusing in-process fallback"
                        );
                        return Some(Err(PlatformError::Backend(format!(
                            "vision worker failed to respawn ({op_name}): {err}"
                        ))));
                    }
                    tracing::warn!(
                        op = op_name,
                        error = %err,
                        "failed to spawn --vision-worker; falling back to in-process Vision"
                    );
                    return None;
                }
            }
        }

        if let Some(handle) = slot.as_mut() {
            match call(handle) {
                Ok(result) => return Some(result),
                Err(err) if err.kind() == io::ErrorKind::InvalidInput => {
                    tracing::debug!(
                        op = op_name,
                        error = %err,
                        "--vision-worker skipped oversized/invalid payload; falling back without recycling worker"
                    );
                    return None;
                }
                Err(err) if err.kind() == io::ErrorKind::InvalidData => {
                    tracing::warn!(
                        op = op_name,
                        attempt,
                        error = %err,
                        "--vision-worker returned invalid or mismatched protocol frame; terminating worker without retry or in-process fallback"
                    );
                    if let Some(broken) = slot.take() {
                        shutdown(broken);
                    }
                    return Some(Err(PlatformError::Backend(format!(
                        "vision worker protocol error ({op_name}): {err}"
                    ))));
                }
                Err(err) if err.kind() == io::ErrorKind::TimedOut => {
                    tracing::warn!(
                        op = op_name,
                        attempt,
                        error = %err,
                        "--vision-worker IPC timed out; terminating hung worker without retry or in-process fallback"
                    );
                    if let Some(hung) = slot.take() {
                        shutdown(hung);
                    }
                    return Some(Err(PlatformError::Backend(format!(
                        "vision worker timed out ({op_name}): {err}"
                    ))));
                }
                Err(err) => {
                    if let Some(broken) = slot.take() {
                        shutdown(broken);
                    }
                    // Retry once only if a previously alive worker exited mid-call
                    // (e.g. idle-timeout race); never retry a freshly spawned worker
                    // or fall back to in-process Vision after a crash.
                    if spawned_this_attempt || attempt == 1 {
                        tracing::warn!(
                            op = op_name,
                            attempt,
                            error = %err,
                            "--vision-worker failed; refusing in-process Vision fallback to preserve crash isolation"
                        );
                        return Some(Err(PlatformError::Backend(format!(
                            "vision worker failed ({op_name}): {err}"
                        ))));
                    }
                    saw_worker_failure = true;
                    tracing::debug!(
                        op = op_name,
                        attempt,
                        error = %err,
                        "--vision-worker IPC failed on reused worker; recycling once"
                    );
                }
            }
        }
    }

    Some(Err(PlatformError::Backend(format!(
        "vision worker failed ({op_name})"
    ))))
}

fn with_vision_worker<T, F>(op_name: &str, f: F) -> Option<Result<T, PlatformError>>
where
    F: FnMut(&mut WorkerHandle) -> io::Result<Result<T, PlatformError>>,
{
    let lock = WORKER_CLIENT.get_or_init(|| Mutex::new(None));
    let mut guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    run_with_worker_policy(
        &mut *guard,
        op_name,
        WorkerHandle::spawn,
        WorkerHandle::is_alive,
        WorkerHandle::shutdown,
        f,
    )
}

pub(super) fn recognize_via_worker(
    rgba: &[u8],
    size: PhysicalSize,
) -> Option<Result<Vec<OcrBlock>, PlatformError>> {
    with_vision_worker("ocr", |handle| handle.request(rgba, size))
}

pub(super) fn detect_barcodes_via_worker(
    rgba: &[u8],
    size: PhysicalSize,
) -> Option<Result<Vec<BarcodeDetection>, PlatformError>> {
    with_vision_worker("barcode", |handle| handle.request_barcodes(rgba, size))
}

pub(super) fn recognize_and_detect_barcodes_via_worker(
    rgba: &[u8],
    size: PhysicalSize,
) -> Option<CombinedOcrResult> {
    let lock = WORKER_CLIENT.get_or_init(|| Mutex::new(None));
    let mut guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    run_with_worker_policy(
        &mut *guard,
        "ocr+barcode",
        WorkerHandle::spawn,
        WorkerHandle::is_alive,
        WorkerHandle::shutdown,
        |handle| handle.request_combined(rgba, size).map(Ok),
    )
    .and_then(Result::ok)
}

#[cfg(test)]
mod tests;
