//! Release update checking, system proxy detection, download/install/relaunch facades.

use crate::error::PlatformError;
use crate::update::{StagedUpdate, UpdateProgress};

#[cfg(target_os = "macos")]
use crate::macos;

/// Information about a newer published GitHub Release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseUpdateInfo {
    /// Release tag name (e.g. `"v0.0.5"`).
    pub tag_name: String,
    /// Human-readable release page URL.
    pub html_url: String,
}

/// Queries the latest release for `repo` (e.g. `"hengistchan/apus"`) by following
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

        if apus_core::update::is_newer_version(current_version, &tag_name) {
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

#[cfg(any(target_os = "macos", test))]
const MAX_RELEASE_API_BYTES: usize = 2 * 1024 * 1024;

#[cfg(target_os = "macos")]
const MAX_CURL_STDERR_BYTES: usize = 8 * 1024;

/// Reads at most `max_bytes` from `reader`, returning `Ok(Err(()))` if the
/// stream yields more than `max_bytes` (preventing chunked responses without
/// `Content-Length` from bypassing `--max-filesize`).
#[cfg(any(target_os = "macos", test))]
fn read_bounded_stream<R: std::io::Read>(
    reader: R,
    max_bytes: usize,
) -> std::io::Result<Result<Vec<u8>, ()>> {
    use std::io::Read;
    let cap = max_bytes.saturating_add(1);
    let mut buf = Vec::new();
    reader.take(cap as u64).read_to_end(&mut buf)?;
    if buf.len() > max_bytes {
        Ok(Err(()))
    } else {
        Ok(Ok(buf))
    }
}

#[cfg(target_os = "macos")]
fn curl_get_text(url: &str, accept: &str, proxy: Option<&str>) -> Result<String, PlatformError> {
    use std::process::Stdio;

    let mut cmd = std::process::Command::new("/usr/bin/curl");
    cmd.args([
        "-fsSL",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--max-filesize",
        &MAX_RELEASE_API_BYTES.to_string(),
        "--max-time",
        "15",
        "-H",
        &format!("Accept: {accept}"),
        "-H",
        "User-Agent: Apus",
    ]);
    if let Some(proxy_url) = proxy {
        cmd.args(["--proxy", proxy_url]);
    }
    let mut child = cmd
        .arg(url)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| PlatformError::Backend(format!("update check failed to run curl: {e}")))?;

    let stdout_pipe = child
        .stdout
        .take()
        .ok_or_else(|| PlatformError::Backend("curl stdout pipe unavailable".into()))?;
    let stderr_pipe = child.stderr.take();
    let stderr_handle = std::thread::spawn(move || {
        stderr_pipe
            .and_then(|s| read_bounded_stream(s, MAX_CURL_STDERR_BYTES).ok())
            .and_then(Result::ok)
            .unwrap_or_default()
    });

    let read_res = read_bounded_stream(stdout_pipe, MAX_RELEASE_API_BYTES);
    let body_bytes = match read_res {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(())) => {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stderr_handle.join();
            return Err(PlatformError::Backend(format!(
                "update check response exceeds maximum allowed size ({MAX_RELEASE_API_BYTES} bytes)"
            )));
        }
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stderr_handle.join();
            return Err(PlatformError::Backend(format!(
                "update check failed reading response: {e}"
            )));
        }
    };

    let status = child
        .wait()
        .map_err(|e| PlatformError::Backend(format!("update check failed waiting on curl: {e}")))?;
    let stderr_bytes = stderr_handle.join().unwrap_or_default();

    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr_bytes);
        return Err(PlatformError::Backend(format!(
            "update check HTTP error: {}",
            stderr.trim()
        )));
    }
    Ok(String::from_utf8_lossy(&body_bytes).into_owned())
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
    apus_core::update::SemVer::parse(tag)?;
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
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--max-time",
        "15",
        "-o",
        "/dev/null",
        "-w",
        "%{url_effective}",
        "-A",
        "Apus",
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
    let expected_prefix = format!("https://github.com/{repo}/");
    let html_url = extract_top_level_json_string(&body, "html_url")
        .filter(|u| apus_core::ocr::is_safe_https_url(u) && u.starts_with(&expected_prefix))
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

    let parse_hex4 = |idx: &mut usize| -> Option<u16> {
        let end = idx.checked_add(4)?;
        if end > len {
            return None;
        }
        let s = json.get(*idx..end)?;
        let val = u16::from_str_radix(s, 16).ok()?;
        *idx = end;
        Some(val)
    };

    let parse_string = |idx: &mut usize| -> Option<String> {
        if *idx >= len || !json.is_char_boundary(*idx) || bytes[*idx] != b'"' {
            return None;
        }
        *idx += 1;
        let mut out = String::new();
        while *idx < len {
            let slice = json.get(*idx..)?;
            let ch = slice.chars().next()?;
            *idx += ch.len_utf8();
            if ch == '\\' {
                let esc_slice = json.get(*idx..)?;
                let esc = esc_slice.chars().next()?;
                *idx += esc.len_utf8();
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'b' => out.push('\u{0008}'),
                    'f' => out.push('\u{000c}'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'u' => {
                        let code = parse_hex4(idx)?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            // High surrogate: require a paired low surrogate `\uXXXX`.
                            let next = json.get(*idx..)?;
                            if !next.starts_with("\\u") {
                                return None;
                            }
                            *idx += 2;
                            let low = parse_hex4(idx)?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return None;
                            }
                            let combined = 0x10000
                                + ((u32::from(code) - 0xD800) << 10)
                                + (u32::from(low) - 0xDC00);
                            out.push(char::from_u32(combined)?);
                        } else if (0xDC00..=0xDFFF).contains(&code) {
                            return None;
                        } else {
                            out.push(char::from_u32(u32::from(code))?);
                        }
                    }
                    other => out.push(other),
                }
            } else if ch == '"' {
                return Some(out);
            } else {
                out.push(ch);
            }
        }
        None
    };

    while i < len {
        let ch = json.get(i..).and_then(|s| s.chars().next())?;
        match ch {
            '{' | '[' => {
                depth += 1;
                i += 1;
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                i += 1;
            }
            '"' => {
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
                i += ch.len_utf8();
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn top_level_json_ignores_nested_and_body_mentions() {
        let sample = r#"{
            "body": "Fixes \"tag_name\": \"v9.9.9\" parsing in nested text",
            "author": { "tag_name": "v8.8.8", "html_url": "https://evil.example" },
            "tag_name": "v0.0.5",
            "html_url": "https://github.com/hengistchan/apus/releases/tag/v0.0.5"
        }"#;
        assert_eq!(
            extract_top_level_json_string(sample, "tag_name").as_deref(),
            Some("v0.0.5")
        );
        assert_eq!(
            extract_top_level_json_string(sample, "html_url").as_deref(),
            Some("https://github.com/hengistchan/apus/releases/tag/v0.0.5")
        );
    }

    #[test]
    fn ungh_release_tag_parses_nested_release_object_and_ignores_markdown() {
        let sample = r#"{"release":{"id":473292152,"tag":"v0.0.8","markdown":"Mentions \"tag\":\"v9.9.9\""}}"#;
        assert_eq!(extract_ungh_release_tag(sample).as_deref(), Some("v0.0.8"));
    }

    #[test]
    fn json_parser_handles_multibyte_escapes_unicode_and_truncation() {
        let escaped_utf8 = r#"{"body":"\\\u00e9\\中","tag_name":"v1.2.3\u002drc.1"}"#;
        assert_eq!(
            extract_top_level_json_string(escaped_utf8, "body").as_deref(),
            Some("\\é\\中")
        );
        assert_eq!(
            extract_top_level_json_string(escaped_utf8, "tag_name").as_deref(),
            Some("v1.2.3-rc.1")
        );

        let surrogate = r#"{"body":"emoji \uD83D\uDE00","tag_name":"v2.0.0"}"#;
        assert_eq!(
            extract_top_level_json_string(surrogate, "body").as_deref(),
            Some("emoji 😀")
        );

        // Truncated or malformed escapes must return None without panicking.
        assert_eq!(
            extract_top_level_json_string(r#"{"tag_name":"\"#, "tag_name"),
            None
        );
        assert_eq!(
            extract_top_level_json_string(r#"{"tag_name":"\u12"#, "tag_name"),
            None
        );
        assert_eq!(
            extract_top_level_json_string(r#"{"tag_name":"\uD83D"}"#, "tag_name"),
            None
        );
        assert_eq!(
            extract_top_level_json_string(r#"{"tag_name":"\uDC00"}"#, "tag_name"),
            None
        );
        assert_eq!(extract_top_level_json_string(r#"{"a":"中"#, "a"), None);
    }

    #[test]
    fn bounded_stream_rejects_oversized_chunked_payload() {
        let within = vec![b'a'; 128];
        let ok = read_bounded_stream(within.as_slice(), 128).unwrap();
        assert_eq!(ok.unwrap().len(), 128);

        let oversized = vec![b'b'; 129];
        let err = read_bounded_stream(oversized.as_slice(), 128).unwrap();
        assert!(err.is_err());

        // An unbounded infinite stream (modeling chunked responses with no
        // Content-Length) must be aborted at `MAX_RELEASE_API_BYTES`.
        let infinite = read_bounded_stream(std::io::repeat(b'x'), MAX_RELEASE_API_BYTES).unwrap();
        assert!(infinite.is_err());
    }

    #[test]
    fn release_redirect_url_yields_tag() {
        assert_eq!(
            tag_from_release_url("https://github.com/hengistchan/apus/releases/tag/v0.0.13\n")
                .as_deref(),
            Some("v0.0.13")
        );
        assert_eq!(
            tag_from_release_url("https://github.com/hengistchan/apus/releases"),
            None
        );
        assert_eq!(
            tag_from_release_url("https://github.com/a/b/releases/tag/not-a-version"),
            None
        );
    }
}
