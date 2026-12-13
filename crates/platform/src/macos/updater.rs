//! Signed in-app updater for macOS: download, authenticate, extract, verify
//! the bundle, then swap it into place with a detached helper and relaunch.

use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use captr_core::update::{UpdateArch, update_package_urls};

use crate::error::PlatformError;
use crate::update::{StagedUpdate, UPDATE_PUBLIC_KEY_HEX, UpdateProgress, verify_update_signature};

/// Bundle identifier every published update must carry.
pub const BUNDLE_ID: &str = "com.captr.app";

/// Upper bound for a single package download.
const DOWNLOAD_TIMEOUT_SECS: &str = "900";

/// Swaps the app bundle once the running process has exited, restoring the
/// previous bundle if the move fails, then relaunches. Arguments are passed
/// positionally so paths are never interpolated into the script.
const INSTALL_SCRIPT: &str = r#"
pid="$1"; new="$2"; target="$3"
i=0
while kill -0 "$pid" 2>/dev/null && [ "$i" -lt 150 ]; do sleep 0.1; i=$((i+1)); done
bak="$target.captr-old"
rm -rf "$bak"
if mv "$target" "$bak"; then
  if mv "$new" "$target"; then
    rm -rf "$bak"
  else
    mv "$bak" "$target"
  fi
fi
/usr/bin/open "$target"
rm -rf "$(dirname "$new")"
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

fn curl_command(proxy: Option<&str>) -> Command {
    let mut cmd = Command::new("/usr/bin/curl");
    cmd.args(["-fsSL", "-A", "Captr"]);
    if let Some(p) = proxy {
        cmd.args(["--proxy", p]);
    }
    cmd
}

fn remote_content_length(url: &str, proxy: Option<&str>) -> Option<u64> {
    let out = curl_command(proxy)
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
/// bundle that does not pass `codesign --verify` and the identifier check.
pub fn download_update(
    repo: &str,
    tag: &str,
    proxy: Option<&str>,
    on_progress: &mut dyn FnMut(UpdateProgress),
    cancel: &AtomicBool,
) -> Result<StagedUpdate, PlatformError> {
    let (zip_url, sig_url) = update_package_urls(repo, tag, UpdateArch::current())
        .ok_or_else(|| backend("invalid release repository or tag"))?;

    let work_dir = std::env::temp_dir().join(format!("captr-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work_dir);
    std::fs::create_dir_all(&work_dir)
        .map_err(|e| backend(format!("cannot create staging dir: {e}")))?;
    let result = stage_update(
        &work_dir,
        UPDATE_PUBLIC_KEY_HEX,
        tag,
        &zip_url,
        &sig_url,
        proxy,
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
    on_progress: &mut dyn FnMut(UpdateProgress),
    cancel: &AtomicBool,
) -> Result<StagedUpdate, PlatformError> {
    let zip_path = work_dir.join("update.zip");
    let total = remote_content_length(zip_url, proxy);

    let mut child = curl_command(proxy)
        .args(["--max-time", DOWNLOAD_TIMEOUT_SECS, "-o"])
        .arg(&zip_path)
        .arg(zip_url)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| backend(format!("cannot start download: {e}")))?;

    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(backend("update download cancelled"));
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                let downloaded = std::fs::metadata(&zip_path).map_or(0, |m| m.len());
                on_progress(UpdateProgress { downloaded, total });
                std::thread::sleep(Duration::from_millis(150));
            }
            Err(e) => return Err(backend(format!("download failed: {e}"))),
        }
    };
    if !status.success() {
        let stderr = child
            .stderr
            .take()
            .map(|mut s| {
                let mut buf = String::new();
                let _ = std::io::Read::read_to_string(&mut s, &mut buf);
                buf
            })
            .unwrap_or_default();
        return Err(backend(format!("download failed: {}", stderr.trim())));
    }

    let size = std::fs::metadata(&zip_path).map_or(0, |m| m.len());
    on_progress(UpdateProgress {
        downloaded: size,
        total: total.or(Some(size)),
    });

    // Authenticate before touching the archive contents.
    let signature = curl_command(proxy)
        .args(["--max-time", "30", sig_url])
        .output()
        .map_err(|e| backend(format!("cannot fetch signature: {e}")))?;
    if !signature.status.success() {
        return Err(backend("update signature is not published"));
    }
    let zip_bytes =
        std::fs::read(&zip_path).map_err(|e| backend(format!("cannot read package: {e}")))?;
    verify_update_signature(
        public_key_hex,
        &zip_bytes,
        &String::from_utf8_lossy(&signature.stdout),
    )?;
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
    let app_path = extract_dir.join("Captr.app");
    verify_bundle(&app_path)?;
    let _ = std::fs::remove_file(&zip_path);

    Ok(StagedUpdate {
        tag: tag.to_string(),
        app_path,
    })
}

fn verify_bundle(app: &Path) -> Result<(), PlatformError> {
    if !app.is_dir() {
        return Err(backend("update package does not contain Captr.app"));
    }
    let id = Command::new("/usr/libexec/PlistBuddy")
        .args(["-c", "Print :CFBundleIdentifier"])
        .arg(app.join("Contents/Info.plist"))
        .output()
        .map_err(|e| backend(format!("cannot read bundle identifier: {e}")))?;
    if String::from_utf8_lossy(&id.stdout).trim() != BUNDLE_ID {
        return Err(backend("update bundle identifier mismatch"));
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
    let probe = dir.join(format!(".captr-update-probe-{}", std::process::id()));
    std::fs::write(&probe, b"")
        .and_then(|()| std::fs::remove_file(&probe))
        .map_err(|_| backend("the application folder is not writable; install the update manually"))
}

fn spawn_detached(script: &str, args: &[&Path]) -> Result<(), PlatformError> {
    Command::new("/bin/sh")
        .arg("-c")
        .arg(script)
        .arg("captr-helper")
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
/// # Errors
/// Fails when the app is not in a bundle or its folder is not writable.
pub fn install_update(staged: &StagedUpdate) -> Result<(), PlatformError> {
    let target = current_app_bundle()?;
    let parent = target
        .parent()
        .ok_or_else(|| backend("application bundle has no parent folder"))?;
    ensure_writable(parent)?;
    verify_bundle(&staged.app_path)?;
    spawn_detached(INSTALL_SCRIPT, &[&staged.app_path, &target])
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

    /// Builds an ad-hoc signed `Captr.app`, zips it and writes a detached signature.
    fn make_package(dir: &Path, bundle_id: &str, key: &SigningKey) -> (String, String) {
        let app = dir.join("src/Captr.app/Contents");
        std::fs::create_dir_all(app.join("MacOS")).unwrap();
        std::fs::write(
            app.join("Info.plist"),
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict>\
                 <key>CFBundleIdentifier</key><string>{bundle_id}</string>\
                 <key>CFBundleExecutable</key><string>Captr</string>\
                 <key>CFBundlePackageType</key><string>APPL</string></dict></plist>"
            ),
        )
        .unwrap();
        std::fs::copy("/usr/bin/true", app.join("MacOS/Captr")).unwrap();
        let bundle = dir.join("src/Captr.app");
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

    fn run_stage(
        dir: &Path,
        public_key: &str,
        zip: &str,
        sig: &str,
    ) -> Result<StagedUpdate, PlatformError> {
        let work = dir.join("work");
        std::fs::create_dir_all(&work).unwrap();
        stage_update(
            &work,
            public_key,
            "v9.9.9",
            zip,
            sig,
            None,
            &mut |_| {},
            &AtomicBool::new(false),
        )
    }

    #[test]
    fn stages_authentic_package_and_rejects_forgeries() {
        let dir = std::env::temp_dir().join(format!("captr-updater-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let key = SigningKey::from_bytes(&[3_u8; 32]);
        let pk = hex(key.verifying_key().as_bytes());
        let (zip, sig) = make_package(&dir, BUNDLE_ID, &key);

        let staged = run_stage(&dir, &pk, &zip, &sig).expect("authentic package stages");
        assert!(staged.app_path.join("Contents/Info.plist").is_file());

        // Wrong key: signature must be rejected before extraction.
        let other = hex(SigningKey::from_bytes(&[4_u8; 32])
            .verifying_key()
            .as_bytes());
        assert!(run_stage(&dir, &other, &zip, &sig).is_err());

        // Foreign bundle identifier is rejected even with a valid signature.
        let dir2 = dir.join("foreign");
        std::fs::create_dir_all(&dir2).unwrap();
        let (zip2, sig2) = make_package(&dir2, "com.evil.app", &key);
        assert!(run_stage(&dir2, &pk, &zip2, &sig2).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancelled_download_is_reported() {
        let dir = std::env::temp_dir().join(format!("captr-updater-cancel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let err = stage_update(
            &dir,
            "00",
            "v9.9.9",
            "file:///dev/null",
            "file:///dev/null",
            None,
            &mut |_| {},
            &AtomicBool::new(true),
        );
        assert!(err.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
