//! Shared member vaults on the rVaultSync server (shared-vault provisioning,
//! owner/member roles, remote wipe and token revocation).
//!
//! * A vault owner mints one-time member invites (`rvault-join:v1:` + 64 hex
//!   characters). The invitee redeems one at `POST /v1/invites/redeem` and gets
//!   a **member** sync token for that vault. The invite carries no server
//!   address, so the member also needs the server URL.
//! * `GET /v1/vaults/{id}/status` reports whether this token is `owner` or
//!   `member` while the vault is active.
//! * A revoked token gets **403** `{"error":"token_revoked"}`; any token that
//!   belonged to a vault the owner wiped gets **410** `{"error":"vault_wiped"}`.
//!   The live event stream sends `event: token_revoked` / `event: vault_wiped`.
//!   Unknown tokens stay **401** `unauthorized`.
//!
//! Client rule: only an explicit `token_revoked` / `vault_wiped` signal *for a
//! vault this device joined as a member* deletes the local copy. A 401, a plain
//! 403, network errors, timeouts and every other failure never do.

use serde::{Deserialize, Serialize};

use crate::sse::SyncEvent;
use crate::sync::{SyncClient, MEMBER_INVITE_PREFIX};
use crate::vault::Vault;
use crate::{Error, Result};

const MEMBERSHIP_AAD_ID: &str = "__membership__";

/// This device's role on the sync server for one vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SyncRole {
    Owner,
    Member,
}

impl SyncRole {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "owner" => Some(Self::Owner),
            "member" => Some(Self::Member),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Member => "member",
        }
    }
}

/// What this device remembers about its membership of a shared vault. Stored
/// encrypted inside the local vault file only (never synced), so it disappears
/// together with the file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Membership {
    /// `None` until the server has told us (vaults joined before roles existed
    /// learn it from `GET /status`).
    pub role: Option<SyncRole>,
    pub token_id: Option<String>,
    /// Joined on this device by redeeming a `rvault-join:v1:` member invite.
    pub joined_by_invite: bool,
}

impl Membership {
    /// A member (non-owner) shared vault: export, backup and save-a-copy are off.
    pub fn is_member(&self) -> bool {
        self.role == Some(SyncRole::Member)
    }
}

impl Vault {
    pub fn membership(&self) -> Result<Membership> {
        Ok(self
            .get_local_encrypted("membership", MEMBERSHIP_AAD_ID)?
            .unwrap_or_default())
    }

    pub fn set_membership(&mut self, m: &Membership) -> Result<()> {
        self.set_local_encrypted("membership", MEMBERSHIP_AAD_ID, m)
    }

    /// Remember the name the server reports for this device's membership.
    pub fn set_member_label(&mut self, label: &str) -> Result<()> {
        let label = label.trim();
        if label.is_empty() {
            return Ok(());
        }
        let current: Option<String> =
            self.get_local_encrypted("member_label", "__member_label__")?;
        if current.as_deref() == Some(label) {
            return Ok(());
        }
        self.set_local_encrypted("member_label", "__member_label__", &label.to_string())
    }

    /// Author recorded for outline edits made in the app on this device.
    pub fn outline_author(&self) -> String {
        if self.is_member_vault() {
            let label: Option<String> = self
                .get_local_encrypted("member_label", "__member_label__")
                .ok()
                .flatten();
            if let Some(label) = label.filter(|l| !l.trim().is_empty()) {
                return label.trim().to_string();
            }
        }
        "Owner".to_string()
    }

    /// `true` when this device holds the vault as a shared-vault member.
    pub fn is_member_vault(&self) -> bool {
        self.membership().map(|m| m.is_member()).unwrap_or(false)
    }
}

/// Why the server says this device may no longer keep a shared vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessEnd {
    TokenRevoked,
    VaultWiped,
}

impl AccessEnd {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TokenRevoked => "token_revoked",
            Self::VaultWiped => "vault_wiped",
        }
    }
}

/// Classify an HTTP error response. Only **403** with `error` exactly
/// `"token_revoked"` and **410** with `error` exactly `"vault_wiped"` end
/// access; 401, other 403s (e.g. `"forbidden"`), 404, 5xx, … do not.
pub fn access_end_from_http(status: u16, body: &str) -> Option<AccessEnd> {
    #[derive(Deserialize)]
    struct Body {
        #[serde(default)]
        error: String,
    }
    let error = serde_json::from_str::<Body>(body.trim())
        .map(|b| b.error)
        .unwrap_or_default();
    match (status, error.as_str()) {
        (403, "token_revoked") => Some(AccessEnd::TokenRevoked),
        (410, "vault_wiped") => Some(AccessEnd::VaultWiped),
        _ => None,
    }
}

/// Classify a live-stream event.
pub fn access_end_from_event(ev: &SyncEvent) -> Option<AccessEnd> {
    match ev {
        SyncEvent::TokenRevoked => Some(AccessEnd::TokenRevoked),
        SyncEvent::VaultWiped => Some(AccessEnd::VaultWiped),
        _ => None,
    }
}

/// The access-ending signal carried by an error, if any.
pub fn access_end_of(err: &Error) -> Option<AccessEnd> {
    match err {
        Error::SyncAccessEnded(end) => Some(*end),
        _ => None,
    }
}

/// **The wipe decision.** The local copy is deleted only when the server
/// explicitly ended access *and* this device holds the vault as a member.
/// Owners keep their own copy (they can still reach it with the master
/// password and decide for themselves), and vaults whose role is unknown are
/// never deleted on a guess.
pub fn should_wipe_local(membership: &Membership, end: Option<AccessEnd>) -> bool {
    end.is_some() && membership.is_member()
}

/// `true` for a well-formed member invite (`rvault-join:v1:` + 64 hex chars).
pub fn looks_like_member_invite(code: &str) -> bool {
    code.trim().starts_with(MEMBER_INVITE_PREFIX)
}

pub fn valid_member_invite(code: &str) -> bool {
    let Some(rest) = code.trim().strip_prefix(MEMBER_INVITE_PREFIX) else {
        return false;
    };
    rest.len() == 64 && rest.chars().all(|c| c.is_ascii_hexdigit())
}

/// `POST /v1/invites/redeem` response.
#[derive(Clone, Deserialize)]
pub struct RedeemedInvite {
    pub vault_id: String,
    pub token: String,
    #[serde(default)]
    pub token_id: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub label: String,
}

impl std::fmt::Debug for RedeemedInvite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RedeemedInvite")
            .field("vault_id", &self.vault_id)
            .field("token", &"<redacted>")
            .field("token_id", &self.token_id)
            .field("role", &self.role)
            .finish()
    }
}

/// `GET /v1/vaults/{id}/status` response.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct VaultStatus {
    pub vault_id: String,
    pub status: String,
    pub role: String,
    #[serde(default)]
    pub token_id: String,
    #[serde(default)]
    pub label: String,
}

/// Result of a status check-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusCheck {
    Active(VaultStatus),
    /// The server explicitly revoked this token or wiped the vault.
    Ended(AccessEnd),
    /// Older server without `/status` (404 / 405): role stays as remembered.
    Unsupported,
}

/// Redeem a member invite at `server_url`. No bearer token is sent.
pub async fn redeem_member_invite(
    server_url: &str,
    code: &str,
    label: Option<&str>,
) -> Result<RedeemedInvite> {
    let code = code.trim();
    if !valid_member_invite(code) {
        return Err(Error::Invalid(
            "That doesn't look like a shared-vault invite (rvault-join:v1:…).".into(),
        ));
    }
    let http = SyncClient::plain_http()?;
    let base = server_url.trim().trim_end_matches('/');
    crate::sync::validate_server_url(base)?;
    let mut body = serde_json::json!({ "code": code });
    if let Some(l) = label.map(str::trim).filter(|l| !l.is_empty()) {
        body["label"] = serde_json::Value::String(l.to_string());
    }
    let resp = http
        .post(format!("{base}/v1/invites/redeem"))
        .json(&body)
        .send()
        .await?;
    let status = resp.status().as_u16();
    if resp.status().is_success() {
        return resp.json::<RedeemedInvite>().await.map_err(Into::into);
    }
    Err(Error::Sync(match status {
        401 | 403 | 404 | 410 => {
            "The server did not accept this invite. It may have expired, been used already or been revoked — ask the vault owner for a new one.".into()
        }
        429 => "Too many attempts — wait a little and try again.".into(),
        _ => format!("server error {status} while redeeming the invite"),
    }))
}

impl SyncClient {
    /// `GET /v1/vaults/{vault_id}/status`.
    pub async fn vault_status(&self, vault_id: &str) -> Result<StatusCheck> {
        let resp = self.status_request(vault_id).await?;
        let status = resp.status().as_u16();
        if resp.status().is_success() {
            let s: VaultStatus = resp.json().await?;
            return Ok(StatusCheck::Active(s));
        }
        if status == 404 || status == 405 {
            // Could be an old server without /status, or a route that is gone.
            // Never an access-ending signal by itself.
            let body = resp.text().await.unwrap_or_default();
            let _ = body;
            return Ok(StatusCheck::Unsupported);
        }
        let body = resp.text().await.unwrap_or_default();
        if let Some(end) = access_end_from_http(status, &body) {
            return Ok(StatusCheck::Ended(end));
        }
        Err(Error::Sync(match status {
            401 | 403 => format!("server rejected the sync token ({status})"),
            _ => format!("server error {status}"),
        }))
    }
}

/// Update `v`'s stored membership from an active `GET /status` response.
/// Returns `Ok(true)` if the stored `role` changed.
pub fn apply_vault_status(v: &mut Vault, status: &VaultStatus) -> Result<bool> {
    let mut m = v.membership()?;
    if SyncRole::parse(&status.role) == Some(SyncRole::Member) {
        v.set_member_label(&status.label)?;
    }
    let before = m.clone();
    if let Some(role) = SyncRole::parse(&status.role) {
        m.role = Some(role);
    }
    if !status.token_id.is_empty() {
        m.token_id = Some(status.token_id.clone());
    }
    if m != before {
        v.set_membership(&m)?;
    }
    Ok(before.role != m.role)
}

/// Apply the revocation/wipe rule to `v`: if (and only if) `v` is confirmed as
/// a shared-vault member, close it and delete its `.vault` file (and SQLite
/// WAL/SHM sidecars) from disk, returning `Ok(None)`.
///
/// Owners and vaults whose role is unknown are kept untouched and returned as
/// `Ok(Some(v))`.
pub fn wipe_vault_if_member(v: Vault, end: AccessEnd) -> Result<Option<Vault>> {
    let m = v.membership().unwrap_or_default();
    if !should_wipe_local(&m, Some(end)) {
        return Ok(Some(v));
    }
    let path = v.path().to_path_buf();
    // Close SQLite before deleting the file.
    drop(v);
    Vault::delete_closed_vault_file(&path)?;
    Ok(None)
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn wipe_vault_if_member_deletes_member_and_keeps_owner_or_unknown() {
        let dir = tempfile::tempdir().unwrap();

        // Unknown role: kept on revoke and wipe.
        let p_unknown = dir.path().join("unknown.vault");
        let v = Vault::create(&p_unknown, "Unknown", "pw-12345678").unwrap();
        let kept = wipe_vault_if_member(v, AccessEnd::TokenRevoked).unwrap();
        assert!(kept.is_some());
        assert!(p_unknown.exists());

        // Owner role: kept on wipe.
        let p_owner = dir.path().join("owner.vault");
        let mut v = Vault::create(&p_owner, "Owner", "pw-12345678").unwrap();
        v.set_membership(&Membership {
            role: Some(SyncRole::Owner),
            ..Default::default()
        })
        .unwrap();
        let kept = wipe_vault_if_member(v, AccessEnd::VaultWiped).unwrap();
        assert!(kept.is_some());
        assert!(p_owner.exists());

        // Member role: deleted on revoke.
        let p_member = dir.path().join("member.vault");
        let mut v = Vault::create(&p_member, "Member", "pw-12345678").unwrap();
        v.set_membership(&Membership {
            role: Some(SyncRole::Member),
            joined_by_invite: true,
            ..Default::default()
        })
        .unwrap();
        let wiped = wipe_vault_if_member(v, AccessEnd::TokenRevoked).unwrap();
        assert!(wiped.is_none());
        assert!(!p_member.exists());
    }

    #[test]
    fn apply_vault_status_updates_role_and_token_id() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::create(dir.path().join("s.vault"), "S", "pw-12345678").unwrap();
        let status = VaultStatus {
            vault_id: v.vault_id().to_string(),
            status: "active".into(),
            role: "member".into(),
            token_id: "tok_123".into(),
            label: "Agent".into(),
        };
        assert!(apply_vault_status(&mut v, &status).unwrap());
        let m = v.membership().unwrap();
        assert_eq!(m.role, Some(SyncRole::Member));
        assert_eq!(m.token_id.as_deref(), Some("tok_123"));
        // Applying again is a no-op for role change.
        assert!(!apply_vault_status(&mut v, &status).unwrap());
    }
}
