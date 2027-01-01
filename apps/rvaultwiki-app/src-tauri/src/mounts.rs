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
use rvaultwiki_core::membership::{self, AccessEnd, Membership, StatusCheck, SyncRole};
use rvaultwiki_core::model::{normalize_link_prefix, VaultMount};
use rvaultwiki_core::sync::{self, EventsError, SyncClient, SyncReport};
use rvaultwiki_core::vault::SyncConfig;
use rvaultwiki_core::wiki::PageRef;
use rvaultwiki_core::Vault;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::Notify;
use zeroize::Zeroizing;

use crate::live_sync::{self, LiveSync, OpenAction};
use crate::outliner::OutlineSummary;
use crate::shared::{self, EndOutcome};
use crate::{app_data, blocking, checked_vault_path, friendly, AppState, CmdResult};

pub const MOUNTED_VAULT_UPDATED_EVENT: &str = "mounted-vault-updated";
pub const MOUNTED_VAULT_WIPED_EVENT: &str = "mounted-vault-wiped";
pub const MOUNTS_RECONCILED_EVENT: &str = "mounts-reconciled";

const MOUNT_IDLE_TIMEOUT: Duration = Duration::from_secs(75);
const MOUNT_BACKOFF: &[u64] = &[2, 5, 10, 30, 60];

pub struct MountedVaultState {
    pub mount: VaultMount,
    pub vault: Option<Vault>,
    pub error: Option<String>,
    pub sync_error: Option<String>,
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
    pub conflict_copies: usize,
    pub rejected: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct MountedVaultWipedEvent {
    pub vault_id: String,
    pub vault_name: String,
    /// `token_revoked` or `vault_wiped`.
    pub reason: &'static str,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct MountsReconciledEvent {
    pub opened: Vec<String>,
    pub closed: Vec<String>,
    pub updated: Vec<String>,
}

impl MountsReconciledEvent {
    pub fn is_empty(&self) -> bool {
        self.opened.is_empty() && self.closed.is_empty() && self.updated.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpenMountSnapshot {
    pub mount: VaultMount,
    pub open: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ReconcilePlan {
    pub to_open: Vec<VaultMount>,
    pub to_close: Vec<String>,
    pub to_update_sync: Vec<VaultMount>,
    pub to_update_meta: Vec<VaultMount>,
}

impl ReconcilePlan {
    pub fn is_empty(&self) -> bool {
        self.to_open.is_empty()
            && self.to_close.is_empty()
            && self.to_update_sync.is_empty()
            && self.to_update_meta.is_empty()
    }
}

pub(crate) fn plan_mount_reconcile(
    desired: &[VaultMount],
    current: &HashMap<String, OpenMountSnapshot>,
) -> ReconcilePlan {
    let mut desired_map: HashMap<String, VaultMount> = HashMap::new();
    for m in desired {
        match desired_map.get(&m.shared_vault_id) {
            Some(existing) if existing.modified_at > m.modified_at => {}
            _ => {
                desired_map.insert(m.shared_vault_id.clone(), m.clone());
            }
        }
    }

    let mut plan = ReconcilePlan::default();
    for (vid, mount) in &desired_map {
        match current.get(vid) {
            None => plan.to_open.push(mount.clone()),
            Some(cur) => {
                if !cur.open || cur.mount.data_key_b64 != mount.data_key_b64 {
                    plan.to_open.push(mount.clone());
                } else if cur.mount.sync_server_url != mount.sync_server_url
                    || cur.mount.sync_token != mount.sync_token
                {
                    plan.to_update_sync.push(mount.clone());
                } else if cur.mount != *mount {
                    plan.to_update_meta.push(mount.clone());
                }
            }
        }
    }
    for vid in current.keys() {
        if !desired_map.contains_key(vid) {
            plan.to_close.push(vid.clone());
        }
    }
    plan.to_open
        .sort_by(|a, b| a.shared_vault_id.cmp(&b.shared_vault_id));
    plan.to_close.sort();
    plan.to_update_sync
        .sort_by(|a, b| a.shared_vault_id.cmp(&b.shared_vault_id));
    plan.to_update_meta
        .sort_by(|a, b| a.shared_vault_id.cmp(&b.shared_vault_id));
    plan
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
    pub sync_error: Option<String>,
    pub sync_role: Option<String>,
    pub sealed_key_id: Option<String>,
    pub pending_sealed_secrets: usize,
    /// Home page of this mounted vault.
    pub default_page_id: Option<String>,
    pub pages: Vec<PageRef>,
    pub outlines: Vec<OutlineSummary>,
}

impl MountedVaultView {
    pub fn from_state(st: &MountedVaultState) -> Self {
        let (open, has_sync, sync_role, sealed_key_id, pending_sealed_secrets, pages, outlines) =
            match st.vault.as_ref() {
                Some(v) => {
                    let has_sync = v.sync_config().ok().flatten().is_some();
                    let sync_role = v
                        .membership()
                        .ok()
                        .and_then(|m| m.role)
                        .map(|r| r.as_str().to_string());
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
            sync_error: st.sync_error.clone(),
            sync_role,
            sealed_key_id,
            pending_sealed_secrets,
            default_page_id: st
                .vault
                .as_ref()
                .and_then(|v| v.default_page_id())
                .map(|id| id.to_string()),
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

/// Returns `true` if any open mounted vault has sync configured.
pub async fn any_mounted_has_sync(state: &AppState) -> bool {
    let map = state.mounted_vaults.lock().await;
    map.values().any(|st| {
        st.vault
            .as_ref()
            .is_some_and(|v| v.sync_config().ok().flatten().is_some())
    })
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

    let has_synced_mounts = !watchers.is_empty();
    for (vid, cfg, live) in watchers {
        start_mount_watcher(app.clone(), vid, cfg, live);
    }
    if has_synced_mounts {
        shared::restart_status_checks(app).await;
    }
}

/// Reconcile the primary vault's `VaultMount` records against currently open
/// mounted vaults after a primary-vault sync or live update.
///
/// Opens newly synced mounts (downloading them if missing locally), closes
/// mounts that were unmounted on another device, refreshes changed metadata or
/// sync settings, restarts watchers/status checks as needed, and emits
/// `mounts-reconciled` when anything changed.
pub async fn reconcile_mounts(app: &AppHandle) -> MountsReconciledEvent {
    let state = app.state::<AppState>();
    let (primary_id, desired): (Option<String>, Vec<VaultMount>) = {
        let guard = state.vault.lock().await;
        match guard.as_ref() {
            Some(v) if !v.is_member_vault() => (Some(v.vault_id().to_string()), v.list_mounts()),
            Some(v) => (Some(v.vault_id().to_string()), Vec::new()),
            None => (None, Vec::new()),
        }
    };
    let Some(primary_id) = primary_id else {
        return MountsReconciledEvent::default();
    };

    let current: HashMap<String, OpenMountSnapshot> = {
        let map = state.mounted_vaults.lock().await;
        map.iter()
            .map(|(vid, st)| {
                (
                    vid.clone(),
                    OpenMountSnapshot {
                        mount: st.mount.clone(),
                        open: st.vault.is_some(),
                    },
                )
            })
            .collect()
    };

    let plan = plan_mount_reconcile(&desired, &current);
    if plan.is_empty() {
        return MountsReconciledEvent::default();
    }

    // Open any new or reopened mounts without holding any state locks.
    let mut newly_opened: Vec<(String, MountedVaultState)> = Vec::with_capacity(plan.to_open.len());
    for mount in plan.to_open {
        let vid = mount.shared_vault_id.clone();
        let st = open_single_mount(app, mount).await;
        newly_opened.push((vid, st));
    }

    let mut event = MountsReconciledEvent::default();
    let mut watchers_to_start: Vec<(String, SyncConfig, Arc<LiveSync>)> = Vec::new();
    let mut watchers_changed = false;

    // Lock ordering: state.vault FIRST, state.mounted_vaults SECOND.
    {
        let primary_guard = state.vault.lock().await;
        let still_same_primary = primary_guard
            .as_ref()
            .map(|v| v.vault_id() == primary_id)
            .unwrap_or(false);
        if !still_same_primary {
            return MountsReconciledEvent::default();
        }
        let mut map = state.mounted_vaults.lock().await;

        for vid in plan.to_close {
            if let Some(old) = map.remove(&vid) {
                old.stop_watcher();
                event.closed.push(vid);
                watchers_changed = true;
            }
        }

        for (vid, st) in newly_opened {
            let was_present = map.contains_key(&vid);
            if let Some(old) = map.insert(vid.clone(), st) {
                old.stop_watcher();
            }
            if let Some(inserted) = map.get(&vid) {
                if let Some(v) = inserted.vault.as_ref() {
                    if let Ok(Some(cfg)) = v.sync_config() {
                        watchers_to_start.push((vid.clone(), cfg, inserted.live.clone()));
                    }
                }
            }
            if was_present {
                event.updated.push(vid);
            } else {
                event.opened.push(vid);
            }
            watchers_changed = true;
        }

        for mount in plan.to_update_sync {
            let vid = mount.shared_vault_id.clone();
            if let Some(st) = map.get_mut(&vid) {
                st.stop_watcher();
                st.live = Arc::new(LiveSync::default());
                if let Some(v) = st.vault.as_mut() {
                    match (
                        mount.sync_server_url.as_deref(),
                        mount.sync_token.as_deref(),
                    ) {
                        (Some(url), Some(tok))
                            if !url.trim().is_empty() && !tok.trim().is_empty() =>
                        {
                            let cfg = SyncConfig {
                                server_url: url.trim().trim_end_matches('/').to_string(),
                                token: tok.trim().to_string(),
                            };
                            let _ = v.set_sync_config(&cfg);
                            watchers_to_start.push((vid.clone(), cfg, st.live.clone()));
                        }
                        _ => {
                            let _ = v.clear_sync_config();
                        }
                    }
                }
                st.mount = mount;
                st.sync_error = None;
                event.updated.push(vid);
                watchers_changed = true;
            }
        }

        for mount in plan.to_update_meta {
            let vid = mount.shared_vault_id.clone();
            if let Some(st) = map.get_mut(&vid) {
                st.mount = mount;
                event.updated.push(vid);
            }
        }
    }

    for (vid, cfg, live) in watchers_to_start {
        start_mount_watcher(app.clone(), vid, cfg, live);
    }
    if watchers_changed {
        shared::restart_status_checks(app).await;
    }
    if !event.is_empty() {
        let _ = app.emit(MOUNTS_RECONCILED_EVENT, event.clone());
    }
    event
}

async fn open_single_mount(app: &AppHandle, mount: VaultMount) -> MountedVaultState {
    let dir = match mounts_dir(app) {
        Ok(d) => d,
        Err(e) => {
            return MountedVaultState {
                mount,
                vault: None,
                error: Some(e),
                sync_error: None,
                live: Arc::new(LiveSync::default()),
            };
        }
    };
    open_single_mount_in_dir(&dir, mount).await
}

async fn open_single_mount_in_dir(dir: &Path, mount: VaultMount) -> MountedVaultState {
    let live = Arc::new(LiveSync::default());
    if !sync::valid_vault_id(&mount.shared_vault_id) {
        return MountedVaultState {
            mount,
            vault: None,
            error: Some("Invalid shared vault ID".into()),
            sync_error: None,
            live,
        };
    }
    let path = dir.join(format!("{}.vault", mount.shared_vault_id));
    let raw_key = match crypto::unb64(&mount.data_key_b64) {
        Ok(k) if k.len() == 32 => Zeroizing::new(k),
        _ => {
            return MountedVaultState {
                mount,
                vault: None,
                error: Some("Stored mount key is invalid.".into()),
                sync_error: None,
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
                    sync_error: None,
                    live,
                };
            }
            Ok(Err(e)) => {
                return MountedVaultState {
                    mount,
                    vault: None,
                    error: Some(e),
                    sync_error: None,
                    live,
                };
            }
            Err(e) => {
                return MountedVaultState {
                    mount,
                    vault: None,
                    error: Some(e),
                    sync_error: None,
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
                sync_error: None,
                live,
            };
        }
    };

    match sync::join_vault_with_key(&path, &mount.shared_vault_id, &raw_key, &cfg).await {
        Ok((v, _report)) => MountedVaultState {
            mount,
            vault: Some(v),
            error: None,
            sync_error: None,
            live,
        },
        Err(e) => MountedVaultState {
            mount,
            vault: None,
            error: Some(friendly(e)),
            sync_error: None,
            live,
        },
    }
}

/// Apply the revocation / wipe rule to a mounted shared vault.
///
/// Reuses `membership::should_wipe_local` and `membership::wipe_vault_if_member`:
/// - Confirmed member: stops watcher, deletes local `.vault` file, removes the
///   `VaultMount` record from the primary vault, and emits `mounted-vault-wiped`.
/// - Owner or unknown role: keeps the local `.vault` file and mount record intact,
///   stops the watcher, and records `sync_error`.
pub async fn handle_mounted_access_end(
    app: &AppHandle,
    vault_id: &str,
    end: AccessEnd,
) -> EndOutcome {
    let state = app.state::<AppState>();
    // Lock ordering rule: primary vault FIRST, mounted_vaults SECOND.
    let mut primary_guard = state.vault.lock().await;
    let mut map = state.mounted_vaults.lock().await;
    let Some(st) = map.get_mut(vault_id) else {
        return EndOutcome::Stale;
    };
    let membership = st
        .vault
        .as_ref()
        .and_then(|v| v.membership().ok())
        .unwrap_or_default();
    if !membership::should_wipe_local(&membership, Some(end)) {
        st.stop_watcher();
        st.sync_error = Some(match end {
            AccessEnd::TokenRevoked => {
                "Sync token was revoked on the server; local copy kept.".into()
            }
            AccessEnd::VaultWiped => "Vault was wiped on the sync server; local copy kept.".into(),
        });
        return EndOutcome::Kept;
    }

    let Some(mut removed) = map.remove(vault_id) else {
        return EndOutcome::Stale;
    };
    removed.stop_watcher();
    let mount_id = removed.mount.id.clone();
    let vault_name = removed.mount.display_name.clone();
    if let Some(v) = removed.vault.take() {
        if let Err(e) = membership::wipe_vault_if_member(v, end) {
            eprintln!("mounted member wipe: could not delete the vault file: {e}");
        }
    }
    if let Some(primary) = primary_guard.as_mut() {
        let _ = primary.delete_mount(&mount_id);
    }
    drop(map);
    drop(primary_guard);

    let _ = app.emit(
        MOUNTED_VAULT_WIPED_EVENT,
        MountedVaultWipedEvent {
            vault_id: vault_id.to_string(),
            vault_name,
            reason: end.as_str(),
        },
    );
    EndOutcome::Wiped
}

/// If `err` is an access-ending sync error for a mounted vault, apply the wipe rule.
/// Returns `true` when the mounted member vault was deleted.
pub async fn handle_mounted_sync_error(
    app: &AppHandle,
    vault_id: &str,
    err: &rvaultwiki_core::Error,
) -> bool {
    match membership::access_end_of(err) {
        Some(end) => handle_mounted_access_end(app, vault_id, end).await == EndOutcome::Wiped,
        None => false,
    }
}

/// Check `GET /v1/vaults/{id}/status` for every open synced mounted vault:
/// learn its role (`owner` / `member`) and delete a confirmed member copy if
/// the server says access ended.
pub async fn check_mounted_statuses(app: &AppHandle) {
    let state = app.state::<AppState>();
    let targets: Vec<(String, SyncConfig)> = {
        let map = state.mounted_vaults.lock().await;
        map.iter()
            .filter_map(|(vid, st)| {
                let v = st.vault.as_ref()?;
                let cfg = v.sync_config().ok().flatten()?;
                Some((vid.clone(), cfg))
            })
            .collect()
    };
    for (vault_id, cfg) in targets {
        let Ok(client) = SyncClient::from_config(&cfg) else {
            continue;
        };
        match client.vault_status(&vault_id).await {
            Ok(StatusCheck::Active(s)) => {
                let mut map = state.mounted_vaults.lock().await;
                if let Some(st) = map.get_mut(&vault_id) {
                    if let Some(v) = st.vault.as_mut() {
                        let _ = membership::apply_vault_status(v, &s);
                    }
                }
            }
            Ok(StatusCheck::Ended(end)) => {
                handle_mounted_access_end(app, &vault_id, end).await;
            }
            Ok(StatusCheck::Unsupported) | Err(_) => {}
        }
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
            Err(EventsError::AccessEnded(end)) => {
                handle_mounted_access_end(&app, &vault_id, end).await;
                return;
            }
            Err(e) => match live_sync::open_action(&e) {
                OpenAction::GiveUp => return,
                OpenAction::Park => {
                    wake.notified().await;
                    attempt = 0;
                    continue;
                }
                OpenAction::Retry => {
                    let secs = MOUNT_BACKOFF[attempt.min(MOUNT_BACKOFF.len() - 1)];
                    attempt = attempt.saturating_add(1);
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(secs)) => {}
                        _ = wake.notified() => { attempt = 0; }
                    }
                }
            },
            Ok(mut stream) => {
                attempt = 0;
                while let Ok(Some(ev)) = stream.next_event().await {
                    if let Some(end) = membership::access_end_from_event(&ev) {
                        handle_mounted_access_end(&app, &vault_id, end).await;
                        return;
                    }
                    let Some(seq) = ev.seq() else {
                        continue;
                    };
                    let state = app.state::<AppState>();
                    let Some(_running) = live.try_begin_quiet() else {
                        continue;
                    };
                    let result = {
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
                        let res = sync::sync_vault(v, &client).await;
                        if res.is_ok() {
                            st.sync_error = None;
                        }
                        res
                    };
                    match result {
                        Ok(r) => {
                            if r.applied > 0
                                || r.conflicts > 0
                                || r.conflict_copies > 0
                                || r.rejected > 0
                            {
                                let _ = app.emit(
                                    MOUNTED_VAULT_UPDATED_EVENT,
                                    MountedVaultUpdateEvent {
                                        vault_id: vault_id.clone(),
                                        applied: r.applied,
                                        conflicts: r.conflicts,
                                        conflict_copies: r.conflict_copies,
                                        rejected: r.rejected,
                                    },
                                );
                            }
                        }
                        Err(e) => {
                            if handle_mounted_sync_error(&app, &vault_id, &e).await {
                                return;
                            }
                        }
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
    /// Mode 2a: join via `rvault-invite:v1:...` (admin) or `rvault-join:v1:...` (member) invite code.
    pub invite_code: Option<String>,
    /// Mode 2b: sync server URL (required for `rvault-join:v1:...` member invites or manual entry).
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
            let membership_rec = opened.membership().ok();
            drop(opened);
            copy_vault_file(&src, &dest)?;
            let d = dest.clone();
            let k = key.clone();
            let mut reopened =
                blocking(move || Vault::open_with_key(&d, &k).map_err(friendly)).await??;
            if let Some(cfg) = sync_cfg {
                let _ = reopened.set_sync_config(&cfg);
            }
            if let Some(m) = membership_rec {
                let _ = reopened.set_membership(&m);
            }
            (reopened, name)
        } else {
            (opened, name)
        }
    } else {
        let (cfg, vid, joined_membership) = if let Some(ref code) = req.invite_code {
            let code = code.trim();
            if membership::looks_like_member_invite(code) {
                let server_url = req
                    .server_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or("Member invites (rvault-join:v1:…) also need the sync server URL.")?
                    .trim_end_matches('/')
                    .to_string();
                let redeemed = membership::redeem_member_invite(&server_url, code, None)
                    .await
                    .map_err(friendly)?;
                let vault_id = redeemed.vault_id.trim().to_string();
                if !sync::valid_vault_id(&vault_id) {
                    return Err("The server returned an invalid vault ID for this invite.".into());
                }
                let role = SyncRole::parse(&redeemed.role).unwrap_or(SyncRole::Member);
                let mem = Membership {
                    role: Some(role),
                    token_id: (!redeemed.token_id.is_empty()).then_some(redeemed.token_id),
                    joined_by_invite: true,
                };
                (
                    SyncConfig {
                        server_url,
                        token: redeemed.token,
                    },
                    vault_id,
                    Some(mem),
                )
            } else {
                let inv = parse_sync_invite(code).map_err(friendly)?;
                (
                    SyncConfig {
                        server_url: inv.server_url.clone(),
                        token: inv.token.clone(),
                    },
                    inv.vault_id.clone(),
                    None,
                )
            }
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
            (SyncConfig { server_url, token }, vid, None)
        };
        let dest = mount_vault_path(&app, &vid)?;
        if dest.exists() {
            let _ = std::fs::remove_file(&dest);
        }
        let (mut v, _report) = sync::join_vault(&dest, &vid, &password, &cfg)
            .await
            .map_err(friendly)?;
        if let Some(m) = joined_membership {
            v.set_membership(&m).map_err(friendly)?;
        }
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
        sync_error: None,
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
        start_mount_watcher(app.clone(), shared_vault_id, cfg, live);
        shared::restart_status_checks(&app).await;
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

/// Sync one mounted vault on demand (pushes local edits and pulls remote updates).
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
    let result = {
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
        sync::sync_vault(v, &client).await
    };
    let report = match result {
        Ok(r) => {
            let mut map = state.mounted_vaults.lock().await;
            if let Some(st) = map.get_mut(vault_id) {
                st.sync_error = None;
            }
            r
        }
        Err(e) => {
            if handle_mounted_sync_error(app, vault_id, &e).await {
                return Err(shared::MEMBER_WIPED_MESSAGE.into());
            }
            let msg = friendly(e);
            let mut map = state.mounted_vaults.lock().await;
            if let Some(st) = map.get_mut(vault_id) {
                st.sync_error = Some(msg.clone());
            }
            return Err(msg);
        }
    };
    live.wake();
    if report.applied > 0
        || report.conflicts > 0
        || report.conflict_copies > 0
        || report.rejected > 0
    {
        let _ = app.emit(
            MOUNTED_VAULT_UPDATED_EVENT,
            MountedVaultUpdateEvent {
                vault_id: vault_id.to_string(),
                applied: report.applied,
                conflicts: report.conflicts,
                conflict_copies: report.conflict_copies,
                rejected: report.rejected,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mounted_vault_view_reports_unknown_role_as_none_and_exposes_sync_error() {
        let dir = tempfile::tempdir().unwrap();
        let v = Vault::create(dir.path().join("m.vault"), "Team", "pw-12345678").unwrap();
        let mount = VaultMount {
            id: VaultMount::new_id(),
            shared_vault_id: v.vault_id().to_string(),
            display_name: "Team".into(),
            link_prefix: "Team".into(),
            data_key_b64: crypto::b64(&v.export_data_key()),
            sync_server_url: None,
            sync_token: None,
            created_at: 0,
            modified_at: 0,
            device_id: String::new(),
        };
        let st = MountedVaultState {
            mount,
            vault: Some(v),
            error: None,
            sync_error: Some("offline".into()),
            live: Arc::new(LiveSync::default()),
        };
        let view = MountedVaultView::from_state(&st);
        assert!(view.open);
        assert_eq!(view.sync_role, None);
        assert_eq!(view.sync_error.as_deref(), Some("offline"));
    }

    fn make_mount(vid: &str, name: &str, prefix: &str, key: &str) -> VaultMount {
        VaultMount {
            id: format!("mount_{vid}"),
            shared_vault_id: vid.into(),
            display_name: name.into(),
            link_prefix: prefix.into(),
            data_key_b64: key.into(),
            sync_server_url: None,
            sync_token: None,
            created_at: 1,
            modified_at: 1,
            device_id: "dev-a".into(),
        }
    }

    #[test]
    fn plan_mount_reconcile_detects_new_removed_and_changed_mounts() {
        let m1 = make_mount("v1", "Team", "Team", "k1");
        let m2 = make_mount("v2", "Agents", "Agents", "k2");
        let m3 = make_mount("v3", "Docs", "Docs", "k3");

        let mut current = HashMap::new();
        current.insert(
            "v1".into(),
            OpenMountSnapshot {
                mount: m1.clone(),
                open: true,
            },
        );
        current.insert(
            "v2".into(),
            OpenMountSnapshot {
                mount: m2.clone(),
                open: true,
            },
        );

        let p0 = plan_mount_reconcile(&[m1.clone(), m2.clone()], &current);
        assert!(p0.is_empty());

        let mut m1_renamed = m1.clone();
        m1_renamed.display_name = "Team Renamed".into();
        let p1 = plan_mount_reconcile(&[m1_renamed.clone(), m3.clone()], &current);
        assert_eq!(p1.to_open, vec![m3.clone()]);
        assert_eq!(p1.to_close, vec!["v2".to_string()]);
        assert!(p1.to_update_sync.is_empty());
        assert_eq!(p1.to_update_meta, vec![m1_renamed]);

        let mut m1_sync = m1.clone();
        m1_sync.sync_server_url = Some("https://sync.example.com".into());
        m1_sync.sync_token = Some("tok-1".into());
        let p2 = plan_mount_reconcile(&[m1_sync.clone(), m2.clone()], &current);
        assert!(p2.to_open.is_empty());
        assert!(p2.to_close.is_empty());
        assert_eq!(p2.to_update_sync, vec![m1_sync]);

        current.get_mut("v2").unwrap().open = false;
        let p3 = plan_mount_reconcile(&[m1.clone(), m2.clone()], &current);
        assert_eq!(p3.to_open, vec![m2]);
    }

    #[tokio::test]
    async fn reconcile_opens_new_mount_refreshes_meta_and_closes_removed() {
        let dir = tempfile::tempdir().unwrap();
        let mounts_dir_b = dir.path().join("mounts-b");
        std::fs::create_dir_all(&mounts_dir_b).unwrap();

        let shared_v =
            Vault::create(dir.path().join("shared-a.vault"), "Agents", "pw-12345678").unwrap();
        let shared_id = shared_v.vault_id().to_string();
        let shared_key = crypto::b64(&shared_v.export_data_key());
        std::fs::copy(
            dir.path().join("shared-a.vault"),
            mounts_dir_b.join(format!("{shared_id}.vault")),
        )
        .unwrap();

        let mut primary_a =
            Vault::create(dir.path().join("primary-a.vault"), "Primary", "pw-12345678").unwrap();
        let saved = primary_a
            .save_mount(VaultMount {
                id: VaultMount::new_id(),
                shared_vault_id: shared_id.clone(),
                display_name: "Agents".into(),
                link_prefix: "Agents".into(),
                data_key_b64: shared_key,
                sync_server_url: None,
                sync_token: None,
                created_at: 0,
                modified_at: 0,
                device_id: String::new(),
            })
            .unwrap();

        let mut open_b: HashMap<String, MountedVaultState> = HashMap::new();

        // 1. After sync brings the mount record to Device B, reconcile opens it.
        let current: HashMap<String, OpenMountSnapshot> = open_b
            .iter()
            .map(|(vid, st)| {
                (
                    vid.clone(),
                    OpenMountSnapshot {
                        mount: st.mount.clone(),
                        open: st.vault.is_some(),
                    },
                )
            })
            .collect();
        let plan = plan_mount_reconcile(&primary_a.list_mounts(), &current);
        assert_eq!(plan.to_open.len(), 1);
        for m in plan.to_open {
            let vid = m.shared_vault_id.clone();
            let st = open_single_mount_in_dir(&mounts_dir_b, m).await;
            assert!(st.vault.is_some(), "mount should open: {:?}", st.error);
            open_b.insert(vid, st);
        }
        assert_eq!(open_b.len(), 1);
        assert_eq!(open_b[&shared_id].mount.link_prefix, "Agents");

        // 2. Device A renames the mount prefix; Device B reconciles in place.
        let mut updated = saved.clone();
        updated.link_prefix = "Bots".into();
        primary_a.save_mount(updated).unwrap();
        let current2: HashMap<String, OpenMountSnapshot> = open_b
            .iter()
            .map(|(vid, st)| {
                (
                    vid.clone(),
                    OpenMountSnapshot {
                        mount: st.mount.clone(),
                        open: st.vault.is_some(),
                    },
                )
            })
            .collect();
        let plan2 = plan_mount_reconcile(&primary_a.list_mounts(), &current2);
        assert_eq!(plan2.to_update_meta.len(), 1);
        for m in plan2.to_update_meta {
            let vid = m.shared_vault_id.clone();
            open_b.get_mut(&vid).unwrap().mount = m;
        }
        assert_eq!(open_b[&shared_id].mount.link_prefix, "Bots");

        // 3. Device A unmounts; Device B reconciles and closes it.
        primary_a.delete_mount(&saved.id).unwrap();
        let current3: HashMap<String, OpenMountSnapshot> = open_b
            .iter()
            .map(|(vid, st)| {
                (
                    vid.clone(),
                    OpenMountSnapshot {
                        mount: st.mount.clone(),
                        open: st.vault.is_some(),
                    },
                )
            })
            .collect();
        let plan3 = plan_mount_reconcile(&primary_a.list_mounts(), &current3);
        assert_eq!(plan3.to_close, vec![shared_id.clone()]);
        for vid in plan3.to_close {
            open_b.remove(&vid);
        }
        assert!(open_b.is_empty());
    }
}
