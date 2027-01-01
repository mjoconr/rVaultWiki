//! Local vault access: key file, exclusive OS lock, and rVaultSync coordination.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::Engine;
use rvaultwiki_core::membership::{self, StatusCheck};
use rvaultwiki_core::sync::{self, SyncClient, SyncReport};
use rvaultwiki_core::Vault;
use zeroize::Zeroizing;

use crate::config::Config;

static LAST_SYNC: Mutex<Option<Instant>> = Mutex::new(None);

pub struct VaultLock {
    _file: File,
}

impl VaultLock {
    pub fn acquire(vault_path: &Path) -> Result<Self, String> {
        let lock_path = lock_path_for(vault_path);
        let file = open_lock_file(&lock_path)?;
        file.lock()
            .map_err(|e| format!("failed to lock {}: {e}", lock_path.display()))?;
        Ok(Self { _file: file })
    }

    /// Acquire the OS vault lock without blocking a Tokio worker thread.
    ///
    /// The lock is held across the async sync call after a write, so a
    /// synchronous `flock` here would let a couple of concurrent requests
    /// occupy every runtime worker while the current lock holder is waiting
    /// to be polled, stalling the whole server.
    pub async fn acquire_async(vault_path: &Path) -> Result<Self, String> {
        let lock_path = lock_path_for(vault_path);
        let file = open_lock_file(&lock_path)?;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Self { _file: file }),
                Err(TryLockError::WouldBlock) => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(TryLockError::Error(error)) => {
                    return Err(format!("failed to lock {}: {error}", lock_path.display()));
                }
            }
        }
    }
}

fn open_lock_file(lock_path: &Path) -> Result<File, String> {
    if let Some(parent) = lock_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create directory {}: {e}", parent.display()))?;
        }
    }
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(lock_path)
        .map_err(|e| format!("failed to open lockfile {}: {e}", lock_path.display()))
}

fn lock_path_for(vault_path: &Path) -> PathBuf {
    let mut os = vault_path.as_os_str().to_os_string();
    os.push(".lock");
    PathBuf::from(os)
}

/// Read a 32-byte data key from a file (raw 32 bytes, 64-char hex, or base64).
pub fn read_key_file(path: &Path) -> Result<Zeroizing<Vec<u8>>, String> {
    let raw = Zeroizing::new(
        std::fs::read(path)
            .map_err(|e| format!("failed to read key file {}: {e}", path.display()))?,
    );
    if raw.len() == 32 {
        return Ok(raw);
    }
    let text = std::str::from_utf8(&raw)
        .map_err(|_| {
            format!(
                "key file {} must be 32 raw bytes, 64-char hex, or base64",
                path.display()
            )
        })?
        .trim();
    if text.len() == 64 && text.chars().all(|c| c.is_ascii_hexdigit()) {
        let mut out = Zeroizing::new(Vec::with_capacity(32));
        for i in (0..64).step_by(2) {
            let b = u8::from_str_radix(&text[i..i + 2], 16)
                .map_err(|_| "invalid hex in key file".to_string())?;
            out.push(b);
        }
        return Ok(out);
    }
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(text)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(text))
        .map_err(|_| {
            format!(
                "key file {} must be 32 raw bytes, 64-char hex, or base64",
                path.display()
            )
        })?;
    if decoded.len() != 32 {
        return Err(format!(
            "key file {} decoded to {} bytes (expected 32)",
            path.display(),
            decoded.len()
        ));
    }
    Ok(Zeroizing::new(decoded))
}

pub struct VaultSession {
    pub vault: Vault,
    _lock: VaultLock,
}

/// Read a wiki page body from the local vault copy without syncing (used for
/// MCP server instructions). Returns `Ok(None)` when the page does not exist.
pub fn read_page_body(
    vault_path: &Path,
    key_file: &Path,
    title: &str,
) -> Result<Option<String>, String> {
    let lock = VaultLock::acquire(vault_path)?;
    let key = read_key_file(key_file)?;
    let vault = Vault::open_with_key(vault_path, &key).map_err(|e| e.to_string())?;
    let body = vault.page_by_name(title).map(|p| p.body_md.clone());
    drop(vault);
    drop(lock);
    Ok(body)
}

#[derive(Clone, Copy)]
enum Mode {
    Read,
    Write,
    None,
}

impl VaultSession {
    pub async fn open_for_read(cfg: &Config) -> Result<Self, String> {
        Self::open(cfg, Mode::Read).await
    }

    pub async fn open_for_write(cfg: &Config) -> Result<Self, String> {
        Self::open(cfg, Mode::Write).await
    }

    async fn open(cfg: &Config, mode: Mode) -> Result<Self, String> {
        let lock = VaultLock::acquire_async(&cfg.vault_path).await?;
        let key = read_key_file(&cfg.key_file)?;
        let mut vault = Vault::open_with_key(&cfg.vault_path, &key).map_err(|e| e.to_string())?;

        let has_sync = vault.sync_config().map_err(|e| e.to_string())?.is_some();
        if !has_sync || matches!(mode, Mode::None) {
            return Ok(Self { vault, _lock: lock });
        }

        if matches!(mode, Mode::Read) && !sync_is_stale(cfg.sync_read_max_age) {
            return Ok(Self { vault, _lock: lock });
        }

        match sync_once(&mut vault).await {
            Ok(_report) => {
                mark_synced();
                Ok(Self { vault, _lock: lock })
            }
            Err(error) => {
                if let Some(end) = membership::access_end_of(&error) {
                    let _ = membership::wipe_vault_if_member(vault, end);
                    return Err("shared vault access ended; local copy deleted".into());
                }
                match mode {
                    Mode::Write => Err(format!("sync before write failed: {error}")),
                    // Reads tolerate a temporarily unreachable sync server; access
                    // revocation was handled above.
                    Mode::Read | Mode::None => Ok(Self { vault, _lock: lock }),
                }
            }
        }
    }

    /// Sync after a successful local write. Consumes the session; a sync
    /// failure never undoes the saved local change, but callers should skip the
    /// update notification when a warning is returned.
    pub async fn sync_after_write(mut self) -> (Option<SyncReport>, Option<String>) {
        let has_sync = self
            .vault
            .sync_config()
            .map_err(|e| e.to_string())
            .ok()
            .flatten()
            .is_some();
        if !has_sync {
            return (None, None);
        }
        match sync_once(&mut self.vault).await {
            Ok(report) => {
                mark_synced();
                (Some(report), None)
            }
            Err(error) => {
                if let Some(end) = membership::access_end_of(&error) {
                    let Self { vault, _lock } = self;
                    let _ = membership::wipe_vault_if_member(vault, end);
                    return (
                        None,
                        Some("shared vault access ended; local copy deleted".into()),
                    );
                }
                (None, Some(format!("sync after write failed: {error}")))
            }
        }
    }

    /// Explicit sync request: never pulls before the caller asked.
    pub async fn open_for_manual_sync(cfg: &Config) -> Result<Self, String> {
        Self::open(cfg, Mode::None).await
    }

    pub async fn sync_explicit(self) -> (Option<SyncReport>, Option<String>) {
        self.sync_after_write().await
    }
}

async fn sync_once(vault: &mut Vault) -> Result<SyncReport, rvaultwiki_core::Error> {
    let sync_cfg = vault
        .sync_config()?
        .ok_or(rvaultwiki_core::Error::SyncNotConfigured)?;
    let client = SyncClient::from_config(&sync_cfg)?;

    if vault.membership().ok().and_then(|m| m.role).is_none() {
        let vid = vault.vault_id().to_string();
        match client.vault_status(&vid).await {
            Ok(StatusCheck::Active(status)) => {
                let _ = membership::apply_vault_status(vault, &status);
            }
            Ok(StatusCheck::Ended(end)) => {
                return Err(rvaultwiki_core::Error::SyncAccessEnded(end));
            }
            Ok(StatusCheck::Unsupported) | Err(_) => {}
        }
    }
    sync::sync_vault(vault, &client).await
}

fn mark_synced() {
    if let Ok(mut guard) = LAST_SYNC.lock() {
        *guard = Some(Instant::now());
    }
}

fn sync_is_stale(max_age: Duration) -> bool {
    if max_age.is_zero() {
        return true;
    }
    match LAST_SYNC.lock().ok().and_then(|g| *g) {
        Some(at) => at.elapsed() >= max_age,
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn async_lock_waiters_do_not_starve_the_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let vault_path = dir.path().join("lock-test.vault");
        let guard = VaultLock::acquire_async(&vault_path).await.unwrap();
        let holder = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            drop(guard);
        });
        let p1 = vault_path.clone();
        let p2 = vault_path.clone();
        let w1 = tokio::spawn(async move { VaultLock::acquire_async(&p1).await.map(|_| ()) });
        let w2 = tokio::spawn(async move { VaultLock::acquire_async(&p2).await.map(|_| ()) });
        let result = tokio::time::timeout(Duration::from_secs(2), async {
            holder.await.unwrap();
            w1.await.unwrap().unwrap();
            w2.await.unwrap().unwrap();
        })
        .await;
        assert!(result.is_ok(), "waiter tasks stalled the runtime");
    }
}
