//! Pure-Rust semantic version parsing and update comparison helpers.

/// Parsed `major.minor.patch` semantic version (ignoring any leading `v` and
/// optional pre-release suffix for ordering).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub is_prerelease: bool,
}

impl SemVer {
    /// Parses a version string such as `"0.0.4"`, `"v0.0.5"`, or `"v0.1.0-rc.1"`.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
        let (core, is_prerelease) = match trimmed.split_once('-') {
            Some((c, _)) => (c, true),
            None => (trimmed, false),
        };
        let core = core.split_once('+').map_or(core, |(c, _)| c);
        let mut parts = core.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
        Some(Self {
            major,
            minor,
            patch,
            is_prerelease,
        })
    }

    /// Returns `true` when `self` is strictly newer than `other`.
    #[must_use]
    pub const fn is_newer_than(self, other: Self) -> bool {
        if self.major != other.major {
            return self.major > other.major;
        }
        if self.minor != other.minor {
            return self.minor > other.minor;
        }
        if self.patch != other.patch {
            return self.patch > other.patch;
        }
        // Final release is newer than a pre-release of the same major.minor.patch.
        !self.is_prerelease && other.is_prerelease
    }
}

/// Returns `true` when `latest` parses to a strictly newer semantic version
/// than `current`.
#[must_use]
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    let (Some(cur), Some(lat)) = (SemVer::parse(current), SemVer::parse(latest)) else {
        return false;
    };
    lat.is_newer_than(cur)
}

/// CPU architecture of a published macOS build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateArch {
    /// Apple Silicon (`aarch64`).
    Arm64,
    /// Intel (`x86_64`).
    X64,
}

impl UpdateArch {
    /// Architecture this binary was compiled for.
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(target_arch = "aarch64") {
            Self::Arm64
        } else {
            Self::X64
        }
    }

    /// Suffix used in release asset names (`arm64` / `x64`).
    #[must_use]
    pub const fn asset_suffix(self) -> &'static str {
        match self {
            Self::Arm64 => "arm64",
            Self::X64 => "x64",
        }
    }
}

/// Release asset name of the updater ZIP, e.g. `Captr-v0.0.13-macos-arm64.zip`.
#[must_use]
pub fn update_package_name(tag: &str, arch: UpdateArch) -> String {
    format!("Captr-{tag}-macos-{}.zip", arch.asset_suffix())
}

/// Download URLs of the updater ZIP and its detached Ed25519 signature
/// (`<zip>.sig`, lowercase hex) for `tag` published in `repo`.
///
/// Returns `None` when `repo` or `tag` contain characters outside the
/// conservative set GitHub allows, so untrusted input can never inject
/// extra URL components.
#[must_use]
pub fn update_package_urls(repo: &str, tag: &str, arch: UpdateArch) -> Option<(String, String)> {
    let repo_ok = repo.split('/').count() == 2
        && repo
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'));
    let tag_ok = !tag.is_empty()
        && SemVer::parse(tag).is_some()
        && tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+'));
    if !repo_ok || !tag_ok {
        return None;
    }
    let zip = format!(
        "https://github.com/{repo}/releases/download/{tag}/{}",
        update_package_name(tag, arch)
    );
    let sig = format!("{zip}.sig");
    Some((zip, sig))
}

/// Decodes a hexadecimal string (case-insensitive, surrounding whitespace
/// ignored). Returns `None` on odd length or non-hex characters.
#[must_use]
pub fn decode_hex(raw: &str) -> Option<Vec<u8>> {
    let hex = raw.trim().as_bytes();
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    let nibble = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    hex.as_chunks::<2>()
        .0
        .iter()
        .map(|[hi, lo]| Some(nibble(*hi)? << 4 | nibble(*lo)?))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_compares_tags_and_prereleases() {
        assert!(is_newer_version("0.0.4", "v0.0.5"));
        assert!(is_newer_version("0.0.4", "0.1.0"));
        assert!(is_newer_version("v0.0.4-rc.1", "v0.0.4"));
        assert!(!is_newer_version("0.0.5", "v0.0.5"));
        assert!(!is_newer_version("0.0.5", "v0.0.4"));
        assert!(!is_newer_version("0.0.5", "v0.0.5-beta.1"));
        assert!(!is_newer_version("invalid", "v0.0.5"));
    }

    #[test]
    fn update_package_urls_are_deterministic_and_validated() {
        let (zip, sig) =
            update_package_urls("hengistchan/captr", "v0.0.13", UpdateArch::Arm64).unwrap();
        assert_eq!(
            zip,
            "https://github.com/hengistchan/captr/releases/download/v0.0.13/Captr-v0.0.13-macos-arm64.zip"
        );
        assert_eq!(sig, format!("{zip}.sig"));
        assert!(update_package_urls("evil/../x", "v0.0.13", UpdateArch::X64).is_none());
        assert!(update_package_urls("a/b", "v1.0.0/../../x", UpdateArch::X64).is_none());
        assert!(update_package_urls("a/b", "latest", UpdateArch::X64).is_none());
        assert!(update_package_urls("a/b/c", "v1.0.0", UpdateArch::X64).is_none());
    }

    #[test]
    fn decode_hex_roundtrips_and_rejects_garbage() {
        assert_eq!(decode_hex(" 00ffA1\n"), Some(vec![0x00, 0xff, 0xa1]));
        assert_eq!(decode_hex("abc"), None);
        assert_eq!(decode_hex("zz"), None);
        assert_eq!(decode_hex(""), Some(Vec::new()));
    }
}
