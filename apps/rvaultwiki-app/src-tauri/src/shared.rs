//! Shared member vaults: joining with a `rvault-join:v1:` invite, keeping
//! track of this device's role, and deleting the local member copy when the
//! sync server says access ended (`token_revoked` / `vault_wiped`).
//!
//! Member vaults live in `<app data>/member-vaults/` (private app storage,
//! inside the app container on iPhone). The membership record (role, token id)
//! is stored encrypted inside the vault file, so deleting the file removes it.
//!
//! Offline lease (not enforced): the server defines no lease length, so a
//! member vault is not locked just for being offline. Instead the open vault
//! checks in with `GET /status` on unlock and every 5 minutes, and a member
//! copy is deleted as soon as a check-in reports `token_revoked` /
//! `vault_wiped`. A lease would store the last successful check-in time in the
//! membership record and lock (not delete) the member vault once it is older
//! than the chosen period, until the next successful check-in.

use std::path::{Path, PathBuf};

use rvaultwiki_core::membership::{self, AccessEnd, Membership, StatusCheck, SyncRole};
use rvaultwiki_core::sync;
use rvaultwiki_core::sync::SyncClient;
use rvaultwiki_core::vault::SyncConfig;
use rvaultwiki_core::Vault;
use serde::Serialize;
use tauri::State;
use tauri::{AppHandle, Emitter, Manager};
use zeroize::Zeroizing;

use crate::{
    after_password_unlock, app_data, info, local_vault_with_id, new_vault_path, quick_unlock,
    vault_dir, vaults, AppState, CmdResult, VaultInfo,
};

/// Tauri event: the open member vault was deleted because the server ended
/// access. Payload: [`MemberVaultWiped`].
pub const MEMBER_VAULT_WIPED_EVENT: &str = "member-vault-wiped";
/// Tauri event: this device's role for the open vault changed (learned from
/// `GET /status`). The UI reloads the vault info.
pub const VAULT_ROLE_CHANGED_EVENT: &str = "vault-role-changed";

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct MemberVaultWiped {
    pub vault_name: String,
    /// `token_revoked` or `vault_wiped`.
    pub reason: &'static str,
}

pub const MEMBER_WIPED_MESSAGE: &str =
    "Your access to this shared vault has ended, so it was removed from this device.";

pub const MEMBER_EXPORT_BLOCKED: &str =
    "This is a shared vault you joined as a member. The owner does not allow saving backups or exporting from it.";

/// Error for actions a member vault does not allow.
pub fn ensure_not_member(v: &Vault) -> Result<(), String> {
    if v.is_member_vault() {
        Err(MEMBER_EXPORT_BLOCKED.into())
    } else {
        Ok(())
    }
}

/// Create (private) the member-vault folder.
pub fn member_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = vaults::member_dir(&vault_dir(app)?);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(dir)
}

/// Is `path` inside the private member-vault folder?
fn set_registry_member(app: &AppHandle, path: &Path, member: bool) {
    let key = vaults::key(path);
    let _ = crate::update_registry(app, |r, _| {
        let before = r.entries.get(&key).map(|e| e.member).unwrap_or(false);
        if before != member {
            vaults::set_member(r, &key, member);
        }
    });
}

/// Record the role the server reported for the open vault.
fn store_role(app: &AppHandle, v: &mut Vault, role: Option<SyncRole>, token_id: &str) {
    let Ok(mut m) = v.membership() else {
        return;
    };
    let before = m.clone();
    if role.is_some() {
        m.role = role;
    }
    if !token_id.is_empty() {
        m.token_id = Some(token_id.to_string());
    }
    if m != before {
        if let Err(e) = v.set_membership(&m) {
            eprintln!("could not store the shared-vault role: {e}");
            return;
        }
    }
    set_registry_member(app, v.path(), m.is_member());
    if before.role != m.role {
        let _ = app.emit(VAULT_ROLE_CHANGED_EVENT, m.role.map(SyncRole::as_str));
    }
}

/// What happened when access ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndOutcome {
    /// The open member vault was deleted from this device.
    Wiped,
    /// Not a member vault (owner / unknown role): nothing deleted.
    Kept,
    /// The open vault is no longer the one the signal was about.
    Stale,
}

/// Delete the open vault from this device if (and only if) it is held as a
/// member. Caller must have an explicit `token_revoked` / `vault_wiped`.
async fn wipe_open_member_vault(app: &AppHandle, vault_id: &str, end: AccessEnd) -> EndOutcome {
    let state = app.state::<AppState>();
    let mut g = state.vault.lock().await;
    let Some(v) = g.as_ref() else {
        return EndOutcome::Stale;
    };
    if v.vault_id() != vault_id {
        return EndOutcome::Stale;
    }
    let m = v.membership().unwrap_or_default();
    if !membership::should_wipe_local(&m, Some(end)) {
        return EndOutcome::Kept;
    }
    let path = v.path().to_path_buf();
    let name = v.meta().vault_name.clone();
    let id = v.vault_id().to_string();
    state.live.stop();
    if let Ok(dir) = app_data(app) {
        if let Err(e) = quick_unlock::clear_all(&dir, &id) {
            eprintln!("member wipe: could not clear Quick Unlock data: {e}");
        }
    }
    // Close SQLite before deleting the file.
    drop(g.take());
    state.with_secret_auth(crate::SecretAuth::clear);
    if let Ok(mut d) = state.unlocked_on.lock() {
        *d = None;
    }
    if let Err(e) = Vault::delete_closed_vault_file(&path) {
        eprintln!("member wipe: could not delete the vault file: {e}");
    }
    let key = vaults::key(&path);
    let _ = crate::update_registry(app, |r, _| vaults::forget_deleted(r, &key));
    drop(g);
    let _ = app.emit(
        MEMBER_VAULT_WIPED_EVENT,
        MemberVaultWiped {
            vault_name: name,
            reason: end.as_str(),
        },
    );
    EndOutcome::Wiped
}

/// The server (HTTP error or SSE event) said access ended for `vault_id`.
/// Deletes the local copy only if it is a member vault.
pub async fn handle_access_end(app: &AppHandle, vault_id: &str, end: AccessEnd) -> EndOutcome {
    wipe_open_member_vault(app, vault_id, end).await
}

/// If `err` is an access-ending sync error for the open vault, apply the wipe
/// rule. Returns `true` when the local member vault was deleted.
pub async fn handle_sync_error(
    app: &AppHandle,
    vault_id: &str,
    err: &rvaultwiki_core::Error,
) -> bool {
    match membership::access_end_of(err) {
        Some(end) => handle_access_end(app, vault_id, end).await == EndOutcome::Wiped,
        None => false,
    }
}

/// Check in with `GET /v1/vaults/{id}/status` for the open vault: learn the
/// role, and delete a member copy if the server says access ended. Network
/// errors, 401 and other failures change nothing.
pub async fn check_status(app: &AppHandle) {
    let state = app.state::<AppState>();
    let target = {
        let g = state.vault.lock().await;
        g.as_ref().and_then(|v| {
            let cfg = v.sync_config().ok().flatten()?;
            Some((v.vault_id().to_string(), cfg))
        })
    };
    if let Some((vault_id, cfg)) = target {
        if let Ok(client) = SyncClient::from_config(&cfg) {
            match client.vault_status(&vault_id).await {
                Ok(StatusCheck::Active(s)) => {
                    let mut g = state.vault.lock().await;
                    if let Some(v) = g.as_mut() {
                        if v.vault_id() == vault_id {
                            store_role(app, v, SyncRole::parse(&s.role), &s.token_id);
                            if SyncRole::parse(&s.role) == Some(SyncRole::Member) {
                                let _ = v.set_member_label(&s.label);
                            }
                        }
                    }
                }
                Ok(StatusCheck::Ended(end)) => {
                    handle_access_end(app, &vault_id, end).await;
                }
                Ok(StatusCheck::Unsupported) | Err(_) => {}
            }
        }
    }
    crate::mounts::check_mounted_statuses(app).await;
}

/// How often the open vault checks in with `GET /status`.
const STATUS_INTERVAL: std::time::Duration = std::time::Duration::from_secs(300);

/// Background check-ins for the open vault, independent of the live-sync
/// stream (which may be unsupported, parked or waiting in backoff). Runs until
/// the vault locks or is replaced; stopped through [`StatusChecks::stop`].
#[derive(Default)]
pub struct StatusChecks {
    task: std::sync::Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
}

impl StatusChecks {
    pub fn stop(&self) {
        if let Some(h) = self.task.lock().ok().and_then(|mut t| t.take()) {
            h.abort();
        }
    }

    fn install(&self, h: tauri::async_runtime::JoinHandle<()>) {
        if let Ok(mut t) = self.task.lock() {
            if let Some(old) = t.replace(h) {
                old.abort();
            }
        }
    }
}

/// (Re)start periodic status check-ins for the vault that is open now.
pub async fn restart_status_checks(app: &AppHandle) {
    let state = app.state::<AppState>();
    state.status.stop();
    let primary_syncs = {
        let g = state.vault.lock().await;
        g.as_ref()
            .is_some_and(|v| v.sync_config().ok().flatten().is_some())
    };
    let syncs = primary_syncs || crate::mounts::any_mounted_has_sync(&state).await;
    if !syncs {
        return;
    }
    let app2 = app.clone();
    let h = tauri::async_runtime::spawn(async move {
        loop {
            check_status(&app2).await;
            let st = app2.state::<AppState>();
            if st.vault.lock().await.is_none() {
                return;
            }
            tokio::time::sleep(STATUS_INTERVAL).await;
        }
    });
    state.status.install(h);
}

// ------------------------------------------------------------------ commands

/// Join a shared vault as a member with a `rvault-join:v1:` invite.
///
/// The invite is redeemed for a member token, then the encrypted vault is
/// downloaded like any synced vault and stored in the private member folder.
#[tauri::command]
pub(crate) async fn join_member_invite(
    app: AppHandle,
    state: State<'_, AppState>,
    server_url: String,
    code: String,
    password: String,
    name: String,
) -> CmdResult<VaultInfo> {
    let code = Zeroizing::new(code);
    let password = Zeroizing::new(password);
    if password.is_empty() {
        return Err("Type the master password of the shared vault.".into());
    }
    let server_url = server_url.trim().trim_end_matches('/').to_string();
    let redeemed = membership::redeem_member_invite(&server_url, &code, None)
        .await
        .map_err(crate::friendly)?;
    let vault_id = redeemed.vault_id.trim().to_string();
    if !rvaultwiki_core::sync::valid_vault_id(&vault_id) {
        return Err("The server returned an invalid vault ID for this invite.".into());
    }
    let dir = vault_dir(&app)?;
    if local_vault_with_id(&dir, &vault_id).is_some() {
        return Err(
            "This vault is already on this device — pick it from the vault list and unlock it."
                .into(),
        );
    }
    let role = SyncRole::parse(&redeemed.role).unwrap_or(SyncRole::Member);
    let mdir = if role == SyncRole::Member {
        member_dir(&app)?
    } else {
        dir
    };
    let name = if name.trim().is_empty() {
        "Shared Vault"
    } else {
        name.trim()
    };
    let path = new_vault_path(&mdir, name);
    let cfg = SyncConfig {
        server_url,
        token: redeemed.token.clone(),
    };
    state.lock_all().await;
    match sync::join_vault(&path, &vault_id, &password, &cfg).await {
        Ok((mut v, _report)) => {
            v.ensure_default_page().map_err(crate::friendly)?;
            let m = Membership {
                role: Some(role),
                token_id: (!redeemed.token_id.is_empty()).then(|| redeemed.token_id.clone()),
                joined_by_invite: true,
            };
            v.set_membership(&m).map_err(crate::friendly)?;
            set_registry_member(&app, v.path(), m.is_member());
            if m.is_member() {
                let _ = v.set_member_label(&redeemed.label);
            }
            let i = info(&v);
            state.set_vault(v).await;
            after_password_unlock(&app, &state).await;
            Ok(i)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&path);
            Err(crate::friendly(e))
        }
    }
}

/// `true` for a `rvault-join:v1:` member invite (used by the UI to pick the
/// shared-vault join form).
#[tauri::command]
pub(crate) fn is_member_invite(code: String) -> bool {
    membership::looks_like_member_invite(&code)
}

/// Owner view of a shared vault's members.
#[derive(Serialize)]
pub(crate) struct SharedMembers {
    invites: Vec<rvaultwiki_core::sync::MemberInviteMeta>,
    tokens: Vec<rvaultwiki_core::sync::MemberTokenMeta>,
}

async fn owner_client(state: &AppState) -> CmdResult<(String, SyncClient)> {
    let g = state.vault.lock().await;
    let v = g.as_ref().ok_or("Vault is locked")?;
    if v.is_member_vault() {
        return Err("Only the vault owner can manage members.".into());
    }
    let cfg = v
        .sync_config()
        .map_err(crate::friendly)?
        .ok_or("Sync is not set up for this vault yet")?;
    Ok((
        v.vault_id().to_string(),
        SyncClient::from_config(&cfg).map_err(crate::friendly)?,
    ))
}

#[tauri::command]
pub(crate) async fn create_member_invite(
    state: State<'_, AppState>,
    label: Option<String>,
) -> CmdResult<rvaultwiki_core::sync::MemberInvite> {
    let (id, client) = owner_client(&state).await?;
    client
        .create_member_invite(&id, label.as_deref())
        .await
        .map_err(crate::friendly)
}

#[tauri::command]
pub(crate) async fn list_shared_members(state: State<'_, AppState>) -> CmdResult<SharedMembers> {
    let (id, client) = owner_client(&state).await?;
    let invites = client
        .list_member_invites(&id)
        .await
        .map_err(crate::friendly)?;
    let tokens = client
        .list_member_tokens(&id)
        .await
        .map_err(crate::friendly)?;
    Ok(SharedMembers { invites, tokens })
}

#[tauri::command]
pub(crate) async fn revoke_member_invite(
    state: State<'_, AppState>,
    invite_id: String,
) -> CmdResult<()> {
    let (id, client) = owner_client(&state).await?;
    client
        .revoke_member_invite(&id, invite_id.trim())
        .await
        .map_err(crate::friendly)
}

#[tauri::command]
pub(crate) async fn revoke_member_token(
    state: State<'_, AppState>,
    token_id: String,
) -> CmdResult<()> {
    let (id, client) = owner_client(&state).await?;
    client
        .revoke_member_token(&id, token_id.trim())
        .await
        .map_err(crate::friendly)
}

/// Check in now (e.g. when the app comes to the foreground). Never fails.
#[tauri::command]
pub(crate) async fn check_shared_status(app: AppHandle) -> CmdResult<()> {
    check_status(&app).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rvaultwiki_core::membership::Membership;

    #[test]
    fn member_vaults_cannot_back_up_or_export_but_owners_can() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::create(dir.path().join("m.vault"), "M", "pw-12345678").unwrap();
        // Unknown role / owner: allowed.
        assert!(ensure_not_member(&v).is_ok());
        v.set_membership(&Membership {
            role: Some(SyncRole::Owner),
            ..Default::default()
        })
        .unwrap();
        assert!(ensure_not_member(&v).is_ok());
        // Member: blocked with a clear message.
        v.set_membership(&Membership {
            role: Some(SyncRole::Member),
            joined_by_invite: true,
            ..Default::default()
        })
        .unwrap();
        let err = ensure_not_member(&v).unwrap_err();
        assert_eq!(err, MEMBER_EXPORT_BLOCKED);
        assert!(err.contains("member"));
    }

    #[test]
    fn member_folder_is_private_app_storage_next_to_the_vault_folder() {
        let data = Path::new("/app-data");
        let vaults_dir = data.join("vaults");
        assert_eq!(vaults::member_dir(&vaults_dir), data.join("member-vaults"));
        assert!(vaults::in_member_folder(
            &vaults_dir,
            &data.join("member-vaults").join("Shared.vault")
        ));
        assert!(!vaults::in_member_folder(
            &vaults_dir,
            &vaults_dir.join("Mine.vault")
        ));
    }
}
