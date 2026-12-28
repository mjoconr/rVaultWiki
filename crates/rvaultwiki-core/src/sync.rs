//! Offline-first, zero-knowledge sync with the shared **rVaultSync** server
//! (`rvault-sync-server`, <https://github.com/mjoconr/rVaultSync>), which is
//! also used by rContact and future apps.
//!
//! The server only ever sees [`Envelope`]s: record UUID, timestamp, device id,
//! deleted flag and an opaque XChaCha20-Poly1305 ciphertext. The master
//! password and data key never leave the device.
//!
//! Protocol (all JSON over HTTPS, `Authorization: Bearer <token>`):
//! * `GET  /health`
//! * `GET  /v1/vaults/{vault_id}/pull?since={seq}` → [`PullResponse`]
//! * `POST /v1/vaults/{vault_id}/push` with [`PushRequest`] → [`PushResponse`],
//!   or **409** if any pushed record changed on the server after `base_seq`
//!   (optimistic concurrency — the client then pulls, merges and retries).
//! * `GET  /v1/vaults/{vault_id}/events` (SSE, rVaultSync v0.2.0+): `ready` /
//!   `update` events carrying only sequence numbers, see [`crate::sse`].

use std::collections::VecDeque;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::crypto::{self, KeyBundle};
use crate::model::KEYRING_RECORD_ID;
use crate::sse::{SseParser, SyncEvent};
use crate::vault::{ApplyReport, SyncConfig, Vault};
use crate::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    pub record_id: String,
    pub device_id: String,
    pub updated_at: i64,
    pub deleted: bool,
    /// Base64 ciphertext (empty for tombstones).
    pub ciphertext: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredEnvelope {
    pub seq: i64,
    #[serde(flatten)]
    pub envelope: Envelope,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PushRequest {
    /// Highest server seq this client has pulled and merged.
    pub base_seq: i64,
    pub envelopes: Vec<Envelope>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PushResponse {
    pub accepted: usize,
    pub latest_seq: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PullResponse {
    pub envelopes: Vec<StoredEnvelope>,
    pub latest_seq: i64,
    pub has_more: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorResponse {
    pub error: String,
    #[serde(default)]
    pub latest_seq: Option<i64>,
}

/// `POST /v1/vaults/{id}/invites` response. `code` is shown once.
#[derive(Clone, Serialize, Deserialize)]
pub struct MemberInvite {
    pub invite_id: String,
    pub vault_id: String,
    pub code: String,
    pub expires_at: i64,
    #[serde(default)]
    pub label: String,
}

impl std::fmt::Debug for MemberInvite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemberInvite")
            .field("invite_id", &self.invite_id)
            .field("vault_id", &self.vault_id)
            .field("code", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// Member-invite metadata from `GET /v1/vaults/{id}/invites`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemberInviteMeta {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub expires_at: i64,
    #[serde(default)]
    pub redeemed_at: Option<i64>,
    #[serde(default)]
    pub revoked_at: Option<i64>,
}

/// Token metadata from `GET /v1/vaults/{id}/tokens`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemberTokenMeta {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub last_used_at: Option<i64>,
    #[serde(default)]
    pub revoked_at: Option<i64>,
}

/// Like [`check`], with a clearer message when this token is not the owner.
async fn owner_response(resp: reqwest::Response) -> Result<reqwest::Response> {
    let status = resp.status().as_u16();
    if status == 403 {
        let body = resp.text().await.unwrap_or_default();
        if let Some(end) = crate::membership::access_end_from_http(status, &body) {
            return Err(Error::SyncAccessEnded(end));
        }
        return Err(Error::Sync(
            "only the vault owner can manage shared-vault members".into(),
        ));
    }
    if status == 404 {
        return Err(Error::Sync(
            "the sync server does not support shared vaults (or the item no longer exists)".into(),
        ));
    }
    check(resp).await
}

/// Result of one [`sync_vault`] run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncReport {
    pub pulled: usize,
    pub pushed: usize,
    pub applied: usize,
    pub conflicts: usize,
    pub conflict_copies: usize,
    pub rejected: usize,
    pub retries: usize,
    pub latest_seq: i64,
}

/// Why the live-sync event stream could not be opened.
#[derive(Debug)]
pub enum EventsError {
    /// 404 / 405: an older server without `/events` (e.g. rVaultSync v0.1.0).
    Unsupported,
    /// 401 / 403: the token was rejected.
    Unauthorized,
    /// 403 `token_revoked` / 410 `vault_wiped`: access to a shared vault ended.
    AccessEnded(crate::membership::AccessEnd),
    /// Network or other server problem; worth retrying with backoff.
    Other(Error),
}

/// An open SSE connection to the server's live-sync endpoint.
pub struct EventStream {
    resp: reqwest::Response,
    parser: SseParser,
    queue: VecDeque<SyncEvent>,
}

impl EventStream {
    /// The next `ready` / `update` event. Keepalives and unrecognised or
    /// malformed frames are skipped. `Ok(None)` means the server closed the
    /// stream; an `Err` (including an idle read timeout) means reconnect.
    pub async fn next_event(&mut self) -> Result<Option<SyncEvent>> {
        loop {
            if let Some(ev) = self.queue.pop_front() {
                return Ok(Some(ev));
            }
            match self.resp.chunk().await? {
                None => return Ok(None),
                Some(bytes) => {
                    for frame in self.parser.feed(&bytes) {
                        if let Some(ev) = SyncEvent::from_frame(&frame) {
                            self.queue.push_back(ev);
                        }
                    }
                }
            }
        }
    }
}

enum PushOutcome {
    Ok(PushResponse),
    Conflict,
}

/// Thin HTTP client for one vault on one server.
#[derive(Clone)]
pub struct SyncClient {
    base_url: String,
    token: String,
    http: reqwest::Client,
}

impl std::fmt::Debug for SyncClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyncClient")
            .field("base_url", &self.base_url)
            .field("token", &"<redacted>")
            .finish()
    }
}

impl SyncClient {
    pub fn new(base_url: &str, token: &str) -> Result<Self> {
        let base_url = base_url.trim().trim_end_matches('/').to_string();
        validate_server_url(&base_url)?;
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .connect_timeout(std::time::Duration::from_secs(8))
            .user_agent(concat!("rvaultwiki/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self {
            base_url,
            token: token.to_string(),
            http,
        })
    }

    /// A plain HTTP client with the sync timeouts (for unauthenticated calls
    /// such as redeeming a member invite).
    pub(crate) fn plain_http() -> Result<reqwest::Client> {
        Ok(reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .connect_timeout(std::time::Duration::from_secs(8))
            .user_agent(concat!("rvaultwiki/", env!("CARGO_PKG_VERSION")))
            .build()?)
    }

    pub(crate) async fn status_request(&self, vault_id: &str) -> Result<reqwest::Response> {
        check_vault_id(vault_id)?;
        Ok(self
            .http
            .get(format!("{}/v1/vaults/{}/status", self.base_url, vault_id))
            .bearer_auth(&self.token)
            .send()
            .await?)
    }

    /// Owner: mint a one-time member invite (`POST /v1/vaults/{id}/invites`).
    pub async fn create_member_invite(
        &self,
        vault_id: &str,
        label: Option<&str>,
    ) -> Result<MemberInvite> {
        check_vault_id(vault_id)?;
        let mut body = serde_json::Map::new();
        if let Some(l) = label.map(str::trim).filter(|l| !l.is_empty()) {
            body.insert("label".into(), serde_json::Value::String(l.to_string()));
        }
        let resp = self
            .http
            .post(format!("{}/v1/vaults/{}/invites", self.base_url, vault_id))
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await?;
        owner_response(resp).await?.json().await.map_err(Into::into)
    }

    /// Owner: list member invites (metadata only, never the codes).
    pub async fn list_member_invites(&self, vault_id: &str) -> Result<Vec<MemberInviteMeta>> {
        #[derive(Deserialize)]
        struct L {
            invites: Vec<MemberInviteMeta>,
        }
        let resp = self.owner_get(vault_id, "invites").await?;
        Ok(resp.json::<L>().await?.invites)
    }

    /// Owner: list the vault's sync tokens (metadata only, never secrets).
    pub async fn list_member_tokens(&self, vault_id: &str) -> Result<Vec<MemberTokenMeta>> {
        #[derive(Deserialize)]
        struct L {
            tokens: Vec<MemberTokenMeta>,
        }
        let resp = self.owner_get(vault_id, "tokens").await?;
        Ok(resp.json::<L>().await?.tokens)
    }

    /// Owner: revoke an unredeemed member invite.
    pub async fn revoke_member_invite(&self, vault_id: &str, invite_id: &str) -> Result<()> {
        self.owner_revoke(vault_id, "invites", invite_id).await
    }

    /// Owner: revoke a member token (that member's device then wipes its copy).
    pub async fn revoke_member_token(&self, vault_id: &str, token_id: &str) -> Result<()> {
        self.owner_revoke(vault_id, "tokens", token_id).await
    }

    async fn owner_get(&self, vault_id: &str, what: &str) -> Result<reqwest::Response> {
        check_vault_id(vault_id)?;
        let resp = self
            .http
            .get(format!("{}/v1/vaults/{}/{}", self.base_url, vault_id, what))
            .bearer_auth(&self.token)
            .send()
            .await?;
        owner_response(resp).await
    }

    async fn owner_revoke(&self, vault_id: &str, what: &str, id: &str) -> Result<()> {
        check_vault_id(vault_id)?;
        if !valid_vault_id(id) {
            return Err(Error::Invalid("invalid id".into()));
        }
        let resp = self
            .http
            .post(format!(
                "{}/v1/vaults/{}/{}/{}/revoke",
                self.base_url, vault_id, what, id
            ))
            .bearer_auth(&self.token)
            .send()
            .await?;
        owner_response(resp).await?;
        Ok(())
    }

    pub fn from_config(cfg: &SyncConfig) -> Result<Self> {
        Self::new(&cfg.server_url, &cfg.token)
    }

    pub async fn health(&self) -> Result<bool> {
        Ok(self
            .http
            .get(format!("{}/health", self.base_url))
            .send()
            .await?
            .status()
            .is_success())
    }

    pub async fn pull(&self, vault_id: &str, since: i64) -> Result<PullResponse> {
        check_vault_id(vault_id)?;
        let resp = self
            .http
            .get(format!("{}/v1/vaults/{}/pull", self.base_url, vault_id))
            .query(&[("since", since)])
            .bearer_auth(&self.token)
            .send()
            .await?;
        check(resp).await?.json().await.map_err(Into::into)
    }

    async fn push(&self, vault_id: &str, req: &PushRequest) -> Result<PushOutcome> {
        check_vault_id(vault_id)?;
        let resp = self
            .http
            .post(format!("{}/v1/vaults/{}/push", self.base_url, vault_id))
            .bearer_auth(&self.token)
            .json(req)
            .send()
            .await?;
        if resp.status() == reqwest::StatusCode::CONFLICT {
            return Ok(PushOutcome::Conflict);
        }
        Ok(PushOutcome::Ok(check(resp).await?.json().await?))
    }

    /// Open the live-sync event stream (`GET /v1/vaults/{id}/events`, SSE).
    ///
    /// No overall request timeout (the stream is meant to stay open), but a
    /// connect timeout and a per-read idle timeout of `idle`: the server sends
    /// a keepalive comment about every 25 s, so a quiet connection that goes
    /// longer than that is dead and the caller should reconnect.
    pub async fn open_events(
        &self,
        vault_id: &str,
        idle: std::time::Duration,
    ) -> std::result::Result<EventStream, EventsError> {
        check_vault_id(vault_id).map_err(EventsError::Other)?;
        let http = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(8))
            .read_timeout(idle)
            .user_agent(concat!("rvaultwiki/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| EventsError::Other(e.into()))?;
        let resp = http
            .get(format!("{}/v1/vaults/{}/events", self.base_url, vault_id))
            .header(reqwest::header::ACCEPT, "text/event-stream")
            .header(reqwest::header::CACHE_CONTROL, "no-cache")
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|e| EventsError::Other(e.into()))?;
        let status = resp.status();
        match status.as_u16() {
            404 | 405 => Err(EventsError::Unsupported),
            401 | 403 | 410 => {
                let code = status.as_u16();
                let body = resp.text().await.unwrap_or_default();
                match crate::membership::access_end_from_http(code, &body) {
                    Some(end) => Err(EventsError::AccessEnded(end)),
                    None if code == 410 => Err(EventsError::Other(Error::Sync(format!(
                        "events: server error {status}"
                    )))),
                    None => Err(EventsError::Unauthorized),
                }
            }
            _ if status.is_success() => Ok(EventStream {
                resp,
                parser: SseParser::new(),
                queue: VecDeque::new(),
            }),
            _ => Err(EventsError::Other(Error::Sync(format!(
                "events: server error {status}"
            )))),
        }
    }

    /// Download the password-wrapped key bundle for `vault_id` (to join on a new device).
    pub async fn fetch_key_bundle(&self, vault_id: &str) -> Result<KeyBundle> {
        let mut since = 0;
        let mut found = None;
        loop {
            let page = self.pull(vault_id, since).await?;
            for s in &page.envelopes {
                if s.envelope.record_id == KEYRING_RECORD_ID {
                    let bytes = crypto::unb64(&s.envelope.ciphertext)?;
                    found = Some(serde_json::from_slice::<KeyBundle>(&bytes)?);
                }
            }
            since = page
                .latest_seq
                .max(page.envelopes.last().map(|e| e.seq).unwrap_or(since));
            if !page.has_more {
                break;
            }
        }
        found.ok_or_else(|| Error::Sync("vault not found on server (no key bundle)".into()))
    }
}

/// `true` for `http://` URLs whose host is loopback, a private LAN address,
/// Tailscale's CGNAT range or an mDNS `.local` name. Parsed with a real URL
/// parser so tricks like `http://127.0.0.1@evil.example`, `http://10.evil.example`
/// or `http://192.168.evil.example` are **not** treated as local.
fn is_local_http(url: &str) -> bool {
    use std::net::{Ipv4Addr, Ipv6Addr};
    let Ok(u) = url::Url::parse(url) else {
        return false;
    };
    if u.scheme() != "http" {
        return false;
    }
    let local_v4 = |ip: Ipv4Addr| {
        let o = ip.octets();
        ip.is_loopback()
            || ip.is_private()
            // Tailscale / CGNAT 100.64.0.0/10 only (not all of 100.0.0.0/8).
            || (o[0] == 100 && (64..=127).contains(&o[1]))
    };
    let local_v6 = |ip: Ipv6Addr| {
        ip.is_loopback()
            || (ip.segments()[0] & 0xfe00) == 0xfc00 // unique local fc00::/7
            || ip.to_ipv4_mapped().is_some_and(local_v4)
    };
    match u.host() {
        Some(url::Host::Ipv4(ip)) => local_v4(ip),
        Some(url::Host::Ipv6(ip)) => local_v6(ip),
        Some(url::Host::Domain(d)) => {
            let d = d.trim_end_matches('.').to_ascii_lowercase();
            d == "localhost" || d.ends_with(".localhost") || d.ends_with(".local")
        }
        None => false,
    }
}

/// Server URL rules: `https://` (or local `http://`), a host, and no embedded
/// `user:password@` credentials.
pub fn validate_server_url(url: &str) -> Result<()> {
    let parsed = url::Url::parse(url)
        .map_err(|_| Error::Sync("that doesn't look like a valid server URL".into()))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(Error::Sync(
            "server URL must not contain a user name or password".into(),
        ));
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err(Error::Sync("server URL has no host".into()));
    }
    if parsed.scheme() == "https" || is_local_http(url) {
        Ok(())
    } else {
        Err(Error::Sync(
            "server URL must use https:// (plain http is only allowed for localhost / LAN testing)"
                .into(),
        ))
    }
}

/// Vault ids are UUIDs; never splice anything else into a request path.
pub fn valid_vault_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn check_vault_id(id: &str) -> Result<()> {
    if valid_vault_id(id) {
        Ok(())
    } else {
        Err(Error::Invalid("invalid vault id".into()))
    }
}

async fn check(resp: reqwest::Response) -> Result<reqwest::Response> {
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let code = status.as_u16();
    let msg = resp.text().await.unwrap_or_default();
    if let Some(end) = crate::membership::access_end_from_http(code, &msg) {
        return Err(Error::SyncAccessEnded(end));
    }
    let msg = serde_json::from_str::<ErrorResponse>(&msg)
        .map(|e| e.error)
        .unwrap_or_default();
    Err(match code {
        401 | 403 => Error::Sync(format!("server rejected the sync token ({status})")),
        _ => Error::Sync(format!("server error {status}: {msg}")),
    })
}

/// Prefix of a shared-vault member invite minted by a vault owner.
pub const MEMBER_INVITE_PREFIX: &str = "rvault-join:v1:";

/// Pull → merge → push, retrying on optimistic-concurrency conflicts.
///
/// Envelopes that fail authentication or can't be read are counted in
/// [`SyncReport::rejected`] and the stored pull cursor never moves past the
/// first of them, so they are fetched (and retried) again on the next sync —
/// e.g. after the app is updated — instead of being skipped for good. Within
/// one run the pull continues past them (an in-memory cursor), so a rejected
/// envelope can never make this loop spin.
pub async fn sync_vault(vault: &mut Vault, client: &SyncClient) -> Result<SyncReport> {
    let vault_id = vault.vault_id().to_string();
    let mut report = SyncReport::default();
    // Highest server seq pulled and merged in this run (rejected envelopes
    // included: there is nothing more this run can do with them).
    let mut pulled_to = vault.last_seq()?;
    // Stored cursor cap: just before the first rejected envelope.
    let mut keep_cursor_at: Option<i64> = None;
    for attempt in 0..8 {
        report.retries = attempt;
        // 1. pull everything new
        loop {
            let since = pulled_to;
            let page = client.pull(&vault_id, since).await?;
            let envs: Vec<Envelope> = page.envelopes.iter().map(|s| s.envelope.clone()).collect();
            report.pulled += envs.len();
            let ApplyReport {
                applied,
                conflicts,
                conflict_copies,
                rejected,
                first_rejected,
            } = vault.apply_remote(&envs)?;
            report.applied += applied;
            report.conflicts += conflicts;
            report.conflict_copies += conflict_copies;
            report.rejected += rejected;
            if let (None, Some(i)) = (keep_cursor_at, first_rejected) {
                keep_cursor_at = Some(match i.checked_sub(1) {
                    Some(prev) => page.envelopes[prev].seq,
                    None => since,
                });
            }
            let new_seq = next_cursor(&page, since);
            pulled_to = new_seq;
            vault.set_last_seq(keep_cursor_at.unwrap_or(new_seq))?;
            report.latest_seq = new_seq;
            if !page.has_more || new_seq <= since {
                break;
            }
        }
        // 2. push local changes
        let pending = vault.pending_envelopes()?;
        if pending.is_empty() {
            return Ok(report);
        }
        // Push in size-bounded batches (attachments can be large). Every batch
        // uses the same base_seq: a 409 means another device changed one of
        // *these* records since our pull, so we pull, merge and retry.
        let base_seq = pulled_to;
        let mut conflict = false;
        for batch in push_batches(&pending) {
            let req = PushRequest {
                base_seq,
                envelopes: batch.to_vec(),
            };
            match client.push(&vault_id, &req).await? {
                PushOutcome::Ok(resp) => {
                    vault.mark_pushed(batch)?;
                    report.pushed += resp.accepted;
                }
                PushOutcome::Conflict => {
                    conflict = true;
                    break;
                }
            }
        }
        if !conflict {
            return Ok(report);
        }
    }
    Err(Error::Sync(
        "too many concurrent updates, please try again".into(),
    ))
}

/// Cursor after merging one pull page fetched with `since`.
fn next_cursor(page: &PullResponse, since: i64) -> i64 {
    page.envelopes
        .last()
        .map(|e| e.seq)
        .unwrap_or(since)
        .max(if page.has_more {
            since
        } else {
            page.latest_seq
        })
}

/// Largest push request body we build (well under the server's limit).
pub const MAX_PUSH_BATCH_BYTES: usize = 48 * 1024 * 1024;
/// Most envelopes per push request.
pub const MAX_PUSH_BATCH_LEN: usize = 2_000;

/// Split envelopes into batches bounded by [`MAX_PUSH_BATCH_BYTES`] and
/// [`MAX_PUSH_BATCH_LEN`] (a single oversized envelope gets its own batch).
pub fn push_batches(envs: &[Envelope]) -> Vec<&[Envelope]> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut bytes = 0;
    for (i, e) in envs.iter().enumerate() {
        let size = e.ciphertext.len() + e.record_id.len() + e.device_id.len() + 96;
        if i > start && (bytes + size > MAX_PUSH_BATCH_BYTES || i - start >= MAX_PUSH_BATCH_LEN) {
            out.push(&envs[start..i]);
            start = i;
            bytes = 0;
        }
        bytes += size;
    }
    if start < envs.len() {
        out.push(&envs[start..]);
    }
    out
}

/// Join an existing vault on a new device: fetch the key bundle, unlock it with
/// the master password, create a local vault file and pull everything.
pub async fn join_vault(
    path: impl AsRef<Path>,
    vault_id: &str,
    password: &str,
    cfg: &SyncConfig,
) -> Result<(Vault, SyncReport)> {
    let path = path.as_ref();
    let client = SyncClient::from_config(cfg)?;
    let bundle = client.fetch_key_bundle(vault_id).await?;
    let mut vault = Vault::create_from_bundle(path, bundle, password)?;
    let result = async {
        vault.set_sync_config(cfg)?;
        let report = sync_vault(&mut vault, &client).await?;
        if report.rejected > 0 {
            // A partial copy would look complete but silently miss records.
            return Err(Error::Sync(format!(
                "{} record(s) from the server could not be decrypted or verified, so the vault was not added. Make sure both devices run the latest version of the app, then try again.",
                report.rejected
            )));
        }
        Ok(report)
    }
    .await;
    match result {
        Ok(report) => Ok((vault, report)),
        Err(e) => {
            drop(vault);
            let _ = std::fs::remove_file(path); // never leave a half-made vault
            Err(e)
        }
    }
}

/// Recreate a local mounted shared vault on a new owner device using the
/// 32-byte data key stored inside the primary vault's `VaultMount` record.
pub async fn join_vault_with_key(
    path: impl AsRef<Path>,
    vault_id: &str,
    key: &[u8],
    cfg: &SyncConfig,
) -> Result<(Vault, SyncReport)> {
    let path = path.as_ref();
    let client = SyncClient::from_config(cfg)?;
    let bundle = client.fetch_key_bundle(vault_id).await?;
    let mut vault = Vault::create_from_bundle_with_key(path, bundle, key)?;
    let result = async {
        vault.set_sync_config(cfg)?;
        let report = sync_vault(&mut vault, &client).await?;
        if report.rejected > 0 {
            return Err(Error::Sync(format!(
                "{} record(s) from the server could not be decrypted or verified, so the mounted vault could not be opened.",
                report.rejected
            )));
        }
        Ok(report)
    }
    .await;
    match result {
        Ok(report) => Ok((vault, report)),
        Err(e) => {
            drop(vault);
            let _ = std::fs::remove_file(path);
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn https_required_except_lan() {
        assert!(SyncClient::new("https://sync.example.com", "t").is_ok());
        assert!(SyncClient::new("http://127.0.0.1:8788", "t").is_ok());
        assert!(SyncClient::new("http://192.168.1.10:8788", "t").is_ok());
        assert!(SyncClient::new("http://sync.example.com", "t").is_err());
    }

    #[test]
    fn local_http_cannot_be_spoofed_by_hostnames_or_userinfo() {
        for ok in [
            "http://localhost:8788",
            "http://127.0.0.1",
            "http://10.0.0.5:8788",
            "http://172.16.0.1",
            "http://172.31.255.1",
            "http://192.168.1.10",
            "http://100.64.0.1",
            "http://100.127.1.1",
            "http://[::1]:8788",
            "http://[fd12:3456::1]",
            "http://nas.local:8788",
        ] {
            assert!(SyncClient::new(ok, "t").is_ok(), "{ok} should be allowed");
        }
        for bad in [
            "http://127.0.0.1@evil.example",
            "http://127.evil.example",
            "http://10.evil.example",
            "http://192.168.evil.example",
            "http://172.20.evil.example",
            "http://100.1.2.3",  // public, outside 100.64/10
            "http://172.32.0.1", // public
            "http://8.8.8.8",
            "http://evil.example/127.0.0.1",
            "https://user:pw@sync.example.com",
            "ftp://127.0.0.1",
            "not a url",
        ] {
            assert!(
                SyncClient::new(bad, "t").is_err(),
                "{bad} should be rejected"
            );
        }
    }

    #[test]
    fn vault_ids_are_validated_before_building_urls() {
        assert!(valid_vault_id("3f2b6c1e-0000-4000-8000-000000000000"));
        for bad in [
            "",
            "../admin",
            "a/b",
            "a?b=c",
            "a#b",
            "a b",
            &"x".repeat(129),
        ] {
            assert!(!valid_vault_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn push_batches_are_bounded() {
        let env = |n: usize| Envelope {
            record_id: "r".into(),
            device_id: "d".into(),
            updated_at: 1,
            deleted: false,
            ciphertext: "A".repeat(n),
        };
        assert!(push_batches(&[]).is_empty());
        let small: Vec<Envelope> = (0..5).map(|_| env(10)).collect();
        assert_eq!(push_batches(&small).len(), 1);
        let many: Vec<Envelope> = (0..MAX_PUSH_BATCH_LEN + 1).map(|_| env(1)).collect();
        assert_eq!(push_batches(&many).len(), 2);
        let big = vec![
            env(MAX_PUSH_BATCH_BYTES / 2),
            env(MAX_PUSH_BATCH_BYTES / 2),
            env(MAX_PUSH_BATCH_BYTES * 2),
        ];
        let b = push_batches(&big);
        assert_eq!(b.iter().map(|x| x.len()).collect::<Vec<_>>(), vec![1, 1, 1]);
        assert_eq!(b.iter().map(|x| x.len()).sum::<usize>(), 3);
    }

    #[test]
    fn envelope_wire_format() {
        let s = StoredEnvelope {
            seq: 3,
            envelope: Envelope {
                record_id: "r".into(),
                device_id: "d".into(),
                updated_at: 9,
                deleted: false,
                ciphertext: "AA==".into(),
            },
        };
        let j = serde_json::to_value(&s).unwrap();
        assert_eq!(j["seq"], 3);
        assert_eq!(j["record_id"], "r");
        assert_eq!(serde_json::from_value::<StoredEnvelope>(j).unwrap(), s);
    }
}
