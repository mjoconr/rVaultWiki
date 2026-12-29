//! Synced vault directory (`vdir_<vault_id>` records inside a primary vault).
//!
//! Each primary (non-member) vault maintains an encrypted directory of vaults
//! the owner uses across their devices. Syncing the primary vault carries those
//! entries encrypted (zero-knowledge to the sync server) to other devices.
//!
//! Standalone directory entries NEVER store a vault's data key — adding a
//! discovered vault on another device still requires its master password once.
//! Removing a directory entry only tombstones the `vdir_<vault_id>` record and
//! never deletes any local `.vault` file.

use std::collections::HashMap;

use rvaultwiki_core::membership::{Membership, SyncRole};
use rvaultwiki_core::model::VaultDirectoryEntry;
use rvaultwiki_core::sync::{self};
use rvaultwiki_core::vault::SyncConfig;
use rvaultwiki_core::Vault;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use zeroize::{Zeroize, Zeroizing};

use crate::{
    after_password_unlock, friendly, info, join_remote, local_vault_with_id, new_vault_path,
    update_registry, vault_dir, vaults, AppState, CmdResult, VaultInfo,
};

pub const VAULT_DIRECTORY_UPDATED_EVENT: &str = "vault-directory-updated";

/// Friendly label for the current device kind, shown for local-only vaults.
pub fn device_label() -> &'static str {
    if cfg!(target_os = "ios") {
        "iPhone"
    } else if cfg!(target_os = "macos") {
        "Mac"
    } else if cfg!(target_os = "windows") {
        "Windows"
    } else if cfg!(target_os = "linux") {
        "Linux"
    } else {
        "Other device"
    }
}

/// Frontend-safe view of a vault discovered from another device's synced
/// primary vault directory. Never includes `sync_token` or any key material.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AvailableVaultView {
    pub vault_id: String,
    pub name: String,
    /// `"owner"` or `"member"`.
    pub role: String,
    /// `true` if the entry has sync server + token configured.
    pub synced: bool,
    /// `true` if the app holds the entry's sync token in memory right now and
    /// can add/download it immediately.
    pub can_add: bool,
    /// `true` if this vault is also mounted inside the primary vault.
    pub mounted: bool,
    /// For local-only vaults: `"<device> only (not synced)"`.
    pub local_only_label: Option<String>,
    /// Name of the primary vault whose directory reported this vault.
    pub source_primary_name: String,
    pub updated_at: i64,
}

#[derive(Clone)]
struct LiveDirectoryEntry {
    entry: VaultDirectoryEntry,
    primary_vault_id: String,
    primary_vault_name: String,
}

impl Drop for LiveDirectoryEntry {
    fn drop(&mut self) {
        self.entry.zeroize();
    }
}

#[derive(Clone)]
enum PendingUpdate {
    Upsert(VaultDirectoryEntry),
    Delete(String),
}

impl Drop for PendingUpdate {
    fn drop(&mut self) {
        if let PendingUpdate::Upsert(e) = self {
            e.zeroize();
        }
    }
}

/// In-memory cache of directory entries loaded from unlocked primary vaults
/// plus pending updates recorded while another vault was open.
#[derive(Default)]
pub struct DirectoryCache {
    live_entries: HashMap<String, LiveDirectoryEntry>,
    pending: HashMap<String, PendingUpdate>,
}

/// Compute the list of vaults available on other devices by diffing a primary
/// vault's directory entries against this device's local vault list.
pub fn diff_directory(
    entries: &[VaultDirectoryEntry],
    local_vaults: &[vaults::KnownVault],
    primary_vault_id: &str,
    primary_vault_name: &str,
    has_live_tokens: bool,
) -> Vec<AvailableVaultView> {
    let mut out = Vec::new();
    for entry in entries {
        if entry.vault_id == primary_vault_id {
            continue;
        }
        let present_locally = local_vaults
            .iter()
            .any(|v| v.vault_id.as_deref() == Some(entry.vault_id.as_str()));
        if present_locally {
            continue;
        }
        let synced = entry.has_sync();
        let local_only_label = if synced {
            None
        } else {
            let dev = entry
                .source_device_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Other device");
            Some(format!("{dev} only (not synced)"))
        };
        out.push(AvailableVaultView {
            vault_id: entry.vault_id.clone(),
            name: entry.name.clone(),
            role: entry.role.clone(),
            synced,
            can_add: synced && has_live_tokens,
            mounted: entry.mounted,
            local_only_label,
            source_primary_name: primary_vault_name.to_string(),
            updated_at: entry.updated_at,
        });
    }
    out.sort_by(|a, b| {
        b.synced
            .cmp(&a.synced)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.vault_id.cmp(&b.vault_id))
    });
    out
}

/// Build a directory entry snapshot from an open vault. Never includes any data key.
pub fn entry_from_open_vault(v: &Vault, mounted: bool) -> VaultDirectoryEntry {
    let role = match v.membership().ok().and_then(|m| m.role) {
        Some(SyncRole::Member) => "member",
        _ => "owner",
    };
    let (sync_server_url, sync_token) = match v.sync_config().ok().flatten() {
        Some(cfg) => (Some(cfg.server_url), Some(cfg.token)),
        None => (None, None),
    };
    VaultDirectoryEntry {
        id: VaultDirectoryEntry::record_id(v.vault_id()),
        vault_id: v.vault_id().to_string(),
        name: v.meta().vault_name.clone(),
        role: role.to_string(),
        sync_server_url,
        sync_token,
        mounted,
        source_device_name: Some(device_label().to_string()),
        updated_at: 0,
        device_id: String::new(),
    }
}

/// Record a vault being removed from the list: removes its `vdir_<vault_id>`
/// entry from the primary vault (or queues deletion for next primary unlock).
/// Never deletes any local `.vault` file.
pub async fn record_removed(app: &AppHandle, state: &AppState, vault_id: &str) {
    if !sync::valid_vault_id(vault_id) {
        return;
    }
    let deleted_directly = {
        let mut guard = state.vault.lock().await;
        match guard.as_mut() {
            Some(v) if !v.is_member_vault() && v.vault_id() != vault_id => {
                v.delete_vault_directory_entry(vault_id).is_ok()
            }
            _ => false,
        }
    };
    if deleted_directly {
        refresh_from_primary(app, state).await;
    } else {
        let mut cache = state.directory.lock().await;
        cache.pending.insert(
            vault_id.to_string(),
            PendingUpdate::Delete(vault_id.to_string()),
        );
    }
}

/// Record the currently unlocked vault in the pending directory queue (e.g.
/// after creating, joining, connecting to sync, or renaming it).
pub async fn record_current_vault(app: &AppHandle, state: &AppState) {
    let snapshot = {
        let guard = state.vault.lock().await;
        guard.as_ref().map(|v| entry_from_open_vault(v, false))
    };
    if let Some(entry) = snapshot {
        let mut cache = state.directory.lock().await;
        cache
            .pending
            .insert(entry.vault_id.clone(), PendingUpdate::Upsert(entry));
    }
    refresh_from_primary(app, state).await;
}

/// Record a vault being renamed from the Manage Vaults list.
pub async fn record_rename(app: &AppHandle, state: &AppState, vault_id: &str, new_name: &str) {
    let new_name = new_name.trim();
    if new_name.is_empty() || !sync::valid_vault_id(vault_id) {
        return;
    }
    let updated = {
        let mut guard = state.vault.lock().await;
        match guard.as_mut() {
            Some(v) if !v.is_member_vault() && v.vault_id() != vault_id => {
                if let Some(existing) = v.get_vault_directory_entry(vault_id).cloned() {
                    let mut next = existing;
                    next.name = new_name.to_string();
                    v.save_vault_directory_entry(next).is_ok()
                } else {
                    false
                }
            }
            _ => false,
        }
    };
    if updated {
        refresh_from_primary(app, state).await;
    }
}

/// Flush pending directory updates into the currently unlocked primary vault,
/// ensure current mounts and local-only vaults are represented, refresh the
/// in-memory cache and non-secret `vaults.json` summary, and emit an event.
pub async fn refresh_from_primary(app: &AppHandle, state: &AppState) {
    let local_vaults =
        update_registry(app, |r, dir| vaults::list(r, dir, true)).unwrap_or_default();

    let pending_items: Vec<PendingUpdate> = {
        let mut cache = state.directory.lock().await;
        cache.pending.drain().map(|(_, u)| u).collect()
    };

    let primary_snapshot: Option<(String, String, Vec<VaultDirectoryEntry>)> = {
        let mut guard = state.vault.lock().await;
        match guard.as_mut() {
            Some(v) if !v.is_member_vault() => {
                let primary_id = v.vault_id().to_string();

                // 1. Flush pending updates from vaults created/joined/synced earlier in this session.
                for item in &pending_items {
                    match item {
                        PendingUpdate::Upsert(e) if e.vault_id != primary_id => {
                            let _ = v.save_vault_directory_entry(e.clone());
                        }
                        PendingUpdate::Delete(vid) if vid != &primary_id => {
                            let _ = v.delete_vault_directory_entry(vid);
                        }
                        _ => {}
                    }
                }

                // 2. Ensure mounted shared vaults are reflected in this primary vault's directory.
                let mounts = v.list_mounts();
                for m in mounts {
                    let existing = v.get_vault_directory_entry(&m.shared_vault_id).cloned();
                    let needs_save = match existing.as_ref() {
                        None => true,
                        Some(ex) => {
                            !ex.mounted
                                || ex.name != m.display_name
                                || ex.sync_server_url != m.sync_server_url
                                || ex.sync_token != m.sync_token
                        }
                    };
                    if needs_save {
                        let role = existing
                            .as_ref()
                            .map(|e| e.role.clone())
                            .unwrap_or_else(|| "owner".into());
                        let _ = v.save_vault_directory_entry(VaultDirectoryEntry {
                            id: VaultDirectoryEntry::record_id(&m.shared_vault_id),
                            vault_id: m.shared_vault_id.clone(),
                            name: m.display_name.clone(),
                            role,
                            sync_server_url: m.sync_server_url.clone(),
                            sync_token: m.sync_token.clone(),
                            mounted: true,
                            source_device_name: Some(device_label().to_string()),
                            updated_at: 0,
                            device_id: String::new(),
                        });
                    }
                }

                // 3. Record any visible local-only vaults on this device that have a vault_id
                //    and are not yet in the directory (never overwriting synced entries).
                for lv in &local_vaults {
                    if lv.hidden {
                        continue;
                    }
                    let Some(ref vid) = lv.vault_id else {
                        continue;
                    };
                    if vid == &primary_id || !sync::valid_vault_id(vid) {
                        continue;
                    }
                    if v.get_vault_directory_entry(vid).is_none() {
                        let _ = v.save_vault_directory_entry(VaultDirectoryEntry {
                            id: VaultDirectoryEntry::record_id(vid),
                            vault_id: vid.clone(),
                            name: lv.label.clone(),
                            role: if lv.member { "member" } else { "owner" }.into(),
                            sync_server_url: None,
                            sync_token: None,
                            mounted: false,
                            source_device_name: Some(device_label().to_string()),
                            updated_at: 0,
                            device_id: String::new(),
                        });
                    }
                }

                Some((
                    primary_id,
                    v.meta().vault_name.clone(),
                    v.list_vault_directory(),
                ))
            }
            _ => {
                // Put pending updates back so they flush once a primary vault is unlocked.
                if !pending_items.is_empty() {
                    let mut cache = state.directory.lock().await;
                    for item in pending_items {
                        let key = match &item {
                            PendingUpdate::Upsert(e) => e.vault_id.clone(),
                            PendingUpdate::Delete(vid) => vid.clone(),
                        };
                        cache.pending.entry(key).or_insert(item);
                    }
                }
                None
            }
        }
    };

    if let Some((primary_id, primary_name, entries)) = primary_snapshot {
        let diff = diff_directory(&entries, &local_vaults, &primary_id, &primary_name, true);
        {
            let mut cache = state.directory.lock().await;
            // Replace entries belonging to this primary vault while keeping any from other primaries.
            cache
                .live_entries
                .retain(|_, v| v.primary_vault_id != primary_id);
            for e in entries {
                cache.live_entries.insert(
                    e.vault_id.clone(),
                    LiveDirectoryEntry {
                        entry: e,
                        primary_vault_id: primary_id.clone(),
                        primary_vault_name: primary_name.clone(),
                    },
                );
            }
        }
        // Persist non-secret display summaries in vaults.json for cold-start Lock Screen visibility.
        let summaries: Vec<vaults::DiscoveredVault> = diff
            .iter()
            .map(|a| vaults::DiscoveredVault {
                vault_id: a.vault_id.clone(),
                name: a.name.clone(),
                role: a.role.clone(),
                synced: a.synced,
                mounted: a.mounted,
                local_only_label: a.local_only_label.clone(),
                source_primary_name: a.source_primary_name.clone(),
                updated_at: a.updated_at,
            })
            .collect();
        let _ = update_registry(app, |r, _| {
            r.discovered = summaries;
        });
        let _ = app.emit(VAULT_DIRECTORY_UPDATED_EVENT, ());
    }
}

/// List vaults available on other devices (diffed against this device's local vaults).
#[tauri::command]
pub async fn available_vaults(
    app: AppHandle,
    state: State<'_, AppState>,
) -> CmdResult<Vec<AvailableVaultView>> {
    let (local_vaults, persisted) = update_registry(&app, |r, dir| {
        (vaults::list(r, dir, true), r.discovered.clone())
    })?;

    let cache = state.directory.lock().await;
    if !cache.live_entries.is_empty() {
        let mut out = Vec::new();
        for live in cache.live_entries.values() {
            let mut part = diff_directory(
                std::slice::from_ref(&live.entry),
                &local_vaults,
                &live.primary_vault_id,
                &live.primary_vault_name,
                true,
            );
            out.append(&mut part);
        }
        out.sort_by(|a, b| {
            b.synced
                .cmp(&a.synced)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.vault_id.cmp(&b.vault_id))
        });
        return Ok(out);
    }
    drop(cache);

    // Cold-start fallback (no primary vault unlocked yet in this session):
    // show persisted non-secret summaries with can_add = false until primary is unlocked.
    let mut out: Vec<AvailableVaultView> = persisted
        .into_iter()
        .filter(|d| {
            !local_vaults
                .iter()
                .any(|v| v.vault_id.as_deref() == Some(d.vault_id.as_str()))
        })
        .map(|d| AvailableVaultView {
            vault_id: d.vault_id,
            name: d.name,
            role: d.role,
            synced: d.synced,
            can_add: false,
            mounted: d.mounted,
            local_only_label: d.local_only_label,
            source_primary_name: d.source_primary_name,
            updated_at: d.updated_at,
        })
        .collect();
    out.sort_by(|a, b| {
        b.synced
            .cmp(&a.synced)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.vault_id.cmp(&b.vault_id))
    });
    Ok(out)
}

/// Download and unlock a discovered synced vault from the directory by asking
/// for its master password once (same flow as pairing; no data key is stored in
/// standalone directory entries). Preserves member/owner revoke rules.
#[tauri::command]
pub async fn add_available_vault(
    app: AppHandle,
    state: State<'_, AppState>,
    vault_id: String,
    password: String,
) -> CmdResult<VaultInfo> {
    let vault_id = vault_id.trim().to_string();
    let entry = {
        let cache = state.directory.lock().await;
        cache
            .live_entries
            .get(&vault_id)
            .map(|l| l.entry.clone())
            .ok_or_else(|| {
                "Unlock your primary vault first so its encrypted directory can be read."
                    .to_string()
            })?
    };

    let (server_url, token) = match (
        entry.sync_server_url.as_deref(),
        entry.sync_token.as_deref(),
    ) {
        (Some(u), Some(t)) if !u.trim().is_empty() && !t.trim().is_empty() => (
            u.trim().trim_end_matches('/').to_string(),
            t.trim().to_string(),
        ),
        _ => {
            return Err(
                "This vault is local-only on another device and has not been connected to sync."
                    .into(),
            );
        }
    };

    let cfg = SyncConfig { server_url, token };
    let password = Zeroizing::new(password);

    if entry.role == "member" {
        let dir = vault_dir(&app)?;
        if local_vault_with_id(&dir, &vault_id).is_some() {
            return Err(
                "This vault is already on this device — pick it from the vault list and unlock it."
                    .into(),
            );
        }
        let mdir = vaults::member_dir(&dir);
        std::fs::create_dir_all(&mdir).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&mdir, std::fs::Permissions::from_mode(0o700));
        }
        let path = new_vault_path(&mdir, &entry.name);
        state.lock_all().await;
        match sync::join_vault(&path, &vault_id, &password, &cfg).await {
            Ok((mut v, _report)) => {
                // Record confirmed member role so revocation / wipe rules apply cleanly.
                let mem = Membership {
                    role: Some(SyncRole::Member),
                    joined_by_invite: true,
                    ..Default::default()
                };
                let _ = v.set_membership(&mem);
                v.ensure_default_page().map_err(friendly)?;
                let key = vaults::key(&path);
                let _ = update_registry(&app, |r, _| {
                    let e = r.entries.entry(key).or_default();
                    e.vault_id = Some(vault_id.clone());
                    e.name = Some(v.meta().vault_name.clone());
                    e.member = true;
                });
                let i = info(&v);
                state.set_vault(v).await;
                after_password_unlock(&app, &state).await;
                Ok(i)
            }
            Err(e) => {
                let _ = std::fs::remove_file(&path);
                Err(friendly(e))
            }
        }
    } else {
        join_remote(&app, &state, cfg, &vault_id, password, &entry.name).await
    }
}

/// Remove a vault directory entry (`vdir_<vault_id>`) from the currently
/// unlocked primary vault. Never deletes any local `.vault` file.
#[tauri::command]
pub async fn remove_directory_entry(
    app: AppHandle,
    state: State<'_, AppState>,
    vault_id: String,
) -> CmdResult<()> {
    state.touch();
    let vid = vault_id.trim().to_string();
    {
        let mut guard = state.vault.lock().await;
        let primary = guard.as_mut().ok_or("Vault is locked")?;
        primary
            .delete_vault_directory_entry(&vid)
            .map_err(friendly)?;
    }
    refresh_from_primary(&app, &state).await;
    Ok(())
}

/// Helper invoked on startup/unlock from `AppState::set_vault`.
pub async fn on_vault_unlocked(app: &AppHandle) {
    let state = app.state::<AppState>();
    refresh_from_primary(app, &state).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_entry(
        vid: &str,
        name: &str,
        role: &str,
        synced: bool,
        mounted: bool,
        dev: Option<&str>,
    ) -> VaultDirectoryEntry {
        VaultDirectoryEntry {
            id: VaultDirectoryEntry::record_id(vid),
            vault_id: vid.into(),
            name: name.into(),
            role: role.into(),
            sync_server_url: synced.then(|| "https://sync.example.com".into()),
            sync_token: synced.then(|| "tok-123".into()),
            mounted,
            source_device_name: dev.map(str::to_string),
            updated_at: 100,
            device_id: "dev-a".into(),
        }
    }

    fn make_local(vid: &str, label: &str) -> vaults::KnownVault {
        vaults::KnownVault {
            path: format!("/tmp/{label}.vault"),
            file_name: format!("{label}.vault"),
            label: label.into(),
            vault_id: Some(vid.into()),
            last_opened: Some(1),
            external: false,
            hidden: false,
            member: false,
        }
    }

    #[test]
    fn diff_directory_filters_local_and_primary_and_marks_local_only() {
        let entries = vec![
            make_entry("v-primary", "Primary", "owner", true, false, Some("Mac")),
            make_entry("v-local", "Already Here", "owner", true, false, Some("Mac")),
            make_entry("v-synced", "Work Wiki", "owner", true, false, Some("Mac")),
            make_entry("v-mac-only", "Scratch", "owner", false, false, Some("Mac")),
        ];
        let locals = vec![make_local("v-local", "Already Here")];

        let diff = diff_directory(&entries, &locals, "v-primary", "Primary", true);
        assert_eq!(diff.len(), 2);

        // Synced entries sort first and can be added.
        assert_eq!(diff[0].vault_id, "v-synced");
        assert!(diff[0].synced);
        assert!(diff[0].can_add);
        assert_eq!(diff[0].local_only_label, None);

        // Local-only entries have no Add action and show "<device> only (not synced)".
        assert_eq!(diff[1].vault_id, "v-mac-only");
        assert!(!diff[1].synced);
        assert!(!diff[1].can_add);
        assert_eq!(
            diff[1].local_only_label.as_deref(),
            Some("Mac only (not synced)")
        );
    }

    #[test]
    fn diff_directory_preserves_member_role_and_mounted_flag() {
        let entries = vec![make_entry(
            "v-shared",
            "Team Vault",
            "member",
            true,
            true,
            Some("Mac"),
        )];
        let diff = diff_directory(&entries, &[], "v-primary", "Primary", true);
        assert_eq!(diff.len(), 1);
        assert_eq!(diff[0].role, "member");
        assert!(diff[0].mounted);
        assert!(diff[0].can_add);

        // Cold-start without live tokens sets can_add = false.
        let cold = diff_directory(&entries, &[], "v-primary", "Primary", false);
        assert!(!cold[0].can_add);
    }

    #[test]
    fn removing_directory_entry_never_deletes_local_vault_file() {
        let dir = tempfile::tempdir().unwrap();
        let primary_path = dir.path().join("primary.vault");
        let other_path = dir.path().join("other.vault");
        let mut primary = Vault::create(&primary_path, "Primary", "pw-12345678").unwrap();
        let other = Vault::create(&other_path, "Other", "pw-12345678").unwrap();
        let other_id = other.vault_id().to_string();

        primary
            .save_vault_directory_entry(make_entry(
                &other_id,
                "Other",
                "owner",
                false,
                false,
                Some("Mac"),
            ))
            .unwrap();
        primary.delete_vault_directory_entry(&other_id).unwrap();

        assert!(primary.list_vault_directory().is_empty());
        assert!(
            other_path.exists(),
            "local vault file must never be deleted"
        );
    }
}
