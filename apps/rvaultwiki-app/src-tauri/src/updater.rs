//! Auto-update commands (desktop only).
//!
//! Updates are published as GitHub Release assets plus a signed `latest.json`
//! (see `.github/workflows/release.yml`). iOS builds are distributed through
//! TestFlight / the App Store, so on mobile these commands are harmless no-ops.

use serde::Serialize;
use tauri::AppHandle;
#[cfg(desktop)]
use tauri::Emitter;

/// Result of [`check_for_update`]. Serialised with camelCase-free, snake_case
/// keys to match the rest of the UI types.
#[derive(Debug, Default, Serialize, PartialEq, Eq)]
pub struct UpdateStatus {
    /// An update newer than the running version exists and can be installed.
    pub available: bool,
    /// Updater signing key is set up in this build (`plugins.updater.pubkey`).
    pub configured: bool,
    pub version: Option<String>,
    pub notes: Option<String>,
    /// Version of the running app.
    pub current_version: String,
    /// Friendly text for the UI when there is nothing to install.
    pub message: Option<String>,
}

/// A usable minisign public key is non-empty and not an obvious placeholder.
#[cfg(desktop)]
pub fn pubkey_configured(pubkey: &str) -> bool {
    let k = pubkey.trim();
    !k.is_empty() && !k.to_ascii_uppercase().starts_with("REPLACE") && !k.starts_with('<')
}

#[cfg(desktop)]
const NOT_CONFIGURED: &str = "Auto-updates aren't configured in this dev build.";

#[cfg(desktop)]
fn configured_pubkey(app: &AppHandle) -> bool {
    app.config()
        .plugins
        .0
        .get("updater")
        .and_then(|v| v.get("pubkey"))
        .and_then(|v| v.as_str())
        .is_some_and(pubkey_configured)
}

/// Version of the running app (from `tauri.conf.json` / `Cargo.toml`).
#[tauri::command]
pub fn app_version(app: AppHandle) -> String {
    app.package_info().version.to_string()
}

/// Event name for install progress (payload: [`UpdateProgress`]).
#[cfg(desktop)]
pub const PROGRESS_EVENT: &str = "update-progress";

/// Progress of [`install_update`], sent to the UI while it downloads.
#[cfg(desktop)]
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct UpdateProgress {
    /// `"downloading"` or `"installing"`.
    pub phase: &'static str,
    /// Bytes downloaded so far.
    pub downloaded: u64,
    /// Total download size when the server reports it.
    pub total: Option<u64>,
}

/// Percentage downloaded (0-100), or `None` when the total size is unknown.
#[cfg(desktop)]
pub fn percent(downloaded: u64, total: Option<u64>) -> Option<u8> {
    match total {
        Some(t) if t > 0 => Some(((downloaded.min(t) * 100) / t) as u8),
        _ => None,
    }
}

/// Ask the update server whether a newer version exists. Never installs anything.
#[tauri::command]
pub async fn check_for_update(app: AppHandle) -> Result<UpdateStatus, String> {
    let current_version = app.package_info().version.to_string();
    #[cfg(desktop)]
    {
        use tauri_plugin_updater::UpdaterExt;
        if !configured_pubkey(&app) {
            return Ok(UpdateStatus {
                current_version,
                message: Some(NOT_CONFIGURED.into()),
                ..Default::default()
            });
        }
        let updater = app
            .updater()
            .map_err(|e| format!("Could not start the update check: {e}"))?;
        return match updater.check().await {
            Ok(Some(u)) => Ok(UpdateStatus {
                available: true,
                configured: true,
                version: Some(u.version.clone()),
                notes: u.body.clone(),
                current_version,
                message: None,
            }),
            Ok(None) => Ok(UpdateStatus {
                configured: true,
                current_version,
                message: Some("You're on the latest version.".into()),
                ..Default::default()
            }),
            Err(e) => Err(format!("Couldn't check for updates: {e}")),
        };
    }
    #[cfg(not(desktop))]
    {
        let _ = &app;
        Ok(UpdateStatus {
            current_version,
            message: Some(
                "Updates for the iPhone app come through TestFlight / the App Store.".into(),
            ),
            ..Default::default()
        })
    }
}

/// Download, verify (minisign signature) and install the update, then relaunch.
#[tauri::command]
pub async fn install_update(app: AppHandle) -> Result<(), String> {
    #[cfg(desktop)]
    {
        use tauri_plugin_updater::UpdaterExt;
        if !configured_pubkey(&app) {
            return Err(NOT_CONFIGURED.into());
        }
        let updater = app
            .updater()
            .map_err(|e| format!("Could not start the update: {e}"))?;
        let Some(update) = updater
            .check()
            .await
            .map_err(|e| format!("Couldn't check for updates: {e}"))?
        else {
            return Err("You're already on the latest version.".into());
        };
        let progress_app = app.clone();
        let done_app = app.clone();
        let mut downloaded: u64 = 0;
        let mut last_percent: Option<u8> = None;
        let mut started = false;
        update
            .download_and_install(
                move |chunk, total| {
                    downloaded += chunk as u64;
                    let pct = percent(downloaded, total);
                    // Only tell the UI when the percentage moves (or once when unknown).
                    if started && pct.is_some() && pct == last_percent {
                        return;
                    }
                    started = true;
                    last_percent = pct;
                    let _ = progress_app.emit(
                        PROGRESS_EVENT,
                        UpdateProgress {
                            phase: "downloading",
                            downloaded,
                            total,
                        },
                    );
                },
                move || {
                    let _ = done_app.emit(
                        PROGRESS_EVENT,
                        UpdateProgress {
                            phase: "installing",
                            downloaded: 0,
                            total: None,
                        },
                    );
                },
            )
            .await
            .map_err(|e| format!("The update failed: {e}"))?;
        relaunch(&app);
    }
    #[cfg(not(desktop))]
    {
        let _ = &app;
        Err("Updates for the iPhone app come through TestFlight / the App Store.".into())
    }
}

/// Restart into the freshly installed version.
///
/// On macOS, Tauri's own restart() runs "open -n" from the *old* process while
/// it is still alive. LaunchServices then has two instances at once (the old one
/// now lives in a swapped-out temp bundle), and the Dock ends up with the pinned
/// icon stripped of its running dot plus a second, unpinned icon. Instead, hand
/// the relaunch to a detached helper that waits until this process has exited
/// completely and only then opens the bundle (without -n), so the Dock sees one
/// instance quit and the same app start again.
#[cfg(desktop)]
fn relaunch(app: &AppHandle) -> ! {
    #[cfg(target_os = "macos")]
    if let Some(bundle) = macos_bundle_path() {
        if spawn_macos_relauncher(std::process::id(), &bundle) {
            app.exit(0);
            // exit() ends the process; never fall through to a second launch.
            std::process::exit(0);
        }
    }
    app.restart()
}

/// The .app bundle of the running executable, or None when not run from inside
/// one (for example cargo run).
#[cfg(target_os = "macos")]
fn macos_bundle_path() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    bundle_from_exe(&exe)
}

#[cfg(any(target_os = "macos", test))]
fn bundle_from_exe(exe: &std::path::Path) -> Option<std::path::PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    let named = |p: &std::path::Path, n: &str| p.file_name().is_some_and(|f| f == n);
    (named(macos, "MacOS")
        && named(contents, "Contents")
        && bundle.extension().is_some_and(|e| e == "app"))
    .then(|| bundle.to_path_buf())
}

/// Start a detached sh that waits for pid to exit, then opens the bundle.
#[cfg(target_os = "macos")]
fn spawn_macos_relauncher(pid: u32, bundle: &std::path::Path) -> bool {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    // Wait up to ~30 s for the old process to be gone, then a short grace period
    // for LaunchServices/Dock to notice, then launch the (updated) bundle.
    const SCRIPT: &str = r#"n=0
while kill -0 "$1" 2>/dev/null && [ "$n" -lt 300 ]; do sleep 0.1; n=$((n+1)); done
sleep 0.5
exec /usr/bin/open "$2""#;
    match Command::new("/bin/sh")
        .arg("-c")
        .arg(SCRIPT)
        .arg("rvaultwiki-relaunch")
        .arg(pid.to_string())
        .arg(bundle)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
    {
        Ok(_) => true,
        Err(e) => {
            eprintln!("could not start the relaunch helper: {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(desktop)]
    #[test]
    fn pubkey_detection() {
        assert!(!pubkey_configured(""));
        assert!(!pubkey_configured("   "));
        assert!(!pubkey_configured("REPLACE_WITH_PUBLIC_KEY"));
        assert!(!pubkey_configured("<paste key>"));
        assert!(pubkey_configured(
            "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDEyMzQ="
        ));
    }

    #[test]
    fn bundle_path_from_executable() {
        use std::path::{Path, PathBuf};
        assert_eq!(
            bundle_from_exe(Path::new(
                "/Applications/rVaultWiki.app/Contents/MacOS/rvaultwiki-app"
            )),
            Some(PathBuf::from("/Applications/rVaultWiki.app"))
        );
        assert_eq!(
            bundle_from_exe(Path::new("/repo/target/debug/rvaultwiki-app")),
            None
        );
    }

    #[cfg(desktop)]
    #[test]
    fn download_percent() {
        assert_eq!(percent(0, Some(200)), Some(0));
        assert_eq!(percent(50, Some(200)), Some(25));
        assert_eq!(percent(250, Some(200)), Some(100));
        assert_eq!(percent(10, Some(0)), None);
        assert_eq!(percent(10, None), None);
    }

    #[cfg(desktop)]
    #[test]
    fn progress_serialises_for_the_ui() {
        let p = UpdateProgress {
            phase: "downloading",
            downloaded: 5,
            total: Some(10),
        };
        let j = serde_json::to_value(&p).unwrap();
        assert_eq!(j["phase"], "downloading");
        assert_eq!(j["total"], 10);
    }

    #[test]
    fn status_serialises_for_the_ui() {
        let s = UpdateStatus {
            available: true,
            configured: true,
            version: Some("1.2.3".into()),
            ..Default::default()
        };
        let j = serde_json::to_value(&s).unwrap();
        assert_eq!(j["available"], true);
        assert_eq!(j["version"], "1.2.3");
        assert!(j["notes"].is_null());
    }
}
