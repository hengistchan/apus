//! Cross-platform OS trait abstractions and native backends for Captr.
//!
//! This crate owns all operating-system integrations behind platform-agnostic
//! traits and the [`PlatformServices`] dependency-injection container. It
//! intentionally has **zero** dependency on GPUI or `gpui-kit`.
//!
//! - macOS 15+ implementation lives under [`macos`] (`#[cfg(target_os = "macos")]`).
//! - Future Windows and Linux backends can implement the exact same traits under
//!   `src/windows/` and `src/linux/` without modifying `captr-core` or `captr-app`.

pub mod error;
pub mod export;
pub mod services;
pub mod traits;
pub mod update;

#[cfg(target_os = "macos")]
pub mod macos;

pub use error::PlatformError;
pub use export::{encode_rgba_to_png, save_rgba_as_png};
pub use services::{
    PlatformServices, PlatformShellHandle, ShellEvent, default_services, init_platform_shell,
    system_locale,
};
pub use traits::{
    ActiveRecording, CapturedFrame, ClipboardProvider, GlobalHotkeyManager, HotkeySpec,
    ImageFilterBackend, InputActivityEvent, InputActivityMonitor, InputMonitorGuard,
    LaunchAtLoginProvider, NativePinConfig, NativePinPalette, NativePinStrings, NativePinWindow,
    NativeVideoPlayer, OcrBlock, OcrEngine, OverlayWindowMode, PermissionChecker, PermissionStatus,
    PreviewFrame, RecordingRequest, RegionFrameStream, ScreenCapturer, ScreenRecorder,
    TextRasterizer, TrayAction, TrayManager, UiElementDetector, WindowDetector, WindowOverlayExt,
};
pub use update::{StagedUpdate, UpdateProgress};

/// Returns `true` when the user enabled the system "Reduce motion" preference.
///
/// Must be cheap enough to call while building animations. Returns `false` on
/// platforms without a backend and when called off the main thread.
#[must_use]
pub fn prefers_reduced_motion() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::prefers_reduced_motion()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Returns `true` when the user enabled the system "Reduce transparency" or
/// "Increase contrast" accessibility preference.
///
/// Returns `false` on platforms without a backend and when called off the main thread.
#[must_use]
pub fn prefers_reduced_transparency() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::prefers_reduced_transparency()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Returns `true` if registering the initial global capture hotkey failed at startup.
#[must_use]
pub fn startup_hotkey_failed() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::startup_hotkey_failed()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Spawns a pure native floating Smart Pin window (`NSPanel` + `CALayer` on
/// macOS), avoiding per-pin GPUI Metal swapchain and atlas memory overhead.
pub fn spawn_native_pin_window(
    config: NativePinConfig,
) -> Result<Box<dyn NativePinWindow>, PlatformError> {
    #[cfg(target_os = "macos")]
    {
        macos::pin::spawn_native_pin_window(config)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = config;
        Err(PlatformError::Unimplemented("native smart pin"))
    }
}

/// Diagnostic snapshot returned by [`probe_stuck_pin_overlay`].
#[derive(Debug, Clone, Default)]
pub struct StuckOverlayProbe {
    /// Host OS version string (e.g. `"Version 15.4 (Build 24E248)"`).
    pub os_version: String,
    /// `true` when at least one on-screen window owned by `WindowManager` exists.
    pub window_manager_present: bool,
    /// Active display bounds in global top-left logical coordinates.
    pub displays: Vec<captr_core::coords::LogicalRect>,
    /// On-screen `WindowManager` `"Gesture Blocking Overlay"` bounds intersecting
    /// at least one active Smart Pin.
    pub blocking_overlay_frames: Vec<captr_core::coords::LogicalRect>,
    /// Live Smart Pin frames `(pin_id, bounds)` in global top-left coordinates.
    pub pin_frames: Vec<(u64, captr_core::coords::LogicalRect)>,
    /// Pin IDs whose frame intersects a blocking overlay.
    pub affected_pin_ids: Vec<u64>,
}

impl StuckOverlayProbe {
    /// Returns `true` when at least one active Smart Pin is covered by a
    /// `WindowManager` `Gesture Blocking Overlay`.
    #[must_use]
    pub fn is_blocking(&self) -> bool {
        !self.affected_pin_ids.is_empty()
    }
}

/// Returns active display frames in global top-left logical coordinates.
#[must_use]
pub fn display_layout_snapshot() -> Vec<captr_core::coords::LogicalRect> {
    #[cfg(target_os = "macos")]
    {
        macos::pin::display_layout_snapshot()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Vec::new()
    }
}

/// Inspects on-screen OS windows for a stuck `WindowManager`
/// `"Gesture Blocking Overlay"` intersecting any live Smart Pin (including
/// optional `extra_pin_frames` from GPUI fallback pins).
#[must_use]
pub fn probe_stuck_pin_overlay(
    extra_pin_frames: &[(u64, captr_core::coords::LogicalRect)],
) -> StuckOverlayProbe {
    #[cfg(target_os = "macos")]
    {
        macos::pin::probe_stuck_pin_overlay(extra_pin_frames)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = extra_pin_frames;
        StuckOverlayProbe::default()
    }
}

/// User-initiated recovery action for unresponsive Smart Pins: restarts macOS
/// `WindowManager` (re-launched immediately by `launchd`) and re-syncs pin
/// hover state. Never invoked automatically.
pub fn recover_unresponsive_pins() -> Result<(), PlatformError> {
    #[cfg(target_os = "macos")]
    {
        macos::pin::recover_unresponsive_pins()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(PlatformError::Unimplemented("pin recovery"))
    }
}

/// Enables or disables the tray menu's `"Fix Unresponsive Pins"` item live.
pub fn set_recover_pins_menu_enabled(enabled: bool) -> Result<(), PlatformError> {
    #[cfg(target_os = "macos")]
    {
        macos::set_recover_pins_menu_enabled(enabled)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = enabled;
        Ok(())
    }
}

/// Attaches a native hardware-accelerated video player (`AVPlayer` +
/// `AVPlayerLayer` on macOS) to the preview window's content view for smooth
/// 60fps MP4 playback with synchronized audio and zero GPU atlas uploads.
pub fn attach_native_video_player(
    raw_window: raw_window_handle::RawWindowHandle,
    path: &std::path::Path,
    initial_bounds: captr_core::coords::LogicalRect,
) -> Result<Box<dyn NativeVideoPlayer>, PlatformError> {
    #[cfg(target_os = "macos")]
    {
        macos::player::attach_native_video_player(raw_window, path, initial_bounds)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (raw_window, path, initial_bounds);
        Err(PlatformError::Unimplemented("native video player"))
    }
}

/// Streams up to `max_frames` decoded preview frames from a recorded `.mp4` or
/// `.gif` file via `on_frame` so Frame 0 displays immediately (< 100ms).
/// Returns the exact total media duration in milliseconds.
pub fn load_recording_preview_stream(
    path: &std::path::Path,
    max_width: u32,
    max_frames: usize,
    on_frame: impl FnMut(PreviewFrame) -> bool,
) -> Result<u64, PlatformError> {
    #[cfg(target_os = "macos")]
    {
        macos::recorder::load_recording_preview_stream(path, max_width, max_frames, on_frame)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (path, max_width, max_frames, on_frame);
        Err(PlatformError::Unimplemented("recording preview decoding"))
    }
}

/// Decodes up to `max_frames` preview frames from a recorded `.mp4` or `.gif`
/// file so the post-recording preview window can play it smoothly.
pub fn load_recording_preview_frames(
    path: &std::path::Path,
    max_width: u32,
    max_frames: usize,
) -> Result<Vec<PreviewFrame>, PlatformError> {
    #[cfg(target_os = "macos")]
    {
        macos::recorder::load_recording_preview_frames(path, max_width, max_frames)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (path, max_width, max_frames);
        Err(PlatformError::Unimplemented("recording preview decoding"))
    }
}

/// Configuration for offline 2-Pass MP4-to-GIF transcoding via `AVAssetReader`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GifExportOptions {
    /// Trim start offset in milliseconds.
    pub start_ms: u64,
    /// Trim end offset in milliseconds (`end_ms > start_ms`).
    pub end_ms: u64,
    /// Target output frame rate (e.g. `12` or `15`).
    pub fps: u32,
    /// Maximum output width in pixels (default `1920`).
    pub max_width: u32,
    /// Originating display's backing scale factor (used for exact 2:1 downscale).
    pub scale_factor: f64,
}

impl Default for GifExportOptions {
    fn default() -> Self {
        Self {
            start_ms: 0,
            end_ms: 0,
            fps: 15,
            max_width: captr_core::recording::DEFAULT_GIF_MAX_WIDTH,
            scale_factor: 2.0,
        }
    }
}

/// Transcodes `[options.start_ms, options.end_ms]` of `src_mp4` into an
/// optimized 2-Pass Oklab/Wu animated GIF at `dst_gif`.
///
/// Periodically checks `cancel` and invokes `on_progress` with `0.0..=1.0`.
/// Returns the final GIF file size in bytes on success.
pub fn export_mp4_to_gif(
    src_mp4: &std::path::Path,
    dst_gif: &std::path::Path,
    options: GifExportOptions,
    cancel: &std::sync::atomic::AtomicBool,
    on_progress: impl FnMut(f32),
) -> Result<u64, PlatformError> {
    #[cfg(target_os = "macos")]
    {
        macos::recorder::export_mp4_to_gif(src_mp4, dst_gif, options, cancel, on_progress)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (src_mp4, dst_gif, options, cancel, on_progress);
        Err(PlatformError::Unimplemented("MP4-to-GIF export"))
    }
}

/// Trims a recorded `.mp4` or `.gif` file to `[start_ms, end_ms]` and writes
/// the result to `dst_path`.
pub fn trim_recording(
    src_path: &std::path::Path,
    dst_path: &std::path::Path,
    format: captr_core::recording::RecordingFormat,
    start_ms: u64,
    end_ms: u64,
) -> Result<(), PlatformError> {
    #[cfg(target_os = "macos")]
    {
        macos::recorder::trim_recording(src_path, dst_path, format, start_ms, end_ms)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (src_path, dst_path, format, start_ms, end_ms);
        Err(PlatformError::Unimplemented("recording trimming"))
    }
}

/// Applies blur and mosaic annotations (`BlurRect`, `BlurBrush`, `Mosaic`,
/// `MosaicBrush`) using the native GPU image-filter backend when available
/// (macOS Core Image `CIGaussianBlur` / `CIPixellate` on Metal).
///
/// Returns `true` if the GPU backend rendered the filters, or `false` if the
/// caller should fall back to `captr_core::annotation::composite_annotations`.
#[must_use]
pub fn composite_blur_mosaic_gpu(
    image: &mut captr_core::image::RgbaImageData,
    format: captr_core::image::PixelFormat,
    selection_origin: captr_core::coords::LogicalPoint,
    scale_factor: f64,
    annotations: &[captr_core::annotation::AnnotationShape],
) -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::MacImageFilterBackend
            .apply_blur_mosaic(image, format, selection_origin, scale_factor, annotations)
            .unwrap_or(false)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (image, format, selection_origin, scale_factor, annotations);
        false
    }
}

/// Information about a newer published GitHub Release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseUpdateInfo {
    /// Release tag name (e.g. `"v0.0.5"`).
    pub tag_name: String,
    /// Human-readable release page URL.
    pub html_url: String,
}

/// Queries the latest release for `repo` (e.g. `"hengistchan/captr"`) by following
/// the `/releases/latest` redirect, falling back to GitHub's REST API and then
/// the `ungh.cc` edge cache, returning `Ok(Some(info))` when a strictly newer version than
/// `current_version` is available, or `Ok(None)` when already up to date.
///
/// Must be called off the UI thread.
pub fn check_for_update(
    repo: &str,
    current_version: &str,
) -> Result<Option<ReleaseUpdateInfo>, PlatformError> {
    #[cfg(target_os = "macos")]
    {
        let proxy = detect_macos_system_proxy();
        let (tag_name, html_url) = fetch_latest_release_meta(repo, proxy.as_deref())?;

        if captr_core::update::is_newer_version(current_version, &tag_name) {
            Ok(Some(ReleaseUpdateInfo { tag_name, html_url }))
        } else {
            Ok(None)
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (repo, current_version);
        Err(PlatformError::Unimplemented("update check"))
    }
}

#[cfg(target_os = "macos")]
fn curl_get_text(url: &str, accept: &str, proxy: Option<&str>) -> Result<String, PlatformError> {
    let mut cmd = std::process::Command::new("/usr/bin/curl");
    cmd.args([
        "-fsSL",
        "--max-time",
        "15",
        "-H",
        &format!("Accept: {accept}"),
        "-H",
        "User-Agent: Captr",
    ]);
    if let Some(proxy_url) = proxy {
        cmd.args(["--proxy", proxy_url]);
    }
    let output = cmd
        .arg(url)
        .output()
        .map_err(|e| PlatformError::Backend(format!("update check failed to run curl: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(PlatformError::Backend(format!(
            "update check HTTP error: {}",
            stderr.trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(target_os = "macos")]
fn fetch_latest_release_meta(
    repo: &str,
    proxy: Option<&str>,
) -> Result<(String, String), PlatformError> {
    // 1. Follow `/releases/latest` (always fresh, not rate-limited).
    match resolve_latest_tag_via_redirect(repo, proxy) {
        Ok(tag_name) => {
            let html_url = format!("https://github.com/{repo}/releases/tag/{tag_name}");
            return Ok((tag_name, html_url));
        }
        Err(err) => {
            tracing::debug!(error = %err, "release redirect lookup failed; trying api.github.com");
        }
    }

    // 2. GitHub REST API; 3. `ungh.cc` edge cache as a last resort (may lag
    // behind a fresh release, so it is never preferred).
    match fetch_release_meta_from_api(repo, proxy) {
        Ok(meta) => Ok(meta),
        Err(api_err) => {
            let ungh_url = format!("https://ungh.cc/repos/{repo}/releases/latest");
            if let Ok(body) = curl_get_text(&ungh_url, "application/json", proxy)
                && let Some(tag_name) = extract_ungh_release_tag(&body)
            {
                let html_url = format!("https://github.com/{repo}/releases/tag/{tag_name}");
                return Ok((tag_name, html_url));
            }
            Err(api_err)
        }
    }
}

/// Extracts the tag from a resolved `https://github.com/<repo>/releases/tag/<tag>` URL.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn tag_from_release_url(url: &str) -> Option<String> {
    let tag = url.trim().rsplit_once("/releases/tag/")?.1;
    let tag = tag.split(['?', '#', '/']).next()?;
    captr_core::update::SemVer::parse(tag)?;
    Some(tag.to_string())
}

#[cfg(target_os = "macos")]
fn resolve_latest_tag_via_redirect(
    repo: &str,
    proxy: Option<&str>,
) -> Result<String, PlatformError> {
    let mut cmd = std::process::Command::new("/usr/bin/curl");
    cmd.args([
        "-sSL",
        "--max-time",
        "15",
        "-o",
        "/dev/null",
        "-w",
        "%{url_effective}",
        "-A",
        "Captr",
    ]);
    if let Some(proxy_url) = proxy {
        cmd.args(["--proxy", proxy_url]);
    }
    let output = cmd
        .arg(format!("https://github.com/{repo}/releases/latest"))
        .output()
        .map_err(|e| PlatformError::Backend(format!("update check failed to run curl: {e}")))?;
    if !output.status.success() {
        return Err(PlatformError::Backend(format!(
            "update check HTTP error: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    tag_from_release_url(&String::from_utf8_lossy(&output.stdout))
        .ok_or_else(|| PlatformError::Backend("release redirect did not resolve to a tag".into()))
}

#[cfg(target_os = "macos")]
fn fetch_release_meta_from_api(
    repo: &str,
    proxy: Option<&str>,
) -> Result<(String, String), PlatformError> {
    let gh_url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let body = curl_get_text(&gh_url, "application/vnd.github+json", proxy)?;
    let Some(tag_name) = extract_top_level_json_string(&body, "tag_name") else {
        return Err(PlatformError::Backend(
            "update check response missing tag_name".into(),
        ));
    };
    let html_url = extract_top_level_json_string(&body, "html_url")
        .filter(|u| u.starts_with("https://"))
        .unwrap_or_else(|| format!("https://github.com/{repo}/releases/tag/{tag_name}"));
    Ok((tag_name, html_url))
}

#[cfg(target_os = "macos")]
fn detect_macos_system_proxy() -> Option<String> {
    let output = std::process::Command::new("/usr/sbin/scutil")
        .arg("--proxy")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    parse_scutil_proxy(&text)
}

#[cfg(target_os = "macos")]
fn parse_scutil_proxy(text: &str) -> Option<String> {
    let mut https_en = false;
    let mut https_host = None::<String>;
    let mut https_port = None::<String>;
    let mut http_en = false;
    let mut http_host = None::<String>;
    let mut http_port = None::<String>;
    let mut socks_en = false;
    let mut socks_host = None::<String>;
    let mut socks_port = None::<String>;

    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "HTTPSEnable" => https_en = val == "1",
            "HTTPSProxy" if !val.is_empty() => https_host = Some(val.to_string()),
            "HTTPSPort" if !val.is_empty() => https_port = Some(val.to_string()),
            "HTTPEnable" => http_en = val == "1",
            "HTTPProxy" if !val.is_empty() => http_host = Some(val.to_string()),
            "HTTPPort" if !val.is_empty() => http_port = Some(val.to_string()),
            "SOCKSEnable" => socks_en = val == "1",
            "SOCKSProxy" if !val.is_empty() => socks_host = Some(val.to_string()),
            "SOCKSPort" if !val.is_empty() => socks_port = Some(val.to_string()),
            _ => {}
        }
    }

    if https_en && let (Some(h), Some(p)) = (https_host, https_port) {
        return Some(format!("http://{h}:{p}"));
    }
    if http_en && let (Some(h), Some(p)) = (http_host, http_port) {
        return Some(format!("http://{h}:{p}"));
    }
    if socks_en && let (Some(h), Some(p)) = (socks_host, socks_port) {
        return Some(format!("socks5h://{h}:{p}"));
    }
    None
}

/// Extracts a string value for a **top-level** key (`depth == 1`) from a JSON
/// object, properly skipping string literals and nested objects/arrays so
/// keys mentioned inside release-notes `"body"` text cannot spoof the result.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn extract_top_level_json_string(json: &str, target_key: &str) -> Option<String> {
    extract_json_string_at_depth(json, target_key, 1)
}

/// Extracts `"tag"` from an `ungh.cc` release payload (`{"release": {"tag": "v..."}}`).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn extract_ungh_release_tag(json: &str) -> Option<String> {
    extract_json_string_at_depth(json, "tag", 2)
}

/// Extracts a string value for `target_key` at an exact JSON object nesting
/// `target_depth`, properly skipping string literals and other depths.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn extract_json_string_at_depth(
    json: &str,
    target_key: &str,
    target_depth: usize,
) -> Option<String> {
    let bytes = json.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut depth = 0usize;

    let parse_string = |idx: &mut usize| -> Option<String> {
        if *idx >= len || bytes[*idx] != b'"' {
            return None;
        }
        *idx += 1;
        let mut out = String::new();
        while *idx < len {
            let b = bytes[*idx];
            *idx += 1;
            if b == b'\\' {
                if *idx >= len {
                    return None;
                }
                let esc = bytes[*idx];
                *idx += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    _ => out.push(char::from(esc)),
                }
            } else if b == b'"' {
                return Some(out);
            } else {
                // Safe UTF-8 slice advance for multi-byte chars: backtrack 1 and decode char.
                let slice = &json[(*idx - 1)..];
                let ch = slice.chars().next()?;
                out.push(ch);
                *idx += ch.len_utf8() - 1;
            }
        }
        None
    };

    while i < len {
        match bytes[i] {
            b'{' | b'[' => {
                depth += 1;
                i += 1;
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                i += 1;
            }
            b'"' => {
                let s = parse_string(&mut i)?;
                if depth == target_depth {
                    let mut j = i;
                    while j < len && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < len && bytes[j] == b':' {
                        j += 1;
                        while j < len && bytes[j].is_ascii_whitespace() {
                            j += 1;
                        }
                        if s == target_key && j < len && bytes[j] == b'"' {
                            i = j;
                            return parse_string(&mut i);
                        }
                    }
                }
            }
            _ => {
                i += 1;
            }
        }
    }
    None
}

/// Opens an `https://` URL in the user's default browser.
///
/// Rejects non-HTTPS schemes (such as `file://` or `javascript:`) so untrusted
/// remote metadata can never invoke local files or handlers.
pub fn open_url_in_browser(url: &str) -> Result<(), PlatformError> {
    if !url.starts_with("https://") {
        return Err(PlatformError::Backend(
            "refusing to open non-HTTPS URL".to_string(),
        ));
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(url)
            .spawn()
            .map_err(|e| PlatformError::Backend(format!("failed to open URL: {e}")))?;
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(PlatformError::Unimplemented("open URL in browser"))
    }
}

/// Opens a recorded file in the OS default viewer (e.g. QuickTime / Preview on macOS).
pub fn open_file_in_default_app(path: &std::path::Path) -> Result<(), PlatformError> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(path)
            .spawn()
            .map_err(|e| PlatformError::Backend(format!("failed to open file: {e}")))?;
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        Err(PlatformError::Unimplemented("open file in default app"))
    }
}

/// Downloads, authenticates (Ed25519) and stages the update published under
/// `tag`. Blocking; call off the UI thread. Setting `cancel` aborts the transfer.
///
/// # Errors
/// Returns an error on network failure, cancellation, or failed verification.
pub fn download_update(
    repo: &str,
    tag: &str,
    on_progress: &mut dyn FnMut(UpdateProgress),
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<StagedUpdate, PlatformError> {
    #[cfg(target_os = "macos")]
    {
        let proxy = detect_macos_system_proxy();
        macos::updater::download_update(repo, tag, proxy.as_deref(), on_progress, cancel)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (repo, tag, on_progress, cancel);
        Err(PlatformError::Unimplemented("in-app update"))
    }
}

/// Starts the detached helper that swaps in `staged` and relaunches the app.
/// The caller must quit the app right after this returns `Ok`.
///
/// # Errors
/// Returns an error when the app folder is not writable or the app is not
/// running from a bundle.
pub fn install_update(staged: &StagedUpdate) -> Result<(), PlatformError> {
    #[cfg(target_os = "macos")]
    {
        macos::updater::install_update(staged)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = staged;
        Err(PlatformError::Unimplemented("in-app update"))
    }
}

/// Relaunches the running app after this process exits (e.g. so a freshly
/// granted Screen Recording permission takes effect).
///
/// # Errors
/// Returns an error when the app is not running from a bundle.
pub fn relaunch_app() -> Result<(), PlatformError> {
    #[cfg(target_os = "macos")]
    {
        macos::updater::relaunch_app()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(PlatformError::Unimplemented("relaunch"))
    }
}

#[cfg(test)]
mod update_tests {
    use super::*;

    #[test]
    fn top_level_json_ignores_nested_and_body_mentions() {
        let sample = r#"{
            "body": "Fixes \"tag_name\": \"v9.9.9\" parsing in nested text",
            "author": { "tag_name": "v8.8.8", "html_url": "https://evil.example" },
            "tag_name": "v0.0.5",
            "html_url": "https://github.com/hengistchan/captr/releases/tag/v0.0.5"
        }"#;
        assert_eq!(
            extract_top_level_json_string(sample, "tag_name").as_deref(),
            Some("v0.0.5")
        );
        assert_eq!(
            extract_top_level_json_string(sample, "html_url").as_deref(),
            Some("https://github.com/hengistchan/captr/releases/tag/v0.0.5")
        );
    }

    #[test]
    fn ungh_release_tag_parses_nested_release_object_and_ignores_markdown() {
        let sample = r#"{"release":{"id":473292152,"tag":"v0.0.8","markdown":"Mentions \"tag\":\"v9.9.9\""}}"#;
        assert_eq!(extract_ungh_release_tag(sample).as_deref(), Some("v0.0.8"));
    }

    #[test]
    fn release_redirect_url_yields_tag() {
        assert_eq!(
            tag_from_release_url("https://github.com/hengistchan/captr/releases/tag/v0.0.13\n")
                .as_deref(),
            Some("v0.0.13")
        );
        assert_eq!(
            tag_from_release_url("https://github.com/hengistchan/captr/releases"),
            None
        );
        assert_eq!(
            tag_from_release_url("https://github.com/a/b/releases/tag/not-a-version"),
            None
        );
    }

    #[test]
    fn open_url_rejects_non_https_schemes() {
        assert!(open_url_in_browser("file:///etc/passwd").is_err());
        assert!(open_url_in_browser("http://example.com").is_err());
        assert!(open_url_in_browser("javascript:alert(1)").is_err());
    }
}
