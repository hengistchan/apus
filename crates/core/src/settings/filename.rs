//! Pure-Rust timestamped filename formatting and civil date/time conversion.
//!
//! Uses Howard Hinnant's `civil_from_days` algorithm so Apus formats readable
//! local timestamps (e.g. `Apus-2026-12-23-16-45-00.png`) with zero external
//! date/time crate dependencies.

/// Default filename template used for saved screenshots and exports.
pub const DEFAULT_FILENAME_TEMPLATE: &str = "{prefix}-{date}-{time}";

/// Maximum total filename byte length (POSIX / APFS / NTFS limit).
const MAX_FILENAME_BYTES: usize = 255;
/// Maximum byte length reserved for the filename stem before extension and collision suffix.
const MAX_STEM_BYTES: usize = 200;
/// Bytes reserved for collision-avoidance suffixes such as `-999`.
const COLLISION_SUFFIX_RESERVE: usize = 8;
/// Maximum sanitized extension byte length.
const MAX_EXT_BYTES: usize = 16;

/// Calendar date and wall-clock time resolved from a Unix timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CivilDateTime {
    /// Proleptic Gregorian year (e.g. `2026`).
    pub year: i32,
    /// Month of year (`1..=12`).
    pub month: u8,
    /// Day of month (`1..=31`).
    pub day: u8,
    /// Hour of day (`0..=23`).
    pub hour: u8,
    /// Minute of hour (`0..=59`).
    pub minute: u8,
    /// Second of minute (`0..=59`).
    pub second: u8,
}

impl CivilDateTime {
    /// Formats the date component as `YYYY-MM-DD`.
    #[must_use]
    pub fn format_date(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    /// Formats the time component as `HH-MM-SS` (filesystem-safe, no colons).
    #[must_use]
    pub fn format_time(self) -> String {
        format!("{:02}-{:02}-{:02}", self.hour, self.minute, self.second)
    }
}

/// Converts a Unix timestamp (seconds since `1970-01-01T00:00:00Z`) plus a
/// UTC offset in seconds (e.g. `+28_800` for UTC+8, `-28_800` for UTC-8) into
/// a proleptic Gregorian [`CivilDateTime`].
///
/// Implements Howard Hinnant's branchless `civil_from_days` algorithm.
/// Input timestamps are clamped to `[0000-01-01, 9999-12-31]` so arithmetic
/// never overflows even for extreme inputs.
#[must_use]
pub fn civil_from_unix(unix_secs: u64, utc_offset_secs: i32) -> CivilDateTime {
    const SECS_PER_DAY: i128 = 86_400;
    const MIN_ADJUSTED: i128 = -62_167_219_200; // 0000-01-01T00:00:00Z
    const MAX_ADJUSTED: i128 = 253_402_300_799; // 9999-12-31T23:59:59Z

    let adjusted = i128::from(unix_secs)
        .saturating_add(i128::from(utc_offset_secs))
        .clamp(MIN_ADJUSTED, MAX_ADJUSTED);

    let days = adjusted.div_euclid(SECS_PER_DAY) as i64;
    let secs_of_day = adjusted.rem_euclid(SECS_PER_DAY) as u32;

    // Howard Hinnant's civil_from_days (days since 1970-01-01).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64; // [0, 146_096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let day = (doy - (153 * mp + 2) / 5 + 1) as u8; // [1, 31]
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u8; // [1, 12]
    let year = if month <= 2 { y + 1 } else { y } as i32;

    let hour = (secs_of_day / 3_600) as u8;
    let minute = ((secs_of_day % 3_600) / 60) as u8;
    let second = (secs_of_day % 60) as u8;

    CivilDateTime {
        year,
        month,
        day,
        hour,
        minute,
        second,
    }
}

/// Formats a filesystem-safe filename from a template, prefix, extension,
/// Unix timestamp, and UTC offset in seconds.
///
/// Supported template tokens:
/// - `{prefix}` — sanitized file prefix (falls back to `"Apus"` if empty)
/// - `{date}` — `YYYY-MM-DD`
/// - `{time}` — `HH-MM-SS`
/// - `{unix}` — raw Unix timestamp in seconds
///
/// Path separators, invalid filename characters (`/`, `\`, `:`, `*`, `?`, `"`,
/// `<`, `>`, `|`, control chars), Unicode bidi/format chars, and `..` traversal
/// sequences are sanitized. Template substitution runs in a single pass so
/// token-like text inside `prefix` is never re-expanded. Rendered stems are
/// truncated on a UTF-8 char boundary so the final filename stays safely below
/// 255 bytes (leaving room for collision suffixes such as `-999`), and Windows
/// reserved device stems (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`9`, `LPT1`–`9`)
/// are prefixed with `_`.
/// If the rendered stem is empty, it falls back safely to
/// `{prefix}-{date}-{time}`.
#[must_use]
pub fn format_filename(
    template: &str,
    prefix: &str,
    ext: &str,
    unix_secs: u64,
    utc_offset_secs: i32,
) -> String {
    let dt = civil_from_unix(unix_secs, utc_offset_secs);
    let date = dt.format_date();
    let time = dt.format_time();
    let unix = unix_secs.to_string();

    let safe_prefix = {
        let cleaned = sanitize_component(prefix);
        if cleaned.is_empty() {
            "Apus".to_string()
        } else {
            cleaned
        }
    };

    let raw_template = template.trim();
    let active_template = if raw_template.is_empty() {
        DEFAULT_FILENAME_TEMPLATE
    } else {
        raw_template
    };

    let rendered = expand_template_single_pass(active_template, &safe_prefix, &date, &time, &unix);

    let safe_ext = sanitize_extension(ext);
    let ext_overhead = if safe_ext.is_empty() {
        0
    } else {
        1 + safe_ext.len()
    };
    let max_stem_bytes = MAX_STEM_BYTES
        .min(MAX_FILENAME_BYTES.saturating_sub(ext_overhead + COLLISION_SUFFIX_RESERVE));

    let raw_stem = {
        let cleaned = sanitize_component(&rendered);
        if cleaned.is_empty() {
            format!("{safe_prefix}-{date}-{time}")
        } else {
            cleaned
        }
    };
    let stem = finalize_stem(&raw_stem, max_stem_bytes);

    if safe_ext.is_empty() {
        stem
    } else {
        format!("{stem}.{safe_ext}")
    }
}

/// Expands `{prefix}`, `{date}`, `{time}`, and `{unix}` in a single forward pass
/// so replacement values containing brace tokens are never re-expanded.
fn expand_template_single_pass(
    template: &str,
    prefix: &str,
    date: &str,
    time: &str,
    unix: &str,
) -> String {
    let mut out = String::with_capacity(template.len() + prefix.len() + 32);
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open..];
        if let Some(after) = after_open.strip_prefix("{prefix}") {
            out.push_str(prefix);
            rest = after;
        } else if let Some(after) = after_open.strip_prefix("{date}") {
            out.push_str(date);
            rest = after;
        } else if let Some(after) = after_open.strip_prefix("{time}") {
            out.push_str(time);
            rest = after;
        } else if let Some(after) = after_open.strip_prefix("{unix}") {
            out.push_str(unix);
            rest = after;
        } else {
            out.push('{');
            rest = &after_open[1..];
        }
    }
    out.push_str(rest);
    out
}

/// Returns `true` for Unicode bidi/zero-width/BOM format characters that can
/// visually spoof filenames, URLs, or extensions.
#[must_use]
pub const fn is_bidi_or_format_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
    )
}

/// Truncates `s` to at most `max_bytes` bytes on a valid UTF-8 char boundary.
fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Returns `true` if the stem (before any `.` suffix) matches a Windows
/// reserved device name (case-insensitive).
fn is_windows_reserved_name(stem: &str) -> bool {
    let base = stem.split('.').next().unwrap_or(stem);
    let trimmed = base.trim_end_matches([' ', '.']);
    if trimmed.eq_ignore_ascii_case("CON")
        || trimmed.eq_ignore_ascii_case("PRN")
        || trimmed.eq_ignore_ascii_case("AUX")
        || trimmed.eq_ignore_ascii_case("NUL")
    {
        return true;
    }
    let bytes = trimmed.as_bytes();
    bytes.len() == 4
        && (bytes[..3].eq_ignore_ascii_case(b"COM") || bytes[..3].eq_ignore_ascii_case(b"LPT"))
        && bytes[3].is_ascii_digit()
}

/// Applies UTF-8 byte-length truncation and Windows reserved device name guards.
fn finalize_stem(raw_stem: &str, max_stem_bytes: usize) -> String {
    let trimmed_cap = max_stem_bytes.max(1);
    let mut stem = truncate_utf8_bytes(raw_stem, trimmed_cap)
        .trim_matches(|c: char| c.is_whitespace() || c == '.' || c == '-')
        .to_string();
    if stem.is_empty() {
        stem = "Apus".to_string();
    }
    if is_windows_reserved_name(&stem) {
        let inner = truncate_utf8_bytes(&stem, trimmed_cap.saturating_sub(1));
        stem = format!("_{inner}");
    }
    stem
}

/// Sanitizes a single filename component (without extension), stripping Unicode
/// bidi/format characters, replacing path separators and reserved characters
/// with `-`, collapsing `..` sequences, and trimming leading/trailing dots,
/// whitespace, and hyphens.
fn sanitize_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_sep = false;

    for ch in input.chars() {
        if is_bidi_or_format_char(ch) {
            continue;
        }
        let invalid = ch.is_control()
            || matches!(
                ch,
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0'
            );
        if invalid {
            if !prev_sep && !out.is_empty() {
                out.push('-');
                prev_sep = true;
            }
        } else {
            out.push(ch);
            prev_sep = ch == '-';
        }
    }

    // Collapse traversal runs ("..") into a single hyphen.
    while out.contains("..") {
        out = out.replace("..", "-");
    }

    out.trim_matches(|c: char| c.is_whitespace() || c == '.' || c == '-')
        .to_string()
}

/// Sanitizes a file extension, keeping only ASCII alphanumeric characters up to
/// [`MAX_EXT_BYTES`] bytes.
fn sanitize_extension(ext: &str) -> String {
    ext.trim()
        .trim_start_matches('.')
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(MAX_EXT_BYTES)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_from_unix_matches_known_dates_and_leap_years() {
        assert_eq!(
            civil_from_unix(0, 0),
            CivilDateTime {
                year: 1970,
                month: 1,
                day: 1,
                hour: 0,
                minute: 0,
                second: 0,
            }
        );
        // 2023-11-14 22:13:20 UTC
        assert_eq!(
            civil_from_unix(1_700_000_000, 0),
            CivilDateTime {
                year: 2023,
                month: 11,
                day: 14,
                hour: 22,
                minute: 13,
                second: 20,
            }
        );
        // Leap day: 2024-02-29 12:34:56 UTC
        assert_eq!(
            civil_from_unix(1_709_210_096, 0),
            CivilDateTime {
                year: 2024,
                month: 2,
                day: 29,
                hour: 12,
                minute: 34,
                second: 56,
            }
        );
        // Century leap year: 2000-02-29 00:00:00 UTC
        assert_eq!(
            civil_from_unix(951_782_400, 0),
            CivilDateTime {
                year: 2000,
                month: 2,
                day: 29,
                hour: 0,
                minute: 0,
                second: 0,
            }
        );
        // Non-leap century: 2100-03-01 00:00:00 UTC (no Feb 29 in 2100)
        assert_eq!(
            civil_from_unix(4_107_542_400, 0),
            CivilDateTime {
                year: 2100,
                month: 3,
                day: 1,
                hour: 0,
                minute: 0,
                second: 0,
            }
        );
        // Negative offset crosses year boundary: 1969-12-31 16:00:00
        assert_eq!(
            civil_from_unix(0, -8 * 3_600),
            CivilDateTime {
                year: 1969,
                month: 12,
                day: 31,
                hour: 16,
                minute: 0,
                second: 0,
            }
        );
        // Positive offset crosses day boundary into leap day: 2024-02-29 00:59:59
        assert_eq!(
            civil_from_unix(1_709_164_799, 3_600),
            CivilDateTime {
                year: 2024,
                month: 2,
                day: 29,
                hour: 0,
                minute: 59,
                second: 59,
            }
        );
        // Extreme inputs clamp cleanly without panicking.
        let clamped_max = civil_from_unix(u64::MAX, i32::MAX);
        assert_eq!(clamped_max.year, 9999);
    }

    #[test]
    fn format_filename_supports_tokens_sanitizes_and_falls_back() {
        // 2024-02-29 12:34:56 UTC -> +08:00 is 2024-02-29 20:34:56
        assert_eq!(
            format_filename(
                DEFAULT_FILENAME_TEMPLATE,
                "Apus",
                "png",
                1_709_210_096,
                8 * 3_600
            ),
            "Apus-2024-02-29-20-34-56.png"
        );
        assert_eq!(
            format_filename(
                "{prefix}_{unix}",
                "Apus-Recording",
                ".mp4",
                1_709_210_096,
                0
            ),
            "Apus-Recording_1709210096.mp4"
        );
        // Traversal and invalid path chars are sanitized.
        let dangerous = format_filename(
            "../../{prefix}:evil\\name*?<>|\"test",
            "My/Shot",
            "jpg!",
            1_709_210_096,
            0,
        );
        assert!(!dangerous.contains('/'));
        assert!(!dangerous.contains('\\'));
        assert!(!dangerous.contains(':'));
        assert!(!dangerous.contains(".."));
        assert!(dangerous.ends_with(".jpg"));
        assert!(!dangerous.contains('!'));

        // Empty template & empty prefix fall back cleanly.
        assert_eq!(
            format_filename("   ", "///", "webp", 1_709_210_096, 0),
            "Apus-2024-02-29-12-34-56.webp"
        );
        // Template containing only invalid chars falls back to default stem.
        assert_eq!(
            format_filename("///..::", "Shot", "", 1_709_210_096, 0),
            "Shot-2024-02-29-12-34-56"
        );
    }

    #[test]
    fn format_filename_prevents_cross_token_expansion() {
        let out = format_filename("{prefix}-{date}", "{date}{unix}", "png", 1_709_210_096, 0);
        assert_eq!(out, "{date}{unix}-2024-02-29.png");
    }

    #[test]
    fn format_filename_strips_bidi_and_zero_width_chars() {
        let out = format_filename(
            "{prefix}",
            "shot\u{202e}gnp\u{200b}\u{feff}\u{2060}\u{2066}end\u{2069}\u{206f}",
            "png",
            1_709_210_096,
            0,
        );
        assert_eq!(out, "shotgnpend.png");
    }

    #[test]
    fn format_filename_caps_length_on_utf8_boundary() {
        let long_prefix = "截".repeat(120); // 360 bytes
        let long_ext = "a".repeat(50);
        let out = format_filename("{prefix}", &long_prefix, &long_ext, 1_709_210_096, 0);
        assert!(out.len() <= MAX_FILENAME_BYTES - COLLISION_SUFFIX_RESERVE);
        let (stem, ext) = out.rsplit_once('.').expect("extension present");
        assert!(stem.len() <= MAX_STEM_BYTES);
        assert!(stem.chars().all(|c| c == '截'));
        assert_eq!(ext.len(), MAX_EXT_BYTES);
    }

    #[test]
    fn format_filename_guards_windows_reserved_names() {
        for name in [
            "CON", "con", "PRN", "aux", "NUL", "com0", "COM0", "com1", "COM9", "lpt0", "LPT0",
            "LPT1", "lpt9",
        ] {
            let out = format_filename("{prefix}", name, "png", 1_709_210_096, 0);
            assert!(
                out.starts_with('_'),
                "expected reserved name {name} to be prefixed, got {out}"
            );
            assert!(out.ends_with(".png"));
        }
        assert_eq!(
            format_filename("{prefix}.backup", "con", "png", 1_709_210_096, 0),
            "_con.backup.png"
        );
        assert_eq!(
            format_filename("{prefix}-ok", "CON", "png", 1_709_210_096, 0),
            "CON-ok.png"
        );
    }
}
