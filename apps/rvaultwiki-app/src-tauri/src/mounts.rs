//! Mounted shared vaults managed inside an unlocked primary vault.
//!
//! Each mounted shared vault stays its own separate `.vault` file with its own
//! encryption key and sync stream. The primary vault only stores encrypted
//! `VaultMount` records (`mount_<uuid>`) containing the shared vault's key and
//! sync settings so unlocking the primary vault automatically opens all mounted
//! shared vaults across all owner devices without switching vaults.
//!
//! **Lock ordering rule:** whenever a function needs both `state.vault` (primary)
//! and `state.mounted_vaults`, always lock `state.vault` FIRST and
//! `state.mounted_vaults` SECOND.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rvaultwiki_core::crypto;
use rvaultwiki_core::invite::parse_sync_invite;
use rvaultwiki_core::model::{normalize_link_prefix, VaultMount};
use rvaultwiki_core::sse::SyncEvent;
use rvaultwiki_core::sync::{self, EventsError, SyncClient, SyncReport};
use rvaultwiki_core::vault::SyncConfig;
use rvaultwiki_core::wiki::PageRef;
use rvaultwiki_core::Vault;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::Notify;
use zeroize::Zeroizing;

use crate::live_sync::{self, LiveSync};
use crate::outliner::OutlineSummary;
use crate::{app_data, blocking, checked_vault_path, friendly, AppState, CmdResult};

pub const MOUNTED_VAULT_UPDATED_EVENT: &str = "mounted-vault-updated";

const MOUNT_IDLE_TIMEOUT: Duration = Duration::from_secs(75);
const MOUNT_BACKOFF: &[u64] = &[2, 5, 10, 30, 60];

pub struct MountedVaultState {
    pub mount: VaultMount,
    pub vault: Option<Vault>,
    pub error: Option<String>,
    pub live: Arc<LiveSync>,
}

impl MountedVaultState {
    pub fn stop_watcher(&self) {
        self.live.stop();
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct MountedVaultUpdateEvent {
    pub vault_id: String,
    pub applied: usize,
    pub conflicts: usize,
}

/// Frontend-safe summary of one mounted shared vault (never exposes data key or sync token).
#[derive(Debug, Clone, Serialize)]
pub struct MountedVaultView {
    pub id: String,
    pub shared_vault_id: String,
    pub display_name: String,
    pub link_prefix: String,
    pub open: bool,
    pub has_sync: bool,
    pub error: Option<String>,
    pub sync_role: Option<String>,
    pub sealed_key_id: Option<String>,
    pub pending_sealed_secrets: usize,
    pub pages: Vec<PageRef>,
    pub outlines: Vec<OutlineSummary>,
}

impl MountedVaultView {
    pub fn from_state(st: &MountedVaultState) -> Self {
        let (open, has_sync, sync_role, sealed_key_id, pending_sealed_secrets, pages, outlines) =
            match st.vault.as_ref() {
                Some(v) => {
                    let has_sync = v.sync_config().ok().flatten().is_some();
                    let sync_role = v.membership().ok().map(|m| {
                        if m.is_member() {
                            "member".to_string()
                        } else {
                            "owner".to_string()
                        }
                    });
                    let sealed_key_id = v.sealed_secret_public_key().map(|k| k.key_id.clone());
                    let pending_sealed_secrets =
                        v.list_sealed_secrets(None).map(|l| l.len()).unwrap_or(0);
                    let pages = v.list_pages();
                    let outlines = crate::outliner::summaries_for_vault(v);
                    (
                        true,
                        has_sync,
                        sync_role,
                        sealed_key_id,
                        pending_sealed_secrets,
                        pages,
                        outlines,
                    )
                }
                None => (
                    false,
                    st.mount
                        .sync_server_url
                        .as_deref()
                        .map(|u| !u.trim().is_empty())
                        .unwrap_or(false),
                    None,
                    None,
                    0,
                    Vec::new(),
                    Vec::new(),
                ),
            };
        Self {
            id: st.mount.id.clone(),
            shared_vault_id: st.mount.shared_vault_id.clone(),
            display_name: st.mount.display_name.clone(),
            link_prefix: st.mount.link_prefix.clone(),
            open,
            has_sync,
            error: st.error.clone(),
            sync_role,
            sealed_key_id,
            pending_sealed_secrets,
            pages,
            outlines,
        }
    }
}

/// Directory storing local caches of mounted shared vaults (`<app_data>/mounts`).
pub fn mounts_dir(app: &AppHandle) -> CmdResult<PathBuf> {
    let dir = app_data(app)?.join("mounts");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(dir)
}

pub fn mount_vault_path(app: &AppHandle, shared_vault_id: &str) -> CmdResult<PathBuf> {
    if !sync::valid_vault_id(shared_vault_id) {
        return Err("Invalid shared vault ID".into());
    }
    Ok(mounts_dir(app)?.join(format!("{shared_vault_id}.vault")))
}

/// Stop all mounted watchers and drop/zeroize all mounted vaults.
pub async fn stop_and_clear_all(state: &AppState) {
    let mut map = state.mounted_vaults.lock().await;
    for st in map.values() {
        st.stop_watcher();
    }
    map.clear();
}

/// Open all `VaultMount` records stored in the currently unlocked primary vault.
///
/// Failures on individual mounts are recorded in `MountedVaultState::error`
/// without blocking primary vault unlock or other mounts.
pub async fn open_all_mounts(app: &AppHandle) {
    let state = app.state::<AppState>();
    let mounts: Vec<VaultMount> = {
        let guard = state.vault.lock().await;
        match guard.as_ref() {
            Some(v) if !v.is_member_vault() => v.list_mounts(),
            _ => Vec::new(),
        }
    };
    if mounts.is_empty() {
        return;
    }

    let mut opened: HashMap<String, MountedVaultState> = HashMap::new();
    for mount in mounts {
        let vid = mount.shared_vault_id.clone();
        let st = open_single_mount(app, mount).await;
        opened.insert(vid, st);
    }

    let watchers: Vec<(String, SyncConfig, Arc<LiveSync>)> = opened
        .iter()
        .filter_map(|(vid, st)| {
            let v = st.vault.as_ref()?;
            let cfg = v.sync_config().ok().flatten()?;
            Some((vid.clone(), cfg, st.live.clone()))
        })
        .collect();

    {
        let mut map = state.mounted_vaults.lock().await;
        for st in map.values() {
            st.stop_watcher();
        }
        *map = opened;
    }

    for (vid, cfg, live) in watchers {
        start_mount_watcher(app.clone(), vid, cfg, live);
    }
}

async fn open_single_mount(app: &AppHandle, mount: VaultMount) -> MountedVaultState {
    let live = Arc::new(LiveSync::default());
    let path = match mount_vault_path(app, &mount.shared_vault_id) {
        Ok(p) => p,
        Err(e) => {
            return MountedVaultState {
                mount,
                vault: None,
                error: Some(e),
                live,
            };
        }
    };
    let raw_key = match crypto::unb64(&mount.data_key_b64) {
        Ok(k) if k.len() == 32 => Zeroizing::new(k),
        _ => {
            return MountedVaultState {
                mount,
                vault: None,
                error: Some("Stored mount key is invalid.".into()),
                live,
            };
        }
    };

    // If the mounted file exists locally, open it with the stored data key.
    if path.exists() {
        let p = path.clone();
        let k = raw_key.clone();
        match blocking(move || Vault::open_with_key(&p, &k).map_err(friendly)).await {
            Ok(Ok(mut v)) => {
                // Ensure sync config matches the mount record if provided.
                if let (Some(url), Some(tok)) = (
                    mount.sync_server_url.as_deref(),
                    mount.sync_token.as_deref(),
                ) {
                    if !url.trim().is_empty() && !tok.trim().is_empty() {
                        let _ = v.set_sync_config(&SyncConfig {
                            server_url: url.trim().trim_end_matches('/').to_string(),
                            token: tok.trim().to_string(),
                        });
                    }
                }
                return MountedVaultState {
                    mount,
                    vault: Some(v),
                    error: None,
                    live,
                };
            }
            Ok(Err(e)) => {
                return MountedVaultState {
                    mount,
                    vault: None,
                    error: Some(e),
                    live,
                };
            }
            Err(e) => {
                return MountedVaultState {
                    mount,
                    vault: None,
                    error: Some(e),
                    live,
                };
            }
        }
    }

    // Otherwise try to recreate it from rVaultSync using the stored data key.
    let cfg = match (
        mount.sync_server_url.as_deref(),
        mount.sync_token.as_deref(),
    ) {
        (Some(url), Some(tok)) if !url.trim().is_empty() && !tok.trim().is_empty() => SyncConfig {
            server_url: url.trim().trim_end_matches('/').to_string(),
            token: tok.trim().to_string(),
        },
        _ => {
            return MountedVaultState {
                mount,
                vault: None,
                error: Some(
                    "Mounted vault file is missing on this device and no sync server is configured."
                        .into(),
                ),
                live,
            };
        }
    };

    match sync::join_vault_with_key(&path, &mount.shared_vault_id, &raw_key, &cfg).await {
        Ok((v, _report)) => MountedVaultState {
            mount,
            vault: Some(v),
            error: None,
            live,
        },
        Err(e) => MountedVaultState {
            mount,
            vault: None,
            error: Some(friendly(e)),
            live,
        },
    }
}

fn start_mount_watcher(app: AppHandle, vault_id: String, cfg: SyncConfig, live: Arc<LiveSync>) {
    live.stop();
    let wake = live.wake.clone();
    let live_for_task = live.clone();
    let handle =
        tauri::async_runtime::spawn(watch_mounted(app, wake, vault_id, cfg, live_for_task));
    live.install(handle);
}

async fn watch_mounted(
    app: AppHandle,
    wake: Arc<Notify>,
    vault_id: String,
    cfg: SyncConfig,
    live: Arc<LiveSync>,
) {
    let Ok(client) = SyncClient::from_config(&cfg) else {
        return;
    };
    let mut attempt = 0usize;
    loop {
        match client.open_events(&vault_id, MOUNT_IDLE_TIMEOUT).await {
            Err(EventsError::AccessEnded(_)) => return,
            Err(_) => {
                let secs = MOUNT_BACKOFF[attempt.min(MOUNT_BACKOFF.len() - 1)];
                attempt = attempt.saturating_add(1);
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(secs)) => {}
                    _ = wake.notified() => { attempt = 0; }
                }
            }
            Ok(mut stream) => {
                attempt = 0;
                loop {
                    match stream.next_event().await {
                        Ok(Some(SyncEvent::Ready { seq }))
                        | Ok(Some(SyncEvent::Update { seq, .. })) => {
                            let state = app.state::<AppState>();
                            let Some(_running) = live.try_begin_quiet() else {
                                continue;
                            };
                            let report = {
                                let mut map = state.mounted_vaults.lock().await;
                                let Some(st) = map.get_mut(&vault_id) else {
                                    return;
                                };
                                let Some(v) = st.vault.as_mut() else {
                                    continue;
                                };
                                if !live_sync::needs_pull(seq, v.last_seq().unwrap_or(0)) {
                                    continue;
                                }
                                sync::sync_vault(v, &client).await.ok()
                            };
                            if let Some(r) = report {
                                if r.applied > 0 || r.conflicts > 0 {
                                    let _ = app.emit(
                                        MOUNTED_VAULT_UPDATED_EVENT,
                                        MountedVaultUpdateEvent {
                                            vault_id: vault_id.clone(),
                                            applied: r.applied,
                                            conflicts: r.conflicts,
                                        },
                                    );
                                }
                            }
                        }
                        Ok(Some(SyncEvent::TokenRevoked | SyncEvent::VaultWiped)) => return,
                        Ok(None) | Err(_) => break,
                    }
                }
            }
        }
    }
}

/// Request payload for mounting a shared vault inside the open primary vault.
#[derive(Debug, Deserialize)]
pub struct MountSharedVaultRequest {
    pub display_name: Option<String>,
    pub link_prefix: String,
    /// Mode 1: mount an existing local vault file.
    pub local_path: Option<String>,
    /// Mode 2a: join via `rvault-invite:v1:...` invite code.
    pub invite_code: Option<String>,
    /// Mode 2b: join via explicit server URL + token + vault_id.
    pub server_url: Option<String>,
    pub token: Option<String>,
    pub vault_id: Option<String>,
    /// Passphrase to unlock the shared vault being mounted.
    pub password: String,
}

#[tauri::command]
pub async fn list_mounted_vaults(state: State<'_, AppState>) -> CmdResult<Vec<MountedVaultView>> {
    state.touch();
    let map = state.mounted_vaults.lock().await;
    let mut out: Vec<MountedVaultView> = map.values().map(MountedVaultView::from_state).collect();
    out.sort_by(|a, b| {
        a.display_name
            .to_lowercase()
            .cmp(&b.display_name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(out)
}

#[tauri::command]
pub async fn mount_shared_vault(
    app: AppHandle,
    state: State<'_, AppState>,
    req: MountSharedVaultRequest,
) -> CmdResult<MountedVaultView> {
    state.touch();
    let password = Zeroizing::new(req.password);
    if password.is_empty() {
        return Err("Enter the shared vault's password to mount it.".into());
    }
    let link_prefix = normalize_link_prefix(&req.link_prefix);
    if link_prefix.is_empty() {
        return Err(
            "Enter a short link prefix (e.g. 'Team' or 'Ops') for cross-vault links.".into(),
        );
    }

    // Verify primary vault is open and eligible (private/owner).
    {
        let guard = state.vault.lock().await;
        let primary = guard.as_ref().ok_or("Vault is locked")?;
        if primary.is_member_vault() {
            return Err("Only your primary vault can mount shared vaults.".into());
        }
    }

    // Open or join the shared vault outside the primary lock.
    let (vault, display_name) = if let Some(ref local_path) = req.local_path {
        let src = checked_vault_path(&app, local_path)?;
        let p = src.clone();
        let pw = password.clone();
        let opened = blocking(move || Vault::open(&p, &pw).map_err(friendly)).await??;
        let vid = opened.vault_id().to_string();
        let dest = mount_vault_path(&app, &vid)?;
        let name = req
            .display_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| opened.meta().vault_name.clone());
        // Copy into app_data/mounts/<vault_id>.vault so the mount has a stable local copy.
        if dest != src {
            let key = opened.export_data_key();
            let sync_cfg = opened.sync_config().ok().flatten();
            drop(opened);
            copy_vault_file(&src, &dest)?;
            let d = dest.clone();
            let k = key.clone();
            let mut reopened =
                blocking(move || Vault::open_with_key(&d, &k).map_err(friendly)).await??;
            if let Some(cfg) = sync_cfg {
                let _ = reopened.set_sync_config(&cfg);
            }
            (reopened, name)
        } else {
            (opened, name)
        }
    } else {
        let (cfg, vid) = if let Some(ref code) = req.invite_code {
            let inv = parse_sync_invite(code).map_err(friendly)?;
            (
                SyncConfig {
                    server_url: inv.server_url.clone(),
                    token: inv.token.clone(),
                },
                inv.vault_id.clone(),
            )
        } else {
            let server_url = req
                .server_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or("Provide a local vault path, an invite code, or sync server details.")?
                .trim_end_matches('/')
                .to_string();
            let token = req
                .token
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or("Sync token is required.")?
                .to_string();
            let vid = req
                .vault_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or("Shared vault ID is required.")?
                .to_string();
            (SyncConfig { server_url, token }, vid)
        };
        let dest = mount_vault_path(&app, &vid)?;
        if dest.exists() {
            let _ = std::fs::remove_file(&dest);
        }
        let (v, _report) = sync::join_vault(&dest, &vid, &password, &cfg)
            .await
            .map_err(friendly)?;
        let name = req
            .display_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| v.meta().vault_name.clone());
        (v, name)
    };

    let shared_vault_id = vault.vault_id().to_string();
    let data_key_b64 = crypto::b64(&vault.export_data_key());
    let sync_cfg = vault.sync_config().ok().flatten();

    let saved_mount = {
        let mut guard = state.vault.lock().await;
        let primary = guard.as_mut().ok_or("Vault is locked")?;
        primary
            .save_mount(VaultMount {
                id: VaultMount::new_id(),
                shared_vault_id: shared_vault_id.clone(),
                display_name: if display_name.is_empty() {
                    link_prefix.clone()
                } else {
                    display_name
                },
                link_prefix,
                data_key_b64,
                sync_server_url: sync_cfg.as_ref().map(|c| c.server_url.clone()),
                sync_token: sync_cfg.as_ref().map(|c| c.token.clone()),
                created_at: 0,
                modified_at: 0,
                device_id: String::new(),
            })
            .map_err(friendly)?
    };

    let live = Arc::new(LiveSync::default());
    let st = MountedVaultState {
        mount: saved_mount,
        vault: Some(vault),
        error: None,
        live: live.clone(),
    };
    let view = MountedVaultView::from_state(&st);

    {
        let mut map = state.mounted_vaults.lock().await;
        if let Some(old) = map.insert(shared_vault_id.clone(), st) {
            old.stop_watcher();
        }
    }

    if let Some(cfg) = sync_cfg {
        start_mount_watcher(app, shared_vault_id, cfg, live);
    }

    Ok(view)
}

#[tauri::command]
pub async fn unmount_shared_vault(state: State<'_, AppState>, mount_id: String) -> CmdResult<()> {
    state.touch();
    // Lock order: primary first, then mounted_vaults.
    let shared_vault_id = {
        let mut guard = state.vault.lock().await;
        let primary = guard.as_mut().ok_or("Vault is locked")?;
        let vid = primary
            .get_mount(&mount_id)
            .map(|m| m.shared_vault_id.clone())
            .ok_or_else(|| "Mounted vault not found".to_string())?;
        primary.delete_mount(&mount_id).map_err(friendly)?;
        vid
    };

    let mut map = state.mounted_vaults.lock().await;
    if let Some(st) = map.remove(&shared_vault_id) {
        st.stop_watcher();
    }
    Ok(())
}

/// Sync one mounted vault on demand.
pub async fn sync_mounted_vault(
    app: &AppHandle,
    state: &AppState,
    vault_id: &str,
) -> CmdResult<SyncReport> {
    let live = {
        let map = state.mounted_vaults.lock().await;
        map.get(vault_id)
            .map(|st| st.live.clone())
            .ok_or_else(|| "Mounted vault not found".to_string())?
    };
    let _running = live.begin_manual();
    let report = {
        let mut map = state.mounted_vaults.lock().await;
        let st = map
            .get_mut(vault_id)
            .ok_or_else(|| "Mounted vault not found".to_string())?;
        let v = st.vault.as_mut().ok_or_else(|| {
            st.error
                .clone()
                .unwrap_or_else(|| "Mounted vault is not open".into())
        })?;
        let cfg = v
            .sync_config()
            .map_err(friendly)?
            .ok_or("Sync is not set up for this mounted vault")?;
        let client = SyncClient::from_config(&cfg).map_err(friendly)?;
        sync::sync_vault(v, &client).await.map_err(friendly)?
    };
    live.wake();
    if report.applied > 0 || report.conflicts > 0 {
        let _ = app.emit(
            MOUNTED_VAULT_UPDATED_EVENT,
            MountedVaultUpdateEvent {
                vault_id: vault_id.to_string(),
                applied: report.applied,
                conflicts: report.conflicts,
            },
        );
    }
    Ok(report)
}

fn copy_vault_file(src: &Path, dest: &Path) -> CmdResult<()> {
    std::fs::copy(src, dest).map_err(|e| format!("Could not copy mounted vault: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dest, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}
