use super::*;

#[test]
fn verify_exe_identity_detects_in_place_replacement() {
    let base = ExeIdentity {
        dev: 1,
        ino: 42,
        len: 1024,
        modified: None,
    };
    assert!(verify_exe_identity(Some(base), Some(base)).is_ok());
    assert!(verify_exe_identity(None, Some(base)).is_ok());

    let replaced = ExeIdentity { ino: 43, ..base };
    assert_eq!(
        verify_exe_identity(Some(base), Some(replaced))
            .err()
            .map(|e| e.kind()),
        Some(io::ErrorKind::InvalidData)
    );
    assert_eq!(
        verify_exe_identity(Some(base), None)
            .err()
            .map(|e| e.kind()),
        Some(io::ErrorKind::InvalidData)
    );
}

#[test]
fn worker_policy_preserves_crash_isolation_and_no_invalid_data_retry() {
    // 1. Spawn failure on attempt 0 allows in-process fallback (None).
    let mut slot: Option<u32> = None;
    let res = run_with_worker_policy(
        &mut slot,
        "ocr",
        || Err(io::Error::new(io::ErrorKind::NotFound, "no binary")),
        |_| true,
        |_| {},
        |_| Ok(Ok(1usize)),
    );
    assert!(res.is_none());

    // 2. Binary mismatch (InvalidData on spawn) fails cleanly without fallback.
    let mut slot: Option<u32> = None;
    let mut spawns = 0;
    let res = run_with_worker_policy(
        &mut slot,
        "ocr",
        || {
            spawns += 1;
            Err(io::Error::new(io::ErrorKind::InvalidData, "exe replaced"))
        },
        |_| true,
        |_| {},
        |_| Ok(Ok(1usize)),
    );
    assert_eq!(spawns, 1);
    assert!(matches!(res, Some(Err(PlatformError::Backend(_)))));

    // 3. InvalidInput skips IPC without recycling or retrying.
    let mut slot: Option<u32> = Some(1);
    let mut shutdowns = 0;
    let mut calls = 0;
    let res: Option<Result<usize, PlatformError>> = run_with_worker_policy(
        &mut slot,
        "ocr",
        || panic!("should not spawn"),
        |_| true,
        |_| shutdowns += 1,
        |_| {
            calls += 1;
            Err(io::Error::new(io::ErrorKind::InvalidInput, "too large"))
        },
    );
    assert!(res.is_none());
    assert_eq!(calls, 1);
    assert_eq!(shutdowns, 0);
    assert_eq!(slot, Some(1));

    // 4. InvalidData response terminates worker with zero retry and zero fallback.
    let mut slot: Option<u32> = Some(2);
    let mut shutdowns = 0;
    let mut calls = 0;
    let res: Option<Result<usize, PlatformError>> = run_with_worker_policy(
        &mut slot,
        "ocr",
        || panic!("must not retry on InvalidData"),
        |_| true,
        |_| shutdowns += 1,
        |_| {
            calls += 1;
            Err(io::Error::new(io::ErrorKind::InvalidData, "bad magic"))
        },
    );
    assert!(matches!(res, Some(Err(PlatformError::Backend(_)))));
    assert_eq!(calls, 1);
    assert_eq!(shutdowns, 1);
    assert_eq!(slot, None);

    // 5. Crash on freshly spawned worker does NOT retry or fall back in-process.
    let mut slot: Option<u32> = None;
    let mut spawns = 0;
    let mut calls = 0;
    let mut shutdowns = 0;
    let res: Option<Result<usize, PlatformError>> = run_with_worker_policy(
        &mut slot,
        "barcode",
        || {
            spawns += 1;
            Ok(spawns)
        },
        |_| true,
        |_| shutdowns += 1,
        |_| {
            calls += 1;
            Err(io::Error::new(io::ErrorKind::UnexpectedEof, "sigsegv"))
        },
    );
    assert!(matches!(res, Some(Err(PlatformError::Backend(_)))));
    assert_eq!(spawns, 1);
    assert_eq!(calls, 1);
    assert_eq!(shutdowns, 1);
    assert_eq!(slot, None);

    // 6. Crash on reused worker retries once; if fresh worker also crashes,
    //    returns Err without falling back in-process.
    let mut slot: Option<u32> = Some(10);
    let mut spawns = 0;
    let mut calls = 0;
    let mut shutdowns = 0;
    let res: Option<Result<usize, PlatformError>> = run_with_worker_policy(
        &mut slot,
        "ocr",
        || {
            spawns += 1;
            Ok(20 + spawns)
        },
        |_| true,
        |_| shutdowns += 1,
        |_| {
            calls += 1;
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "crashed"))
        },
    );
    assert!(matches!(res, Some(Err(PlatformError::Backend(_)))));
    assert_eq!(spawns, 1);
    assert_eq!(calls, 2);
    assert_eq!(shutdowns, 2);
    assert_eq!(slot, None);

    // 7. Crash on reused worker followed by respawn failure returns Err (no fallback).
    let mut slot: Option<u32> = Some(30);
    let res: Option<Result<usize, PlatformError>> = run_with_worker_policy(
        &mut slot,
        "ocr",
        || Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied")),
        |_| true,
        |_| {},
        |_| Err(io::Error::new(io::ErrorKind::BrokenPipe, "crashed")),
    );
    assert!(matches!(res, Some(Err(PlatformError::Backend(_)))));
    assert_eq!(slot, None);

    // 8. Crash on reused worker (e.g. idle exit race) succeeds when respawn works.
    let mut slot: Option<u32> = Some(40);
    let mut calls = 0;
    let res = run_with_worker_policy(
        &mut slot,
        "ocr",
        || Ok(41),
        |_| true,
        |_| {},
        |id| {
            calls += 1;
            if *id == 40 {
                Err(io::Error::new(io::ErrorKind::UnexpectedEof, "idle exit"))
            } else {
                Ok(Ok(99usize))
            }
        },
    );
    assert!(matches!(res, Some(Ok(99))));
    assert_eq!(calls, 2);
    assert_eq!(slot, Some(41));

    // 9. Timeout terminates hung worker immediately without retry or fallback.
    let mut slot: Option<u32> = Some(50);
    let mut calls = 0;
    let mut shutdowns = 0;
    let res: Option<Result<usize, PlatformError>> = run_with_worker_policy(
        &mut slot,
        "ocr",
        || panic!("must not respawn on timeout"),
        |_| true,
        |_| shutdowns += 1,
        |_| {
            calls += 1;
            Err(io::Error::new(io::ErrorKind::TimedOut, "ipc timed out"))
        },
    );
    assert!(matches!(res, Some(Err(PlatformError::Backend(_)))));
    assert_eq!(calls, 1);
    assert_eq!(shutdowns, 1);
    assert_eq!(slot, None);
}

fn make_nonblocking_pipe() -> (File, File) {
    unsafe extern "C" {
        fn pipe(fds: *mut i32) -> i32;
    }
    let mut fds = [0i32; 2];
    // SAFETY: `fds` has space for two `i32` descriptors as required by `pipe(2)`.
    assert_eq!(unsafe { pipe(fds.as_mut_ptr()) }, 0);
    set_nonblocking(fds[0], true).expect("nonblocking read end");
    set_nonblocking(fds[1], true).expect("nonblocking write end");
    // SAFETY: `pipe(2)` succeeded and returned two newly owned descriptors.
    let read_end = unsafe { File::from_raw_fd(fds[0]) };
    // SAFETY: `pipe(2)` succeeded and returned two newly owned descriptors.
    let write_end = unsafe { File::from_raw_fd(fds[1]) };
    (read_end, write_end)
}

#[test]
fn deadline_reader_times_out_on_silent_pipe() {
    let (read_end, _write_end) = make_nonblocking_pipe();
    let mut reader = DeadlineReader::new(read_end, Instant::now() + Duration::from_millis(60));
    let mut buf = [0u8; 8];
    let started = Instant::now();
    let err = reader
        .read(&mut buf)
        .expect_err("silent pipe must time out");
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn deadline_writer_times_out_on_full_pipe() {
    let (_read_end, mut write_end) = make_nonblocking_pipe();
    let chunk = [0xABu8; 4096];
    // Fill the OS pipe buffer until non-blocking write returns WouldBlock.
    loop {
        match write_end.write(&chunk) {
            Ok(_) => continue,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
            Err(err) => panic!("unexpected error filling pipe: {err}"),
        }
    }
    let mut writer =
        DeadlineWriter::new(&mut write_end, Instant::now() + Duration::from_millis(60));
    let started = Instant::now();
    let err = writer.write(&chunk).expect_err("full pipe must time out");
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn deadline_buf_reader_drains_buffered_bytes_before_polling() {
    let (read_end, mut write_end) = make_nonblocking_pipe();
    write_end.write_all(b"hello!").expect("seed pipe");
    let mut buf_reader = BufReader::new(DeadlineReader::new(
        read_end,
        Instant::now() + Duration::from_secs(2),
    ));
    let mut first = [0u8; 3];
    buf_reader.read_exact(&mut first).expect("read first chunk");
    assert_eq!(&first, b"hel");

    // Expire the deadline completely: remaining bytes are already inside
    // `BufReader`'s buffer so they must still be returned without polling.
    buf_reader
        .get_mut()
        .set_deadline(Instant::now() - Duration::from_secs(1));
    let mut rest = [0u8; 3];
    buf_reader
        .read_exact(&mut rest)
        .expect("buffered bytes must drain before polling");
    assert_eq!(&rest, b"lo!");
}

#[test]
fn deadline_reader_and_writer_roundtrip_multiple_chunks() {
    let (read_end, mut write_end) = make_nonblocking_pipe();
    let mut buf_reader = BufReader::new(DeadlineReader::new(
        read_end,
        Instant::now() + Duration::from_secs(2),
    ));
    let sender = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut writer = DeadlineWriter::new(&mut write_end, deadline);
        for part in [
            b"alpha-".as_slice(),
            b"beta-".as_slice(),
            b"gamma".as_slice(),
        ] {
            writer.write_all(part).expect("write part");
            std::thread::sleep(Duration::from_millis(15));
        }
    });
    let mut out = [0u8; 16];
    buf_reader
        .read_exact(&mut out)
        .expect("read stitched message");
    sender.join().expect("sender thread");
    assert_eq!(&out, b"alpha-beta-gamma");
}
