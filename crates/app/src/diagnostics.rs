//! Privacy-respecting crash/error diagnostics (Sentry) and local rolling
//! diagnostic log writer (`~/Library/Logs/Apus/apus.log`).
//!
//! Privacy guarantees:
//! - Never attaches screenshots, OCR text, window titles, or clipboard content.
//! - `send_default_pii` is strictly `false`.
//! - User home paths (`/Users/<name>/`) are scrubbed to `/Users/<redacted>/`
//!   before both Sentry upload and local diagnostic log export.
//! - Toggling [`set_diagnostics_enabled`] takes effect immediately at runtime
//!   via `before_send` without requiring an app restart.
//! - When `APUS_SENTRY_DSN` is not configured (e.g. local `cargo run` or
//!   community source builds), Sentry stays completely inert.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::{Layer, SubscriberExt};
use tracing_subscriber::util::SubscriberInitExt;

const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024; // 2 MiB per file (keeps current + 1 rotated backup)

static DIAGNOSTICS_ENABLED: AtomicBool = AtomicBool::new(false);

/// Holds the Sentry client guard alive for the lifetime of `main()`.
pub struct DiagnosticsGuard {
    _sentry: Option<sentry::ClientInitGuard>,
}

/// Updates whether anonymous Sentry error/crash reporting is permitted at
/// runtime (takes effect immediately in `before_send`).
pub fn set_diagnostics_enabled(enabled: bool) {
    DIAGNOSTICS_ENABLED.store(enabled, Ordering::Release);
}

/// Returns `true` when this binary has a Sentry DSN configured (via compile-time
/// `APUS_SENTRY_DSN` in official builds or runtime `APUS_SENTRY_DSN` env var).
#[must_use]
pub fn has_sentry_dsn() -> bool {
    resolve_sentry_dsn().is_some()
}

fn resolve_sentry_dsn() -> Option<String> {
    if let Some(dsn) = option_env!("APUS_SENTRY_DSN")
        && !dsn.trim().is_empty()
    {
        return Some(dsn.trim().to_string());
    }
    std::env::var("APUS_SENTRY_DSN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Default local rolling log file path (`~/Library/Logs/Apus/apus.log` on macOS).
#[must_use]
pub fn log_file_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    #[cfg(target_os = "macos")]
    {
        PathBuf::from(home)
            .join("Library")
            .join("Logs")
            .join("Apus")
            .join("apus.log")
    }
    #[cfg(not(target_os = "macos"))]
    {
        PathBuf::from(home)
            .join(".local")
            .join("state")
            .join("apus")
            .join("apus.log")
    }
}

/// Initializes Sentry (when a DSN is configured) and the global `tracing`
/// subscriber (stderr + local rolling log file + Sentry tracing layer).
pub fn init(initial_enabled: bool) -> DiagnosticsGuard {
    set_diagnostics_enabled(initial_enabled);

    let sentry_guard = resolve_sentry_dsn().map(|dsn| {
        let mut opts = sentry::ClientOptions::default();
        opts.release = Some(format!("apus@{}", env!("CARGO_PKG_VERSION")).into());
        opts.send_default_pii = false;
        opts.transport = Some(Arc::new(CurlTransportFactory));
        opts.before_send = Some(Arc::new(|mut event| {
            if !DIAGNOSTICS_ENABLED.load(Ordering::Acquire) {
                return None;
            }
            scrub_sentry_event(&mut event);
            Some(event)
        }));
        sentry::init((dsn, opts))
    });

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let file_writer = RotatingFileMakeWriter::new(log_file_path());

    let registry = tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer())
        .with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(file_writer),
        )
        .with(sentry::integrations::tracing::ErrorLayer::new().with_filter(LevelFilter::ERROR))
        .with(sentry::integrations::tracing::BreadcrumbLayer::new());

    let _ = registry.try_init();

    DiagnosticsGuard {
        _sentry: sentry_guard,
    }
}

/// Snapshot payload describing a persistent macOS `WindowManager`
/// `"Gesture Blocking Overlay"` covering one or more active Smart Pin windows.
#[derive(Debug, Clone, PartialEq)]
pub struct PinStuckOverlayReport {
    /// Host OS version string.
    pub os_version: String,
    /// Whether `WindowManager` process is active.
    pub window_manager_present: bool,
    /// Active display bounds in primary-top-left global logical coordinates.
    pub displays: Vec<apus_core::coords::LogicalRect>,
    /// Detected blocking overlay window bounds.
    pub blocking_overlay_frames: Vec<apus_core::coords::LogicalRect>,
    /// Active Smart Pin window ids and bounds.
    pub pin_frames: Vec<(u64, apus_core::coords::LogicalRect)>,
    /// Smart Pin ids intersecting a blocking overlay.
    pub affected_pin_ids: Vec<u64>,
}

/// Reports a persistent `WindowManager` `"Gesture Blocking Overlay"` covering
/// one or more active Smart Pin windows to Sentry as a structured `Warning`
/// event (no-op when diagnostics are disabled or DSN is absent).
pub fn report_pin_stuck_overlay(probe: &PinStuckOverlayReport, consecutive_hits: u32) {
    if !DIAGNOSTICS_ENABLED.load(Ordering::Acquire) {
        return;
    }

    let mut any_cross_display = false;
    let mut any_edge_snapped = false;
    for &(pin_id, rect) in &probe.pin_frames {
        if !probe.affected_pin_ids.contains(&pin_id) {
            continue;
        }
        let placement = apus_core::pin::classify_pin_display_placement(rect, &probe.displays);
        any_cross_display |= placement.cross_display;
        any_edge_snapped |= placement.edge_snapped;
    }

    let fmt_rect = |r: apus_core::coords::LogicalRect| {
        format!("({:.0},{:.0} {:.0}x{:.0})", r.x, r.y, r.width, r.height)
    };
    let displays_summary = probe
        .displays
        .iter()
        .map(|&r| fmt_rect(r))
        .collect::<Vec<_>>()
        .join("; ");
    let overlays_summary = probe
        .blocking_overlay_frames
        .iter()
        .map(|&r| fmt_rect(r))
        .collect::<Vec<_>>()
        .join("; ");
    let pins_summary = probe
        .pin_frames
        .iter()
        .map(|&(id, r)| format!("#{id}:{}", fmt_rect(r)))
        .collect::<Vec<_>>()
        .join("; ");

    sentry::with_scope(
        |scope| {
            scope.set_tag("event_kind", "pin_stuck_overlay");
            scope.set_tag(
                "window_manager_present",
                if probe.window_manager_present {
                    "true"
                } else {
                    "false"
                },
            );
            scope.set_tag("display_count", probe.displays.len().to_string());
            scope.set_tag(
                "pin_cross_display",
                if any_cross_display { "true" } else { "false" },
            );
            scope.set_tag(
                "pin_edge_snapped",
                if any_edge_snapped { "true" } else { "false" },
            );
            scope.set_extra("os_version", probe.os_version.clone().into());
            scope.set_extra("consecutive_hits", u64::from(consecutive_hits).into());
            scope.set_extra("displays", displays_summary.into());
            scope.set_extra("blocking_overlays", overlays_summary.into());
            scope.set_extra("pin_frames", pins_summary.into());
            scope.set_extra(
                "affected_pin_ids",
                probe
                    .affected_pin_ids
                    .iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
                    .join(",")
                    .into(),
            );
        },
        || {
            sentry::capture_message("pin_stuck_overlay", sentry::Level::Warning);
        },
    );
}

/// Scrubs macOS/Unix home directory usernames (`/Users/<name>/` or `/home/<name>/`)
/// so exported diagnostic logs and error reports never leak personal account names.
#[must_use]
pub fn scrub_user_paths(input: &str) -> String {
    let mut out = input.to_string();
    for prefix in ["/Users/", "/home/"] {
        let mut search_from = 0usize;
        while let Some(rel) = out[search_from..].find(prefix) {
            let start = search_from + rel + prefix.len();
            let end = out[start..]
                .find(|c: char| {
                    c == '/' || c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ']')
                })
                .map_or(out.len(), |idx| start + idx);
            if end > start && &out[start..end] != "<redacted>" {
                out.replace_range(start..end, "<redacted>");
                search_from = start + "<redacted>".len();
            } else {
                search_from = end;
            }
        }
    }
    out
}

fn scrub_protocol_value(value: &mut sentry::protocol::Value) {
    match value {
        sentry::protocol::Value::String(s) => {
            if s.contains("/Users/") || s.contains("/home/") {
                *s = scrub_user_paths(s);
            }
        }
        sentry::protocol::Value::Array(items) => {
            for item in items {
                scrub_protocol_value(item);
            }
        }
        sentry::protocol::Value::Object(map) => {
            for val in map.values_mut() {
                scrub_protocol_value(val);
            }
        }
        _ => {}
    }
}

fn scrub_sentry_event(event: &mut sentry::protocol::Event<'_>) {
    if let Some(msg) = event.message.take() {
        event.message = Some(scrub_user_paths(&msg));
    }
    for exc in &mut event.exception.values {
        if let Some(val) = exc.value.take() {
            exc.value = Some(scrub_user_paths(&val));
        }
    }
    for crumb in &mut event.breadcrumbs.values {
        if let Some(msg) = crumb.message.take() {
            crumb.message = Some(scrub_user_paths(&msg));
        }
        for val in crumb.data.values_mut() {
            scrub_protocol_value(val);
        }
    }
    for val in event.tags.values_mut() {
        if val.contains("/Users/") || val.contains("/home/") {
            *val = scrub_user_paths(val);
        }
    }
    for val in event.extra.values_mut() {
        scrub_protocol_value(val);
    }
    for ctx in event.contexts.values_mut() {
        if let sentry::protocol::Context::Other(map) = ctx {
            for val in map.values_mut() {
                scrub_protocol_value(val);
            }
        }
    }
}

/// Exports a scrubbed diagnostic log bundle into `save_dir` and returns its path.
pub fn export_diagnostic_logs(save_dir: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(save_dir)
        .map_err(|e| format!("failed to create export directory: {e}"))?;
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let dest = save_dir.join(format!("Apus-Diagnostics-{ts}.log"));

    let mut content = format!(
        "# Apus Diagnostic Log\n# Version: v{}\n# OS: {} ({})\n# Exported: {}\n\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        ts
    );

    let main_log = log_file_path();
    let backup_log = main_log.with_extension("log.1");
    for path in [&backup_log, &main_log] {
        if let Ok(raw) = std::fs::read_to_string(path) {
            content.push_str(&scrub_user_paths(&raw));
            if !content.ends_with('\n') {
                content.push('\n');
            }
        }
    }

    std::fs::write(&dest, content).map_err(|e| format!("failed to write diagnostic log: {e}"))?;
    Ok(dest)
}

#[derive(Clone)]
struct RotatingFileMakeWriter {
    path: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl RotatingFileMakeWriter {
    fn new(path: PathBuf) -> Self {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        Self {
            path,
            lock: Arc::new(Mutex::new(())),
        }
    }
}

const MAX_BUFFERED_LOG_LINE_BYTES: usize = 64 * 1024;
/// Tail overlap kept when flushing an overlong non-newline chunk so a path
/// prefix like `/Users/` or `/home/` can never be split across flushes.
const STREAM_SCRUB_OVERLAP_BYTES: usize = 32;

struct RotatingFileWriter {
    file: Option<File>,
    line_buf: Vec<u8>,
}

impl RotatingFileWriter {
    fn write_scrubbed_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        if let Some(ref mut f) = self.file {
            let text = String::from_utf8_lossy(bytes);
            if text.contains("/Users/") || text.contains("/home/") {
                let scrubbed = scrub_user_paths(&text);
                f.write_all(scrubbed.as_bytes())
            } else {
                f.write_all(bytes)
            }
        } else {
            Ok(())
        }
    }

    fn flush_complete_lines(&mut self) -> io::Result<()> {
        if let Some(last_nl) = self.line_buf.iter().rposition(|&b| b == b'\n') {
            let split = last_nl + 1;
            let complete: Vec<u8> = self.line_buf.drain(..split).collect();
            self.write_scrubbed_bytes(&complete)?;
        }
        // Bound memory if a caller writes huge chunks without newlines while
        // preserving a safe overlap tail on a UTF-8 boundary.
        if self.line_buf.len() > MAX_BUFFERED_LOG_LINE_BYTES {
            let mut flush_len = self
                .line_buf
                .len()
                .saturating_sub(STREAM_SCRUB_OVERLAP_BYTES);
            // Step back until we are not inside a UTF-8 continuation byte
            // (0b10xx_xxxx) or a trailing `/Users/` / `/home/` username token.
            while flush_len > 0 && (self.line_buf[flush_len] & 0b1100_0000) == 0b1000_0000 {
                flush_len -= 1;
            }
            while flush_len > 0
                && !self.line_buf[flush_len - 1].is_ascii_whitespace()
                && flush_len > self.line_buf.len().saturating_sub(512)
            {
                flush_len -= 1;
            }
            if flush_len > 0 {
                let prefix: Vec<u8> = self.line_buf.drain(..flush_len).collect();
                self.write_scrubbed_bytes(&prefix)?;
            }
        }
        Ok(())
    }

    fn flush_all_buffered(&mut self) -> io::Result<()> {
        if !self.line_buf.is_empty() {
            let remaining = std::mem::take(&mut self.line_buf);
            self.write_scrubbed_bytes(&remaining)?;
        }
        Ok(())
    }
}

impl Write for RotatingFileWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.file.is_none() {
            return Ok(buf.len());
        }
        self.line_buf.extend_from_slice(buf);
        self.flush_complete_lines()?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flush_all_buffered()?;
        if let Some(ref mut f) = self.file {
            f.flush()
        } else {
            Ok(())
        }
    }
}

impl Drop for RotatingFileWriter {
    fn drop(&mut self) {
        let _ = self.flush_all_buffered();
    }
}

impl<'a> MakeWriter<'a> for RotatingFileMakeWriter {
    type Writer = RotatingFileWriter;

    fn make_writer(&'a self) -> Self::Writer {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Ok(meta) = std::fs::metadata(&self.path)
            && meta.len() >= MAX_LOG_BYTES
        {
            let backup = self.path.with_extension("log.1");
            let _ = std::fs::rename(&self.path, &backup);
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .ok();
        RotatingFileWriter {
            file,
            line_buf: Vec::with_capacity(256),
        }
    }
}

const SENTRY_QUEUE_CAPACITY: usize = 30;

enum TransportCommand {
    Send(Vec<u8>),
    Flush(mpsc::SyncSender<()>),
}

/// Lightweight [`sentry::TransportFactory`] backed by the system `/usr/bin/curl`
/// binary so `apus-app` does not statically link `ureq`, `reqwest`, `rustls`,
/// or `webpki-root-certs` solely for rare crash/error uploads.
struct CurlTransportFactory;

impl sentry::TransportFactory for CurlTransportFactory {
    fn create_transport_with_options(
        &self,
        options: sentry::TransportOptions,
    ) -> Arc<dyn sentry::Transport> {
        let url = options.dsn.envelope_api_url().to_string();
        let auth_header = options.dsn.to_auth(Some(&options.user_agent)).to_string();
        let user_agent = options.user_agent.to_string();
        Arc::new(CurlTransport::new(url, auth_header, user_agent))
    }
}

struct CurlTransport {
    tx: mpsc::SyncSender<TransportCommand>,
}

impl CurlTransport {
    fn new(url: String, auth_header: String, user_agent: String) -> Self {
        let (tx, rx) = mpsc::sync_channel::<TransportCommand>(SENTRY_QUEUE_CAPACITY);
        let _ = std::thread::Builder::new()
            .name("apus-sentry-transport".into())
            .spawn(move || {
                while let Ok(cmd) = rx.recv() {
                    match cmd {
                        TransportCommand::Send(payload) => {
                            send_envelope_via_curl(&url, &auth_header, &user_agent, &payload);
                        }
                        TransportCommand::Flush(ack) => {
                            let _ = ack.send(());
                        }
                    }
                }
            });
        Self { tx }
    }
}

impl sentry::Transport for CurlTransport {
    fn send_envelope(&self, envelope: sentry::Envelope) {
        let mut buf = Vec::new();
        if envelope.to_writer(&mut buf).is_ok() {
            let _ = self.tx.try_send(TransportCommand::Send(buf));
        }
    }

    fn flush(&self, timeout: Duration) -> bool {
        let (ack_tx, ack_rx) = mpsc::sync_channel::<()>(1);
        if self.tx.send(TransportCommand::Flush(ack_tx)).is_err() {
            return true;
        }
        ack_rx.recv_timeout(timeout).is_ok()
    }
}

fn send_envelope_via_curl(url: &str, auth_header: &str, user_agent: &str, payload: &[u8]) {
    apus_platform::post_https_bytes(
        url,
        "application/x-sentry-envelope",
        &[("X-Sentry-Auth", auth_header)],
        user_agent,
        payload,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrub_user_paths_redacts_usernames() {
        let raw = "failed to save /Users/alice/Desktop/Apus-1.png and /home/bob/.config/apus";
        assert_eq!(
            scrub_user_paths(raw),
            "failed to save /Users/<redacted>/Desktop/Apus-1.png and /home/<redacted>/.config/apus"
        );
    }

    #[test]
    fn rotating_file_writer_scrubs_split_chunks_and_multibyte_utf8() {
        let dir = std::env::temp_dir().join(format!("apus-diag-scrub-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let log_path = dir.join("apus.log");
        let make = RotatingFileMakeWriter::new(log_path.clone());

        {
            let mut w = make.make_writer();
            // Split `/Users/alice/` and a 3-byte UTF-8 character across multiple `write()` calls.
            let chinese = "截图".as_bytes();
            w.write_all(&chinese[..2]).unwrap();
            w.write_all(&chinese[2..]).unwrap();
            w.write_all(b" path=/Us").unwrap();
            w.write_all(b"ers/ali").unwrap();
            w.write_all(b"ce/Desktop/a.png\n").unwrap();
            // Also test trailing fragment flushed only on Drop (no newline).
            w.write_all(b"tail=/ho").unwrap();
            w.write_all(b"me/bob/file").unwrap();
        }

        let written = std::fs::read_to_string(&log_path).unwrap();
        assert_eq!(
            written,
            "截图 path=/Users/<redacted>/Desktop/a.png\ntail=/home/<redacted>/file"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "manually sends a smoke-test error to Sentry when APUS_SENTRY_DSN is set"]
    fn smoke_send_sentry_error() {
        let guard = init(true);
        tracing::info!("apus smoke test started");
        tracing::warn!("apus smoke test warning breadcrumb before error");
        tracing::error!("Apus Sentry smoke test error at /Users/testuser/Desktop/sample.png");
        drop(guard);
    }
}
