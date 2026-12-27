//! Signed in-app updater for macOS: download, authenticate, extract, verify
//! the bundle, then swap it into place with a detached helper and relaunch.

use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use apus_core::update::{SemVer, UpdateArch, is_newer_version, update_package_urls};

use crate::error::PlatformError;
use crate::update::{StagedUpdate, UPDATE_PUBLIC_KEY_HEX, UpdateProgress, verify_update_signature};

/// Bundle identifier every published update must carry.
pub const BUNDLE_ID: &str = "com.apus.app";

/// Prefix for staging directories created under the system temp directory.
const STAGING_DIR_PREFIX: &str = "apus-update-";

/// Upper bound for a single package download.
const DOWNLOAD_TIMEOUT_SECS: &str = "900";

/// Maximum allowed size of a detached Ed25519 signature file (bytes).
const MAX_SIG_BYTES: u64 = 1024;

/// Maximum allowed size of an update ZIP archive (200 MiB).
const MAX_UPDATE_ZIP_BYTES: u64 = 200 * 1024 * 1024;

/// Maximum bytes read from `curl` stderr for diagnostics.
const MAX_CURL_STDERR_BYTES: u64 = 8 * 1024;

/// Swaps the app bundle once the running process has exited, restoring the
/// previous bundle if the move fails, then relaunches. Aborts cleanly without
/// touching the running app if the old process does not exit within 15s.
/// Arguments are passed positionally so paths are never interpolated into the script.
const INSTALL_SCRIPT: &str = r#"
pid="$1"; new="$2"; target="$3"; work="$4"
i=0
while kill -0 "$pid" 2>/dev/null && [ "$i" -lt 150 ]; do sleep 0.1; i=$((i+1)); done
if kill -0 "$pid" 2>/dev/null; then
  rm -rf "$work"
  exit 1
fi
bak="$target.apus-old"
rm -rf "$bak"
if mv "$target" "$bak"; then
  if mv "$new" "$target"; then
    rm -rf "$bak"
    /usr/bin/xattr -cr "$target" 2>/dev/null || true
  else
    rm -rf "$target"
    mv "$bak" "$target"
  fi
fi
/usr/bin/open "$target"
rm -rf "$work"
"#;

/// Relaunches the app after the current process exits.
const RELAUNCH_SCRIPT: &str = r#"
pid="$1"; target="$2"
i=0
while kill -0 "$pid" 2>/dev/null && [ "$i" -lt 150 ]; do sleep 0.1; i=$((i+1)); done
/usr/bin/open "$target"
"#;

/// Returns the `.app` bundle containing the running executable.
///
/// # Errors
/// Fails when the process is not running from an app bundle (e.g. `cargo run`).
pub fn current_app_bundle() -> Result<PathBuf, PlatformError> {
    let exe = std::env::current_exe()
        .map_err(|e| PlatformError::Backend(format!("cannot locate executable: {e}")))?;
    exe.ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .map(Path::to_path_buf)
        .ok_or_else(|| PlatformError::Backend("not running from an application bundle".to_string()))
}

fn backend(msg: impl Into<String>) -> PlatformError {
    PlatformError::Backend(msg.into())
}

fn staging_root(app_path: &Path) -> Option<&Path> {
    if app_path.file_name()? != std::ffi::OsStr::new("Apus.app") {
        return None;
    }
    let root = app_path.parent()?.parent()?;
    let name = root.file_name()?.to_str()?;
    if !name.starts_with(STAGING_DIR_PREFIX) {
        return None;
    }
    let temp_dir = std::env::temp_dir();
    let root_parent = root.parent()?;
    let in_temp = root_parent == temp_dir
        || (std::fs::canonicalize(root_parent).ok() == std::fs::canonicalize(&temp_dir).ok()
            && std::fs::canonicalize(&temp_dir).is_ok());
    in_temp.then_some(root)
}

fn cleanup_staging_dir(app_path: &Path) {
    if let Some(root) = staging_root(app_path) {
        let _ = std::fs::remove_dir_all(root);
    }
}

fn curl_command(proxy: Option<&str>, enforce_https: bool) -> Command {
    let mut cmd = Command::new("/usr/bin/curl");
    cmd.args(["-fsSL", "-A", "Apus"]);
    if enforce_https {
        cmd.args(["--proto", "=https", "--proto-redir", "=https"]);
    }
    if let Some(p) = proxy {
        cmd.args(["--proxy", p]);
    }
    cmd
}

fn run_curl_stdout_bounded(
    cmd: &mut Command,
    max_bytes: u64,
    label: &str,
) -> Result<Vec<u8>, PlatformError> {
    use std::io::Read;

    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| backend(format!("cannot fetch {label}: {e}")))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| backend(format!("cannot read {label}: stdout unavailable")))?;
    let stderr_pipe = child.stderr.take();
    let stderr_handle = std::thread::spawn(move || {
        let mut err_buf = Vec::new();
        if let Some(s) = stderr_pipe {
            let _ = s.take(MAX_CURL_STDERR_BYTES).read_to_end(&mut err_buf);
        }
        err_buf
    });

    let mut buf = Vec::new();
    let read_res = stdout
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf);
    if let Err(e) = read_res {
        let _ = child.kill();
        let _ = child.wait();
        let _ = stderr_handle.join();
        return Err(backend(format!("cannot read {label}: {e}")));
    }
    if buf.len() as u64 > max_bytes {
        let _ = child.kill();
        let _ = child.wait();
        let _ = stderr_handle.join();
        return Err(backend(format!(
            "{label} exceeds maximum allowed size ({max_bytes} bytes)"
        )));
    }

    let status = child
        .wait()
        .map_err(|e| backend(format!("cannot fetch {label}: {e}")))?;
    let _ = stderr_handle.join();
    if !status.success() {
        return Err(backend(format!("{label} is not published")));
    }
    Ok(buf)
}

fn download_curl_to_file_bounded(
    cmd: &mut Command,
    dst_path: &Path,
    max_bytes: u64,
    total: Option<u64>,
    on_progress: &mut dyn FnMut(UpdateProgress),
    cancel: &AtomicBool,
) -> Result<u64, PlatformError> {
    use std::io::{Read, Write};

    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| backend(format!("cannot start download: {e}")))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| backend("download stdout pipe unavailable"))?;
    let stderr_pipe = child.stderr.take();
    let stderr_handle = std::thread::spawn(move || {
        let mut err_buf = Vec::new();
        if let Some(s) = stderr_pipe {
            let _ = s.take(MAX_CURL_STDERR_BYTES).read_to_end(&mut err_buf);
        }
        String::from_utf8_lossy(&err_buf).trim().to_string()
    });

    let written_atomic = Arc::new(AtomicU64::new(0));
    let exceeded_atomic = Arc::new(AtomicBool::new(false));
    let written_bg = Arc::clone(&written_atomic);
    let exceeded_bg = Arc::clone(&exceeded_atomic);
    let dst_bg = dst_path.to_path_buf();

    // Stream curl stdout directly to disk with a hard byte ceiling so chunked
    // responses without Content-Length cannot bypass `--max-filesize`.
    let copy_handle = std::thread::spawn(move || -> Result<(), String> {
        let mut file = std::fs::File::create(&dst_bg)
            .map_err(|e| format!("cannot create download file: {e}"))?;
        let mut chunk = [0_u8; 64 * 1024];
        let mut total_written: u64 = 0;
        loop {
            let n = stdout
                .read(&mut chunk)
                .map_err(|e| format!("cannot read download stream: {e}"))?;
            if n == 0 {
                break;
            }
            let next_total = total_written.saturating_add(n as u64);
            if next_total > max_bytes {
                exceeded_bg.store(true, Ordering::Release);
                return Ok(());
            }
            file.write_all(&chunk[..n])
                .map_err(|e| format!("cannot write download file: {e}"))?;
            total_written = next_total;
            written_bg.store(total_written, Ordering::Release);
        }
        file.flush()
            .map_err(|e| format!("cannot flush download file: {e}"))?;
        Ok(())
    });

    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = copy_handle.join();
            let _ = stderr_handle.join();
            let _ = std::fs::remove_file(dst_path);
            return Err(backend("update download cancelled"));
        }
        if exceeded_atomic.load(Ordering::Acquire) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = copy_handle.join();
            let _ = stderr_handle.join();
            let _ = std::fs::remove_file(dst_path);
            return Err(backend(format!(
                "update package exceeds maximum allowed size ({max_bytes} bytes)"
            )));
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                let downloaded = written_atomic.load(Ordering::Acquire);
                on_progress(UpdateProgress { downloaded, total });
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = copy_handle.join();
                let _ = stderr_handle.join();
                let _ = std::fs::remove_file(dst_path);
                return Err(backend(format!("download failed: {e}")));
            }
        }
    };

    let copy_res = copy_handle
        .join()
        .unwrap_or_else(|_| Err("download writer thread panicked".to_string()));
    let stderr = stderr_handle.join().unwrap_or_default();

    if exceeded_atomic.load(Ordering::Acquire) {
        let _ = std::fs::remove_file(dst_path);
        return Err(backend(format!(
            "update package exceeds maximum allowed size ({max_bytes} bytes)"
        )));
    }
    if let Err(err) = copy_res {
        let _ = std::fs::remove_file(dst_path);
        return Err(backend(err));
    }
    if !status.success() {
        let _ = std::fs::remove_file(dst_path);
        return Err(backend(format!("download failed: {stderr}")));
    }
    Ok(written_atomic.load(Ordering::Acquire))
}

fn read_file_bounded(path: &Path, max_bytes: u64) -> Result<Vec<u8>, PlatformError> {
    use std::io::Read;
    let file =
        std::fs::File::open(path).map_err(|e| backend(format!("cannot open package: {e}")))?;
    let meta = file
        .metadata()
        .map_err(|e| backend(format!("cannot stat package: {e}")))?;
    if meta.len() == 0 {
        return Err(backend("update package is empty"));
    }
    if meta.len() > max_bytes {
        return Err(backend(format!(
            "update package exceeds maximum allowed size ({} bytes)",
            max_bytes
        )));
    }
    let mut buf = Vec::with_capacity(meta.len() as usize);
    file.take(max_bytes + 1)
        .read_to_end(&mut buf)
        .map_err(|e| backend(format!("cannot read package: {e}")))?;
    if buf.len() as u64 > max_bytes {
        return Err(backend(format!(
            "update package exceeds maximum allowed size ({} bytes)",
            max_bytes
        )));
    }
    Ok(buf)
}

fn remote_content_length(url: &str, proxy: Option<&str>, enforce_https: bool) -> Option<u64> {
    let out = curl_command(proxy, enforce_https)
        .args(["-I", "--max-time", "15", url])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<u64>().ok())
                .flatten()
        })
        .next_back()
        .filter(|n| *n > 0)
}

/// Downloads, authenticates and extracts the update published under `tag`.
///
/// Blocking: call off the UI thread. `on_progress` is invoked roughly every
/// 150ms while downloading; setting `cancel` aborts the transfer.
///
/// # Errors
/// Fails on network errors, cancellation, a missing/invalid signature, or a
/// bundle that does not pass `codesign --verify`, version, and identifier checks.
pub fn download_update(
    repo: &str,
    tag: &str,
    proxy: Option<&str>,
    on_progress: &mut dyn FnMut(UpdateProgress),
    cancel: &AtomicBool,
) -> Result<StagedUpdate, PlatformError> {
    let (zip_url, sig_url) = update_package_urls(repo, tag, UpdateArch::current())
        .ok_or_else(|| backend("invalid release repository or tag"))?;

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let work_dir = std::env::temp_dir().join(format!(
        "{STAGING_DIR_PREFIX}{}-{nonce}",
        std::process::id()
    ));
    std::fs::create_dir_all(&work_dir)
        .map_err(|e| backend(format!("cannot create staging dir: {e}")))?;
    let result = stage_update(
        &work_dir,
        UPDATE_PUBLIC_KEY_HEX,
        tag,
        &zip_url,
        &sig_url,
        proxy,
        true,
        on_progress,
        cancel,
    );
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&work_dir);
    }
    result
}

#[allow(clippy::too_many_arguments)] // Private pipeline step; a params struct adds no clarity.
fn stage_update(
    work_dir: &Path,
    public_key_hex: &str,
    tag: &str,
    zip_url: &str,
    sig_url: &str,
    proxy: Option<&str>,
    enforce_https: bool,
    on_progress: &mut dyn FnMut(UpdateProgress),
    cancel: &AtomicBool,
) -> Result<StagedUpdate, PlatformError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(backend("update download cancelled"));
    }

    // Fail fast before downloading the full archive if this release has no signature.
    let mut sig_cmd = curl_command(proxy, enforce_https);
    sig_cmd.args([
        "--max-time",
        "30",
        "--max-filesize",
        &MAX_SIG_BYTES.to_string(),
        sig_url,
    ]);
    let sig_bytes = run_curl_stdout_bounded(&mut sig_cmd, MAX_SIG_BYTES, "update signature")?;
    let sig_hex = String::from_utf8_lossy(&sig_bytes).trim().to_string();
    if sig_hex.is_empty() {
        return Err(backend("update signature is empty"));
    }

    let zip_path = work_dir.join("update.zip");
    let total = remote_content_length(zip_url, proxy, enforce_https);
    if let Some(len) = total
        && len > MAX_UPDATE_ZIP_BYTES
    {
        return Err(backend(format!(
            "update package exceeds maximum allowed size ({MAX_UPDATE_ZIP_BYTES} bytes)"
        )));
    }

    let mut dl_cmd = curl_command(proxy, enforce_https);
    dl_cmd
        .args([
            "--max-time",
            DOWNLOAD_TIMEOUT_SECS,
            "--max-filesize",
            &MAX_UPDATE_ZIP_BYTES.to_string(),
        ])
        .arg(zip_url);
    let size = download_curl_to_file_bounded(
        &mut dl_cmd,
        &zip_path,
        MAX_UPDATE_ZIP_BYTES,
        total,
        on_progress,
        cancel,
    )?;
    on_progress(UpdateProgress {
        downloaded: size,
        total: total.or(Some(size)),
    });

    // Authenticate before touching the archive contents.
    let zip_bytes = read_file_bounded(&zip_path, MAX_UPDATE_ZIP_BYTES)?;
    verify_update_signature(public_key_hex, &zip_bytes, &sig_hex)?;
    drop(zip_bytes);

    let extract_dir = work_dir.join("extracted");
    let ditto = Command::new("/usr/bin/ditto")
        .args(["-x", "-k"])
        .arg(&zip_path)
        .arg(&extract_dir)
        .status()
        .map_err(|e| backend(format!("cannot extract update: {e}")))?;
    if !ditto.success() {
        return Err(backend("cannot extract update package"));
    }
    let app_path = extract_dir.join("Apus.app");
    verify_bundle(&app_path, tag, env!("CARGO_PKG_VERSION"))?;
    let _ = std::fs::remove_file(&zip_path);

    Ok(StagedUpdate {
        tag: tag.to_string(),
        app_path,
    })
}

fn verify_bundle(
    app: &Path,
    expected_tag: &str,
    current_version: &str,
) -> Result<(), PlatformError> {
    if !app.is_dir() {
        return Err(backend("update package does not contain Apus.app"));
    }
    let plist = app.join("Contents/Info.plist");
    let id = Command::new("/usr/libexec/PlistBuddy")
        .args(["-c", "Print :CFBundleIdentifier"])
        .arg(&plist)
        .output()
        .map_err(|e| backend(format!("cannot read bundle identifier: {e}")))?;
    if String::from_utf8_lossy(&id.stdout).trim() != BUNDLE_ID {
        return Err(backend("update bundle identifier mismatch"));
    }

    let ver_out = Command::new("/usr/libexec/PlistBuddy")
        .args(["-c", "Print :CFBundleShortVersionString"])
        .arg(&plist)
        .output()
        .map_err(|e| backend(format!("cannot read bundle version: {e}")))?;
    let bundle_ver = String::from_utf8_lossy(&ver_out.stdout).trim().to_string();
    let expected_semver =
        SemVer::parse(expected_tag).ok_or_else(|| backend("invalid expected update tag"))?;
    let bundle_semver = SemVer::parse(&bundle_ver)
        .ok_or_else(|| backend("update bundle has invalid CFBundleShortVersionString"))?;
    if bundle_semver != expected_semver {
        return Err(backend(format!(
            "update bundle version mismatch (expected {expected_tag}, found {bundle_ver})"
        )));
    }
    if !is_newer_version(current_version, &bundle_ver) {
        return Err(backend(format!(
            "update bundle version {bundle_ver} is not newer than current {current_version}"
        )));
    }

    let verify = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(app)
        .output()
        .map_err(|e| backend(format!("cannot run codesign: {e}")))?;
    if !verify.status.success() {
        return Err(backend(format!(
            "update bundle failed code signature verification: {}",
            String::from_utf8_lossy(&verify.stderr).trim()
        )));
    }
    Ok(())
}

fn ensure_writable(dir: &Path) -> Result<(), PlatformError> {
    let probe = dir.join(format!(".apus-update-probe-{}", std::process::id()));
    std::fs::write(&probe, b"")
        .and_then(|()| std::fs::remove_file(&probe))
        .map_err(|_| backend("the application folder is not writable; install the update manually"))
}

fn spawn_detached(script: &str, args: &[&Path]) -> Result<(), PlatformError> {
    Command::new("/bin/sh")
        .arg("-c")
        .arg(script)
        .arg("apus-helper")
        .arg(std::process::id().to_string())
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map(|_| ())
        .map_err(|e| backend(format!("cannot start update helper: {e}")))
}

/// Hands the staged bundle to a detached helper that replaces the running app
/// after this process exits and relaunches it. The caller must quit promptly.
///
/// Cleans up the staging directory automatically if pre-flight checks fail.
///
/// # Errors
/// Fails when the app is not in a bundle or its folder is not writable.
pub fn install_update(staged: &StagedUpdate) -> Result<(), PlatformError> {
    let result = (|| {
        let target = current_app_bundle()?;
        let parent = target
            .parent()
            .ok_or_else(|| backend("application bundle has no parent folder"))?;
        ensure_writable(parent)?;
        verify_bundle(&staged.app_path, &staged.tag, env!("CARGO_PKG_VERSION"))?;
        let work_dir = staging_root(&staged.app_path)
            .ok_or_else(|| backend("staged update is outside the Apus staging directory"))?;
        spawn_detached(INSTALL_SCRIPT, &[&staged.app_path, &target, work_dir])
    })();
    if result.is_err() {
        cleanup_staging_dir(&staged.app_path);
    }
    result
}

/// Relaunches the running app bundle once this process exits.
///
/// # Errors
/// Fails when the app is not running from a bundle.
pub fn relaunch_app() -> Result<(), PlatformError> {
    let target = current_app_bundle()?;
    spawn_detached(RELAUNCH_SCRIPT, &[&target])
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::{Signer, SigningKey};

    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Builds an ad-hoc signed `Apus.app`, zips it and writes a detached signature.
    fn make_package(
        dir: &Path,
        bundle_id: &str,
        version: &str,
        key: &SigningKey,
    ) -> (String, String) {
        let app = dir.join("src/Apus.app/Contents");
        std::fs::create_dir_all(app.join("MacOS")).unwrap();
        std::fs::write(
            app.join("Info.plist"),
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict>\
                 <key>CFBundleIdentifier</key><string>{bundle_id}</string>\
                 <key>CFBundleShortVersionString</key><string>{version}</string>\
                 <key>CFBundleExecutable</key><string>Apus</string>\
                 <key>CFBundlePackageType</key><string>APPL</string></dict></plist>"
            ),
        )
        .unwrap();
        std::fs::copy("/usr/bin/true", app.join("MacOS/Apus")).unwrap();
        let bundle = dir.join("src/Apus.app");
        assert!(
            Command::new("/usr/bin/codesign")
                .args(["--force", "--sign", "-"])
                .arg(&bundle)
                .status()
                .unwrap()
                .success()
        );
        let zip = dir.join("pkg.zip");
        assert!(
            Command::new("/usr/bin/ditto")
                .args(["-c", "-k", "--keepParent"])
                .arg(&bundle)
                .arg(&zip)
                .status()
                .unwrap()
                .success()
        );
        let sig = dir.join("pkg.zip.sig");
        std::fs::write(
            &sig,
            hex(&key.sign(&std::fs::read(&zip).unwrap()).to_bytes()),
        )
        .unwrap();
        (
            format!("file://{}", zip.display()),
            format!("file://{}", sig.display()),
        )
    }

    fn run_stage_for_tag(
        dir: &Path,
        tag: &str,
        public_key: &str,
        zip: &str,
        sig: &str,
    ) -> Result<StagedUpdate, PlatformError> {
        let work = dir.join("work");
        let _ = std::fs::remove_dir_all(&work);
        std::fs::create_dir_all(&work).unwrap();
        stage_update(
            &work,
            public_key,
            tag,
            zip,
            sig,
            None,
            false,
            &mut |_| {},
            &AtomicBool::new(false),
        )
    }

    #[test]
    fn stages_authentic_package_and_rejects_forgeries() {
        let dir = std::env::temp_dir().join(format!("apus-updater-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let key = SigningKey::from_bytes(&[3_u8; 32]);
        let pk = hex(key.verifying_key().as_bytes());
        let (zip, sig) = make_package(&dir, BUNDLE_ID, "9.9.9", &key);

        let staged =
            run_stage_for_tag(&dir, "v9.9.9", &pk, &zip, &sig).expect("authentic package stages");
        assert!(staged.app_path.join("Contents/Info.plist").is_file());

        // Wrong key: signature must be rejected before extraction.
        let other = hex(SigningKey::from_bytes(&[4_u8; 32])
            .verifying_key()
            .as_bytes());
        assert!(run_stage_for_tag(&dir, "v9.9.9", &other, &zip, &sig).is_err());

        // Mismatched tag vs Info.plist version is rejected even with a valid signature.
        assert!(run_stage_for_tag(&dir, "v9.9.8", &pk, &zip, &sig).is_err());

        // Downgrade/replay to an older signed version is rejected.
        let dir_old = dir.join("downgrade");
        std::fs::create_dir_all(&dir_old).unwrap();
        let (zip_old, sig_old) = make_package(&dir_old, BUNDLE_ID, "0.0.1", &key);
        assert!(run_stage_for_tag(&dir_old, "v0.0.1", &pk, &zip_old, &sig_old).is_err());

        // Foreign bundle identifier is rejected even with a valid signature.
        let dir2 = dir.join("foreign");
        std::fs::create_dir_all(&dir2).unwrap();
        let (zip2, sig2) = make_package(&dir2, "com.evil.app", "9.9.9", &key);
        assert!(run_stage_for_tag(&dir2, "v9.9.9", &pk, &zip2, &sig2).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancelled_download_is_reported() {
        let dir = std::env::temp_dir().join(format!("apus-updater-cancel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let err = stage_update(
            &dir,
            "00",
            "v9.9.9",
            "file:///dev/null",
            "file:///dev/null",
            None,
            true,
            &mut |_| {},
            &AtomicBool::new(true),
        );
        assert!(err.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn https_policy_rejects_file_urls_and_staging_root_refuses_arbitrary_paths() {
        let dir = std::env::temp_dir().join(format!("apus-updater-proto-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let err = stage_update(
            &dir,
            "00",
            "v9.9.9",
            "file:///etc/hosts",
            "file:///etc/hosts",
            None,
            true,
            &mut |_| {},
            &AtomicBool::new(false),
        );
        assert!(err.is_err());
        assert!(staging_root(Path::new("/Applications/Apus.app")).is_none());
        let valid_root = std::env::temp_dir().join(format!("{STAGING_DIR_PREFIX}test-1"));
        assert_eq!(
            staging_root(&valid_root.join("extracted/Apus.app")),
            Some(valid_root.as_path())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn streaming_download_cap_aborts_oversized_payload_without_content_length() {
        let dir = std::env::temp_dir().join(format!("apus-updater-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("big.bin");
        let dst = dir.join("out.bin");
        std::fs::write(&src, vec![0xAB_u8; 4096]).unwrap();

        let mut cmd = Command::new("/bin/cat");
        cmd.arg(&src);
        let res = download_curl_to_file_bounded(
            &mut cmd,
            &dst,
            1024,
            None,
            &mut |_| {},
            &AtomicBool::new(false),
        );
        assert!(res.is_err(), "oversized stream must be rejected");
        assert!(!dst.exists(), "partial oversized file must be cleaned up");

        let mut cmd_ok = Command::new("/bin/cat");
        cmd_ok.arg(&src);
        let written = download_curl_to_file_bounded(
            &mut cmd_ok,
            &dst,
            4096,
            None,
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .expect("stream within cap must succeed");
        assert_eq!(written, 4096);
        assert_eq!(std::fs::metadata(&dst).unwrap().len(), 4096);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
