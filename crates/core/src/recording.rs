//! Pure-Rust domain models and helpers for Screen Recording (MP4 & GIF).

use crate::coords::PhysicalSize;

/// Supported screen-recording output container/codec formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RecordingFormat {
    /// Hardware-accelerated H.264 MPEG-4 video (`SCRecordingOutput` on macOS 15+).
    #[default]
    Mp4,
    /// Animated GIF (palette-quantized, no audio, ideal for PRs & chat).
    Gif,
}

impl RecordingFormat {
    /// Stable machine identifier persisted in config files.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Gif => "gif",
        }
    }

    /// Parses a recording format from its persisted identifier.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "mp4" => Some(Self::Mp4),
            "gif" => Some(Self::Gif),
            _ => None,
        }
    }

    /// File extension without leading dot.
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Gif => "gif",
        }
    }

    /// Compact uppercase UI badge label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Mp4 => "MP4",
            Self::Gif => "GIF",
        }
    }

    /// Recommended default frame rate for this format.
    #[must_use]
    pub const fn default_fps(self) -> u32 {
        match self {
            Self::Mp4 => 60,
            Self::Gif => 15,
        }
    }

    /// Returns `true` when this format supports audio tracks.
    #[must_use]
    pub const fn supports_audio(self) -> bool {
        matches!(self, Self::Mp4)
    }
}

/// Pre-recording audio source toggles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RecordingAudioConfig {
    /// Record desktop / application system audio.
    pub capture_system_audio: bool,
    /// Record microphone input (progressive permission requested only when enabled).
    pub capture_microphone: bool,
}

/// Supported MP4 video codecs for hardware-accelerated `SCRecordingOutput`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VideoCodec {
    /// Universal H.264 hardware encoding (broadest compatibility).
    #[default]
    H264,
    /// Apple Silicon HEVC (H.265) hardware encoding (sharper UI text, ~35–45% smaller).
    Hevc,
}

impl VideoCodec {
    /// Stable machine identifier persisted in config files.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::Hevc => "hevc",
        }
    }

    /// Parses a video codec from its persisted identifier.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "h264" | "h.264" | "avc" => Some(Self::H264),
            "hevc" | "h265" | "h.265" => Some(Self::Hevc),
            _ => None,
        }
    }

    /// Compact UI badge label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::H264 => "H.264",
            Self::Hevc => "HEVC",
        }
    }
}

/// Complete recording options configured in the Recording Setup Capsule before
/// starting capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordingOptions {
    /// Output format (`MP4` or `GIF`).
    pub format: RecordingFormat,
    /// Video codec used when `format == RecordingFormat::Mp4`.
    pub codec: VideoCodec,
    /// Target frame rate (`10`, `15`, `30`, `60`, or `120`).
    pub fps: u32,
    /// Audio source selections (ignored automatically when `format == Gif`).
    pub audio: RecordingAudioConfig,
    /// Whether the mouse cursor is included in the recorded video.
    pub shows_cursor: bool,
    /// Show animated click ripple highlights during recording.
    pub show_click_highlight: bool,
    /// Show floating keystroke HUD pill during recording.
    pub show_keystrokes: bool,
}

impl Default for RecordingOptions {
    fn default() -> Self {
        Self {
            format: RecordingFormat::Mp4,
            codec: VideoCodec::H264,
            fps: RecordingFormat::Mp4.default_fps(),
            audio: RecordingAudioConfig {
                capture_system_audio: true,
                capture_microphone: false,
            },
            shows_cursor: true,
            show_click_highlight: false,
            show_keystrokes: false,
        }
    }
}

impl RecordingOptions {
    /// Switches the output format and updates the FPS to that format's default.
    pub fn set_format(&mut self, format: RecordingFormat) {
        if self.format != format {
            self.format = format;
            self.fps = format.default_fps();
        }
    }

    /// Returns the next frame-rate tier for the current format:
    /// - `MP4`: `30 -> 60 -> 120 -> 30` (supporting Apple Silicon ProMotion displays)
    /// - `GIF`: `10 -> 15 -> 10`
    #[must_use]
    pub const fn next_fps(self) -> u32 {
        match self.format {
            RecordingFormat::Mp4 => {
                if self.fps < 60 {
                    60
                } else if self.fps < 120 {
                    120
                } else {
                    30
                }
            }
            RecordingFormat::Gif => {
                if self.fps >= 15 {
                    10
                } else {
                    15
                }
            }
        }
    }

    /// Cycles [`Self::fps`] to the next supported tier for [`Self::format`].
    pub fn cycle_fps(&mut self) {
        self.fps = self.next_fps();
    }

    /// Effective audio configuration taking format capabilities into account
    /// (GIF never records audio).
    #[must_use]
    pub const fn effective_audio(self) -> RecordingAudioConfig {
        if self.format.supports_audio() {
            self.audio
        } else {
            RecordingAudioConfig {
                capture_system_audio: false,
                capture_microphone: false,
            }
        }
    }
}

/// Rounds physical pixel dimensions down to even numbers (`>= 16×16`) as
/// required by hardware H.264 / VideoToolbox encoders.
#[must_use]
pub fn even_physical_dimensions(size: PhysicalSize) -> PhysicalSize {
    let w = (size.width & !1).max(16);
    let h = (size.height & !1).max(16);
    PhysicalSize::new(w, h)
}

/// Formats an elapsed recording duration in seconds as `MM:SS` (or `H:MM:SS`
/// once >= 1 hour).
#[must_use]
pub fn format_recording_duration(total_secs: u64) -> String {
    let hours = total_secs / 3600;
    let minutes = (total_secs % 3600) / 60;
    let seconds = total_secs % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

/// Generates a timestamped default output filename for a screen recording.
#[must_use]
pub fn default_recording_filename(format: RecordingFormat, unix_secs: u64) -> String {
    format!("Apus-Recording-{unix_secs}.{}", format.extension())
}

/// Default movie fragment interval (seconds) for crash-resilient fMP4 recording.
///
/// Matches Apple's `AVAssetWriter.movieFragmentInterval` guidance (10s) so
/// long recordings flush self-contained `moof` + `mdat` fragments periodically
/// without degrading disk throughput, keeping completed segments playable even
/// if the process is unexpectedly terminated.
pub const DEFAULT_MP4_FRAGMENT_INTERVAL_SECS: i64 = 10;

/// Scans top-level ISO BMFF / MP4 boxes in `bytes` and returns `true` when at
/// least one movie fragment (`moof`) box is present.
///
/// Handles standard 32-bit box sizes, 64-bit `largesize` boxes (`size == 1`),
/// and open-ended to-EOF boxes (`size == 0`) without panicking on truncated
/// or malformed input.
#[must_use]
pub fn mp4_contains_moof_box(bytes: &[u8]) -> bool {
    let mut offset = 0usize;
    while let Some(header) = bytes.get(offset..offset.saturating_add(8)) {
        let size32 = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
        let box_type = &header[4..8];
        let next = match size32 {
            0 => bytes.len(),
            1 => {
                let Some(ext) = bytes.get(offset + 8..offset + 16) else {
                    return false;
                };
                let size64 = u64::from_be_bytes([
                    ext[0], ext[1], ext[2], ext[3], ext[4], ext[5], ext[6], ext[7],
                ]);
                let Ok(len) = usize::try_from(size64) else {
                    return false;
                };
                if len < 16 {
                    return false;
                }
                let Some(end) = offset.checked_add(len) else {
                    return false;
                };
                if end > bytes.len() {
                    return false;
                }
                end
            }
            n if n < 8 => return false,
            n => {
                let Some(end) = offset.checked_add(n as usize) else {
                    return false;
                };
                if end > bytes.len() {
                    return false;
                }
                end
            }
        };
        if box_type == b"moof" {
            return true;
        }
        offset = next;
    }
    false
}

/// Default maximum output width (in pixels) for exported animated GIFs.
///
/// Covers 16" MacBook Pro (logical 1728×1117), 14"/15" MacBook Pro, and 1080p
/// displays at an exact 2:1 integer downscale so Retina text stays crisp.
pub const DEFAULT_GIF_MAX_WIDTH: u32 = 1_920;

/// Computes crisp, Retina-aware output dimensions for an animated GIF.
///
/// - When `phys_size.width <= max_width`, preserves 1:1 native physical
///   resolution (zero downscaling blur).
/// - On HiDPI / Retina displays (`scale_factor >= 1.5`) where `phys_size.width`
///   exceeds `max_width`, prefers an exact `1×` logical downscale (e.g. crisp
///   2:1 integer box-filter instead of soft fractional bilinear scaling) when
///   the logical width fits within `max_width`.
/// - Otherwise scales proportionally to fit `max_width`.
#[must_use]
pub fn compute_gif_output_size(
    phys_size: PhysicalSize,
    scale_factor: f64,
    max_width: u32,
) -> PhysicalSize {
    let min_dim = 16u32;
    let w = phys_size.width.max(min_dim);
    let h = phys_size.height.max(min_dim);
    let cap = max_width.max(min_dim);

    if w <= cap {
        return PhysicalSize::new(w, h);
    }

    if scale_factor.is_finite() && scale_factor >= 1.5 {
        let logical_w = (f64::from(w) / scale_factor)
            .round()
            .max(f64::from(min_dim)) as u32;
        if logical_w <= cap {
            let logical_h = (f64::from(h) / scale_factor)
                .round()
                .max(f64::from(min_dim)) as u32;
            return PhysicalSize::new(logical_w, logical_h);
        }
    }

    let ratio = f64::from(cap) / f64::from(w);
    let out_h = (f64::from(h) * ratio).round().max(f64::from(min_dim)) as u32;
    PhysicalSize::new(cap, out_h)
}

/// Minimal changed sub-rectangle between two consecutive GIF RGBA8 frames.
///
/// Unchanged pixels inside the sub-rectangle have their alpha channel set to
/// `0` (transparent) so the GIF encoder (`DisposalMethod::Keep`) can compress
/// static UI regions away, cutting file size by 60–85% on desktop recordings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GifDeltaPatch {
    /// Left X offset in pixels.
    pub left: u16,
    /// Top Y offset in pixels.
    pub top: u16,
    /// Sub-rectangle width in pixels (`>= 1`).
    pub width: u16,
    /// Sub-rectangle height in pixels (`>= 1`).
    pub height: u16,
    /// Tightly packed RGBA8 buffer (`width * height * 4`) with unchanged pixels
    /// marked transparent (`alpha = 0`).
    pub rgba: Vec<u8>,
}

/// Recommends a bounded `SCStreamConfiguration.queueDepth` (`3..=6`) scaled by
/// frame resolution and target FPS so high-resolution captures avoid excessive
/// IOSurface memory pressure while preventing dropped frames at high refresh rates.
///
/// - Small / `<= 1080p` streams: `4` (or `5` at `>= 120` fps)
/// - `4K`-class streams (`> 2.5M` pixels): `4` (or `5` at `>= 60` fps)
/// - `5K+` streams (`> 9M` pixels): `5` (or `6` at `>= 60` fps)
#[must_use]
pub fn recommended_stream_queue_depth(width: u32, height: u32, fps: u32) -> usize {
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    let depth = if pixels > 9_000_000 {
        if fps >= 60 { 6 } else { 5 }
    } else if pixels > 2_500_000 {
        if fps >= 60 { 5 } else { 4 }
    } else if fps >= 120 {
        5
    } else if fps <= 30 {
        3
    } else {
        4
    };
    depth.clamp(3, 6)
}

/// Computes the tight changed sub-rectangle between `prev` and `curr` (both
/// tightly packed `width × height` RGBA8 buffers), writing the delta patch into
/// a caller-owned reusable `out_rgba` buffer to avoid per-frame heap churn.
///
/// Returns `Some((left, top, width, height))` if any pixel changed beyond
/// `threshold`, or `None` for a static frame (leaving `out_rgba` cleared).
pub fn compute_gif_delta_patch_into(
    prev: &[u8],
    curr: &[u8],
    width: u32,
    height: u32,
    threshold: u8,
    out_rgba: &mut Vec<u8>,
) -> Option<(u16, u16, u16, u16)> {
    out_rgba.clear();
    let w = width as usize;
    let h = height as usize;
    let expected = w.checked_mul(h)?.checked_mul(4)?;
    if prev.len() < expected || curr.len() < expected || w == 0 || h == 0 {
        return None;
    }

    let mut min_x = w;
    let mut min_y = h;
    let mut max_x = 0usize;
    let mut max_y = 0usize;

    let row_bytes = w * 4;
    for y in 0..h {
        let row_off = y * row_bytes;
        let prev_row = &prev[row_off..row_off + row_bytes];
        let curr_row = &curr[row_off..row_bytes + row_off];
        // SIMD-accelerated exact row equality fast-path skips unchanged rows
        // (typically 70–95% of rows on desktop UI recordings) in nanoseconds.
        if prev_row == curr_row {
            continue;
        }
        let (prev_px, _) = prev_row.as_chunks::<4>();
        let (curr_px, _) = curr_row.as_chunks::<4>();
        let mut first_changed: Option<usize> = None;
        for (x, (p, c)) in prev_px.iter().zip(curr_px.iter()).enumerate() {
            if c[0].abs_diff(p[0]) > threshold
                || c[1].abs_diff(p[1]) > threshold
                || c[2].abs_diff(p[2]) > threshold
            {
                first_changed = Some(x);
                break;
            }
        }
        let Some(lx) = first_changed else {
            continue;
        };
        if lx < min_x {
            min_x = lx;
        }
        if y < min_y {
            min_y = y;
        }
        if y > max_y {
            max_y = y;
        }
        // Scan inward from the right edge down to `max_x.max(lx)` only when
        // trailing pixels could actually widen `max_x`.
        let right_bound = if max_x < w { max_x.max(lx) } else { lx };
        if right_bound + 1 < w
            && prev_row[(right_bound + 1) * 4..] != curr_row[(right_bound + 1) * 4..]
        {
            for x in (right_bound + 1..w).rev() {
                let p = prev_px[x];
                let c = curr_px[x];
                if c[0].abs_diff(p[0]) > threshold
                    || c[1].abs_diff(p[1]) > threshold
                    || c[2].abs_diff(p[2]) > threshold
                {
                    max_x = x;
                    break;
                }
            }
        } else if lx > max_x {
            max_x = lx;
        }
    }

    if min_x > max_x || min_y > max_y {
        return None;
    }

    let dirty_w = max_x - min_x + 1;
    let dirty_h = max_y - min_y + 1;
    out_rgba.resize(dirty_w * dirty_h * 4, 0);

    for (dy, dst_row) in out_rgba.chunks_exact_mut(dirty_w * 4).enumerate() {
        let row_off = (min_y + dy) * w * 4 + min_x * 4;
        let sub_bytes = dirty_w * 4;
        let prev_sub = &prev[row_off..row_off + sub_bytes];
        let curr_sub = &curr[row_off..row_off + sub_bytes];
        for ((p, c), dst) in prev_sub
            .as_chunks::<4>()
            .0
            .iter()
            .zip(curr_sub.as_chunks::<4>().0.iter())
            .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
        {
            let changed = c[0].abs_diff(p[0]) > threshold
                || c[1].abs_diff(p[1]) > threshold
                || c[2].abs_diff(p[2]) > threshold;
            *dst = if changed {
                [c[0], c[1], c[2], 255]
            } else {
                [0, 0, 0, 0]
            };
        }
    }

    Some((
        u16::try_from(min_x).ok()?,
        u16::try_from(min_y).ok()?,
        u16::try_from(dirty_w).ok()?,
        u16::try_from(dirty_h).ok()?,
    ))
}

/// Computes the tight changed sub-rectangle between `prev` and `curr` (both
/// tightly packed `width × height` RGBA8 buffers).
///
/// Returns `None` when every pixel's per-channel RGB difference is `<= threshold`
/// (static frame), allowing the caller to extend the previous frame's delay
/// without writing any bytes.
#[must_use]
pub fn compute_gif_delta_patch(
    prev: &[u8],
    curr: &[u8],
    width: u32,
    height: u32,
    threshold: u8,
) -> Option<GifDeltaPatch> {
    let mut rgba = Vec::new();
    let (left, top, width, height) =
        compute_gif_delta_patch_into(prev, curr, width, height, threshold, &mut rgba)?;
    Some(GifDeltaPatch {
        left,
        top,
        width,
        height,
        rgba,
    })
}

/// Non-destructive in/out trim window for a recorded clip (in milliseconds).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrimRange {
    /// Start offset in milliseconds (`0 <= start_ms < end_ms`).
    pub start_ms: u64,
    /// End offset in milliseconds (`start_ms < end_ms <= total_ms`).
    pub end_ms: u64,
}

impl TrimRange {
    /// Minimum trimmed clip span in milliseconds (200ms).
    pub const MIN_SPAN_MS: u64 = 200;

    /// Full untrimmed range `[0, total_ms]`.
    #[must_use]
    pub const fn full(total_ms: u64) -> Self {
        Self {
            start_ms: 0,
            end_ms: total_ms,
        }
    }

    /// Returns `true` when either the start or end handle has been pulled inward.
    #[must_use]
    pub const fn is_trimmed(self, total_ms: u64) -> bool {
        total_ms > 0 && (self.start_ms > 0 || self.end_ms < total_ms)
    }

    /// Trimmed clip duration in milliseconds.
    #[must_use]
    pub const fn duration_ms(self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }

    /// Moves the start handle while preserving `MIN_SPAN_MS` and `[0, total_ms]`.
    pub fn set_start_ms(&mut self, ms: u64, total_ms: u64) {
        let min_span = Self::MIN_SPAN_MS.min(total_ms);
        let max_start = self.end_ms.saturating_sub(min_span).min(total_ms);
        self.start_ms = ms.min(max_start);
    }

    /// Moves the end handle while preserving `MIN_SPAN_MS` and `[0, total_ms]`.
    pub fn set_end_ms(&mut self, ms: u64, total_ms: u64) {
        let min_span = Self::MIN_SPAN_MS.min(total_ms);
        let min_end = self.start_ms.saturating_add(min_span).min(total_ms);
        self.end_ms = ms.clamp(min_end, total_ms);
    }

    /// Clamps a playback timestamp into `[start_ms, end_ms]`.
    #[must_use]
    pub const fn clamp_ms(self, ms: u64) -> u64 {
        if ms < self.start_ms {
            self.start_ms
        } else if ms > self.end_ms {
            self.end_ms
        } else {
            ms
        }
    }
}

/// Formats a millisecond timestamp concisely as `MM:SS.d` (tenths of a second)
/// for timeline trim badges.
#[must_use]
pub fn format_trim_time_ms(ms: u64) -> String {
    let total_tenths = ms / 100;
    let tenths = total_tenths % 10;
    let total_secs = total_tenths / 10;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins:02}:{secs:02}.{tenths}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_options_format_switching_and_audio_rules() {
        let mut opts = RecordingOptions::default();
        assert_eq!(opts.format, RecordingFormat::Mp4);
        assert_eq!(opts.fps, 60);
        assert!(opts.effective_audio().capture_system_audio);
        assert!(!opts.effective_audio().capture_microphone);

        opts.audio.capture_microphone = true;
        opts.set_format(RecordingFormat::Gif);
        assert_eq!(opts.fps, 15);
        assert!(!opts.effective_audio().capture_system_audio);
        assert!(!opts.effective_audio().capture_microphone);

        opts.set_format(RecordingFormat::Mp4);
        assert_eq!(opts.fps, 60);
        assert!(opts.effective_audio().capture_microphone);
    }

    #[test]
    fn even_dimensions_and_duration_formatting() {
        assert_eq!(
            even_physical_dimensions(PhysicalSize::new(1921, 1081)),
            PhysicalSize::new(1920, 1080)
        );
        assert_eq!(
            even_physical_dimensions(PhysicalSize::new(5, 7)),
            PhysicalSize::new(16, 16)
        );
        assert_eq!(format_recording_duration(0), "00:00");
        assert_eq!(format_recording_duration(65), "01:05");
        assert_eq!(format_recording_duration(3661), "1:01:01");
        assert_eq!(
            default_recording_filename(RecordingFormat::Mp4, 12345),
            "Apus-Recording-12345.mp4"
        );
        assert_eq!(
            default_recording_filename(RecordingFormat::Gif, 12345),
            "Apus-Recording-12345.gif"
        );
    }

    #[test]
    fn gif_delta_patch_detects_static_and_crops_dirty_region() {
        let prev = vec![100u8; 8 * 8 * 4];
        let mut curr = prev.clone();
        // Identical frame -> None (0 bytes written).
        assert!(compute_gif_delta_patch(&prev, &curr, 8, 8, 4).is_none());

        // Modify two pixels at (2, 3) and (5, 6).
        for (x, y) in [(2usize, 3usize), (5, 6)] {
            let idx = (y * 8 + x) * 4;
            curr[idx] = 220;
            curr[idx + 1] = 40;
            curr[idx + 2] = 10;
        }
        let patch = compute_gif_delta_patch(&prev, &curr, 8, 8, 4).expect("dirty patch");
        assert_eq!(patch.left, 2);
        assert_eq!(patch.top, 3);
        assert_eq!(patch.width, 4);
        assert_eq!(patch.height, 4);
        // Top-left pixel (2,3) is changed -> opaque; (3,3) is unchanged -> transparent.
        assert_eq!(patch.rgba[3], 255);
        assert_eq!(patch.rgba[7], 0);
    }

    #[test]
    fn gif_output_size_preserves_retina_or_uses_clean_integer_downscale() {
        // Small/medium Retina capture stays 1:1 native physical resolution.
        assert_eq!(
            compute_gif_output_size(PhysicalSize::new(1400, 900), 2.0, 1600),
            PhysicalSize::new(1400, 900)
        );
        // Large 2x Retina window (1200x800 pt = 2400x1600 px) snaps to exact 2:1 (1200x800).
        assert_eq!(
            compute_gif_output_size(PhysicalSize::new(2400, 1600), 2.0, 1600),
            PhysicalSize::new(1200, 800)
        );
        // Full 16-inch Retina display (3456x2234) exceeds 1600 logical -> caps at 1600 wide.
        assert_eq!(
            compute_gif_output_size(PhysicalSize::new(3456, 2234), 2.0, 1600),
            PhysicalSize::new(1600, 1034)
        );
        // 1x non-Retina 1080p caps proportionally at 1600x900.
        assert_eq!(
            compute_gif_output_size(PhysicalSize::new(1920, 1080), 1.0, 1600),
            PhysicalSize::new(1600, 900)
        );
    }

    #[test]
    fn trim_range_clamps_handles_and_formats_timestamps() {
        let mut trim = TrimRange::full(5_000);
        assert!(!trim.is_trimmed(5_000));
        assert_eq!(trim.duration_ms(), 5_000);

        trim.set_start_ms(1_250, 5_000);
        assert!(trim.is_trimmed(5_000));
        assert_eq!(trim.start_ms, 1_250);

        // Cannot cross end_ms - MIN_SPAN_MS
        trim.set_start_ms(4_950, 5_000);
        assert_eq!(trim.start_ms, 4_800);

        // Reset start and test end handle
        trim.set_start_ms(1_000, 5_000);
        trim.set_end_ms(1_050, 5_000);
        assert_eq!(trim.end_ms, 1_200);
        assert_eq!(trim.clamp_ms(500), 1_000);
        assert_eq!(trim.clamp_ms(2_000), 1_200);
        assert_eq!(format_trim_time_ms(65_400), "01:05.4");
    }

    #[test]
    fn recording_options_cycle_fps_supports_promotion_120fps() {
        let mut opts = RecordingOptions::default();
        assert_eq!(opts.fps, 60);
        opts.cycle_fps();
        assert_eq!(opts.fps, 120);
        opts.cycle_fps();
        assert_eq!(opts.fps, 30);
        opts.cycle_fps();
        assert_eq!(opts.fps, 60);

        opts.set_format(RecordingFormat::Gif);
        assert_eq!(opts.fps, 15);
        opts.cycle_fps();
        assert_eq!(opts.fps, 10);
        opts.cycle_fps();
        assert_eq!(opts.fps, 15);
    }

    #[test]
    fn mp4_contains_moof_box_handles_standard_largesize_and_malformed() {
        let mut fmp4 = Vec::new();
        // ftyp (16 bytes)
        fmp4.extend_from_slice(&16u32.to_be_bytes());
        fmp4.extend_from_slice(b"ftyp");
        fmp4.extend_from_slice(&[0u8; 8]);
        // moov with 64-bit largesize (24 bytes)
        fmp4.extend_from_slice(&1u32.to_be_bytes());
        fmp4.extend_from_slice(b"moov");
        fmp4.extend_from_slice(&24u64.to_be_bytes());
        fmp4.extend_from_slice(&[0u8; 8]);
        assert!(!mp4_contains_moof_box(&fmp4));

        // Append moof (12 bytes)
        fmp4.extend_from_slice(&12u32.to_be_bytes());
        fmp4.extend_from_slice(b"moof");
        fmp4.extend_from_slice(&[0u8; 4]);
        assert!(mp4_contains_moof_box(&fmp4));

        // Malformed / truncated inputs return false without panicking.
        assert!(!mp4_contains_moof_box(&[]));
        assert!(!mp4_contains_moof_box(&[
            0, 0, 0, 4, b'f', b't', b'y', b'p'
        ]));
        assert!(!mp4_contains_moof_box(&[
            0, 0, 0, 1, b'f', b't', b'y', b'p'
        ]));
        assert!(!mp4_contains_moof_box(&[
            0, 0, 0, 4, b'm', b'o', b'o', b'f'
        ]));
        assert!(!mp4_contains_moof_box(&[
            0, 0, 0, 1, b'm', b'o', b'o', b'f'
        ]));
        assert!(!mp4_contains_moof_box(&[
            0, 0, 0, 64, b'm', b'o', b'o', b'f'
        ]));
        assert!(mp4_contains_moof_box(&[
            0, 0, 0, 0, b'm', b'o', b'o', b'f', 1, 2
        ]));
    }

    #[test]
    fn recommended_stream_queue_depth_scales_within_bounds() {
        assert_eq!(recommended_stream_queue_depth(1920, 1080, 30), 3);
        assert_eq!(recommended_stream_queue_depth(1920, 1080, 60), 4);
        assert_eq!(recommended_stream_queue_depth(1920, 1080, 120), 5);
        assert_eq!(recommended_stream_queue_depth(3840, 2160, 30), 4);
        assert_eq!(recommended_stream_queue_depth(3840, 2160, 60), 5);
        assert_eq!(recommended_stream_queue_depth(5120, 2880, 30), 5);
        assert_eq!(recommended_stream_queue_depth(5120, 2880, 60), 6);
    }

    #[test]
    fn gif_delta_patch_into_reuses_buffer_across_calls() {
        let prev = vec![50u8; 4 * 4 * 4];
        let mut curr = prev.clone();
        curr[0] = 200;
        let mut scratch = Vec::with_capacity(64);
        let bounds =
            compute_gif_delta_patch_into(&prev, &curr, 4, 4, 4, &mut scratch).expect("dirty patch");
        assert_eq!(bounds, (0, 0, 1, 1));
        assert_eq!(scratch, vec![200, 50, 50, 255]);
        assert!(compute_gif_delta_patch_into(&prev, &prev, 4, 4, 4, &mut scratch).is_none());
        assert!(scratch.is_empty());
        assert!(scratch.capacity() >= 64);
    }
}
