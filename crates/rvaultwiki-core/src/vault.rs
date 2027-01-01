//! Whole-vault encrypted storage on top of SQLite.
//!
//! The `.vault` SQLite file contains **only**:
//! * a header with the vault id and the password-wrapped key bundle
//!   (Argon2id salt/params + XChaCha20-Poly1305-wrapped data key),
//! * one row per record: random UUID, timestamp, device id, deleted flag and
//!   an XChaCha20-Poly1305 ciphertext of the entire record (page name, body,
//!   aliases, categories, secret values, attachment bytes…) bound to
//!   `vault_id + record_id`, and
//! * a small `local_state` table (device id, sync cursor, and the sync
//!   settings / open tabs — both encrypted with the vault key).
//!
//! Nothing human-readable is ever written to disk. Decrypted records live in
//! RAM only while the vault is unlocked and are zeroized when it is dropped.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

use crate::crypto::{self, KdfParams, KeyBundle, SecretKey};
use crate::invite::SyncInvite;
use crate::model::*;
use crate::outline::{
    self, OutlineArchiveResult, OutlineChangesResult, OutlineMutationOutcome, OutlinePruneReport,
    OutlineSearchHit, OutlineTimelineFilter, OutlineTree,
};
use crate::sealed::{self, SealedKeypair, SealedSecretPayload, SEALED_SECRET_VERSION};
use crate::secrets::{self, SecretCandidate, SecretMeta};
use crate::sync::{valid_vault_id, validate_server_url, Envelope};
use crate::wiki::{LinkCache, LinkMatcher, LinkRules, LinkSpan, PageRef, SearchHit, SearchIndex};
use crate::{format_utc, now_ms, Error, Result};

const FORMAT: i64 = 1;
const SYNC_CONFIG_AAD_ID: &str = "__sync_config__";
const UI_STATE_AAD_ID: &str = "__ui_state__";
const OUTLINE_ARRIVAL_AAD_ID: &str = "__outline_arrival_log__";

/// Per-vault sync settings (stored encrypted in the local vault file only).
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncConfig {
    pub server_url: String,
    pub token: String,
}

impl std::fmt::Debug for SyncConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyncConfig")
            .field("server_url", &self.server_url)
            .field("token", &"<redacted>")
            .finish()
    }
}

/// Summary of one sync merge step.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyReport {
    pub applied: usize,
    pub conflicts: usize,
    pub conflict_copies: usize,
    pub rejected: usize,
    /// Index (into the applied batch) of the first rejected envelope. The sync
    /// cursor must not move past it, so it is retried on the next sync.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_rejected: Option<usize>,
}

/// A stored record that could not be loaded when the vault was opened. The
/// rest of the vault opens normally; the row itself is left untouched on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnreadableRecord {
    pub record_id: String,
    /// `true` when the record is authentic but has a record type this version
    /// does not know (written by a newer version of the app).
    pub unknown_kind: bool,
    /// Short, content-free reason.
    pub reason: String,
}

/// The user-editable fields of an open page draft.
#[derive(Debug, Clone, Default)]
pub struct PageEdit {
    pub id: Uuid,
    pub display_name: String,
    pub body_md: String,
    pub aliases: Vec<String>,
    pub categories: Vec<String>,
}

/// Result of [`Vault::save_page_edit`].
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)] // returned once per save; not stored
pub enum PageSaveOutcome {
    /// The draft was saved (or already matched the stored page).
    Saved(Page),
    /// The stored page changed (or was deleted) since the draft was loaded,
    /// so the draft was kept as a separate `(Conflict …)` page and the stored
    /// page was left as it is.
    ConflictCopy { original: Option<Page>, copy: Page },
}

/// A decrypted record: one this version understands, or an authentic record
/// of a type added by a newer version (kept on disk, but not loaded).
enum Decoded {
    Known(Box<RecordPayload>),
    Unknown(String),
}

/// Record kinds this version understands (`RecordPayload`'s serde tags).
const KNOWN_RECORD_KINDS: &[&str] = &[
    "page",
    "secret",
    "attachment",
    "meta",
    "outline_node",
    "outline_rev",
    "sealed_secret",
    "vault_mount",
];

/// Only the `kind` tag of a record (the `data` is skipped, not copied).
#[derive(Deserialize)]
struct KindOnly {
    kind: String,
}

/// The tag of a record whose kind is not one of [`KNOWN_RECORD_KINDS`].
fn unknown_kind(plain: &[u8]) -> Option<String> {
    let k: KindOnly = serde_json::from_slice(plain).ok()?;
    if KNOWN_RECORD_KINDS.contains(&k.kind.as_str()) {
        return None;
    }
    Some(
        k.kind
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .take(40)
            .collect(),
    )
}

/// Content-free description of why a record could not be loaded.
fn unreadable_reason(e: &Error) -> String {
    match e {
        Error::Decrypt => "could not be decrypted (damaged or tampered)".into(),
        Error::Json(_) => "could not be read (damaged or unsupported format)".into(),
        Error::Invalid(m) => m.clone(),
        _ => "could not be read".into(),
    }
}

/// The normalisation [`Vault::save_page`] applies to user-edited fields.
fn normalize_page_fields(page: &mut Page) {
    page.display_name = page
        .display_name
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    page.aliases = page
        .aliases
        .iter()
        .map(|a| a.trim().to_string())
        .filter(|a| !a.is_empty())
        .collect();
    page.categories = page
        .categories
        .iter()
        .map(|c| c.trim().to_string())
        .filter(|c| !c.is_empty())
        .collect();
}

/// Counts for the UI / CLI (no content).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultStats {
    pub pages: usize,
    pub secrets: usize,
    pub attachments: usize,
    pub pages_with_detected_secrets: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct OutlineArrivalLog {
    next_seq: u64,
    entries: Vec<(u64, String)>,
}

struct RecordRow {
    updated_at: i64,
    device_id: String,
    deleted: bool,
    ciphertext: Vec<u8>,
    base: Option<Vec<u8>>,
    dirty: bool,
}

pub struct Vault {
    conn: Connection,
    path: PathBuf,
    vault_id: String,
    key: SecretKey,
    bundle: KeyBundle,
    device_id: String,
    meta: VaultMeta,
    pages: HashMap<Uuid, Page>,
    secrets: HashMap<Uuid, PageSecret>,
    attachments: HashMap<Uuid, Attachment>,
    outline_nodes: HashMap<String, OutlineNode>,
    vault_mounts: HashMap<String, VaultMount>,
    vault_directory: HashMap<String, VaultDirectoryEntry>,
    index: SearchIndex,
    /// Derived link/secret-flag caches (RAM only; wiped with the vault).
    cache: Mutex<LinkCache>,
    /// Records skipped by the last reload (damaged / unknown kind).
    unreadable: Vec<UnreadableRecord>,
}

impl Drop for Vault {
    /// Locking = dropping the vault: wipe every decrypted page, secret and
    /// attachment from memory. The data key is a [`SecretKey`] and zeroizes on
    /// its own; the search index wipes itself too.
    fn drop(&mut self) {
        self.wipe();
    }
}

impl std::fmt::Debug for Vault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Vault")
            .field("path", &self.path)
            .field("vault_id", &self.vault_id)
            .finish_non_exhaustive()
    }
}

/// Create `path` as a new, empty file readable only by the current user
/// (`0600` on Unix). Fails if the file already exists.
fn create_private_file(path: &Path) -> Result<()> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    match opts.open(path) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(Error::AlreadyExists(path.display().to_string()))
        }
        Err(e) => Err(e.into()),
    }
}

/// Tighten an existing vault file to `0600` on Unix.
fn restrict_permissions(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::metadata(path)?;
        if meta.permissions().mode() & 0o077 != 0 {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn open_conn(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "PRAGMA journal_mode=DELETE;
         PRAGMA secure_delete=ON;
         CREATE TABLE IF NOT EXISTS header (
             id INTEGER PRIMARY KEY CHECK (id = 1),
             format INTEGER NOT NULL,
             vault_id TEXT NOT NULL,
             keybundle TEXT NOT NULL,
             created_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS records (
             record_id TEXT PRIMARY KEY,
             updated_at INTEGER NOT NULL,
             device_id TEXT NOT NULL,
             deleted INTEGER NOT NULL DEFAULT 0,
             ciphertext BLOB NOT NULL,
             base BLOB,
             dirty INTEGER NOT NULL DEFAULT 1
         );
         CREATE TABLE IF NOT EXISTS local_state (
             key TEXT PRIMARY KEY,
             value BLOB NOT NULL
         );",
    )?;
    Ok(conn)
}

/// Payload content with volatile bookkeeping fields removed (for equality).
fn content_value(p: &RecordPayload) -> Result<Value> {
    let mut v = serde_json::to_value(p)?;
    if let Some(data) = v.get_mut("data").and_then(Value::as_object_mut) {
        for k in ["modified_at", "updated_at", "device_id"] {
            data.remove(k);
        }
    }
    Ok(v)
}

fn welcome_body(vault_name: &str) -> String {
    format!(
        "# {vault_name}\n\nWelcome to your new rVaultWiki vault.\n\n\
         * Type a page name anywhere and it links itself automatically.\n\
         * Use [[New Page]] to create a page that doesn't exist yet.\n\
         * Paste API keys or passwords and rVaultWiki offers to move them into the \
         encrypted Secrets drawer for this page.\n"
    )
}

/// A stored secret that no page text links to (see [`Vault::unlinked_secrets`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnlinkedSecret {
    pub id: Uuid,
    pub page_id: Uuid,
    pub label: String,
    pub kind: SecretKind,
    /// `None` when the page no longer exists.
    pub page_title: Option<String>,
    pub created_at: i64,
}

impl Vault {
    // ------------------------------------------------------------------ lifecycle

    /// Create a new vault with production Argon2id parameters.
    pub fn create(path: impl AsRef<Path>, name: &str, password: &str) -> Result<Self> {
        Self::create_with_kdf(path, name, password, KdfParams::recommended())
    }

    pub fn create_with_kdf(
        path: impl AsRef<Path>,
        name: &str,
        password: &str,
        kdf: KdfParams,
    ) -> Result<Self> {
        if password.chars().count() < 4 {
            return Err(Error::Invalid(
                "master password must be at least 4 characters".into(),
            ));
        }
        let name = name.trim();
        if name.is_empty() {
            return Err(Error::Invalid("vault name must not be empty".into()));
        }
        let vault_id = Uuid::new_v4().to_string();
        let dek = SecretKey::generate();
        let bundle = KeyBundle::create(&vault_id, password, kdf, &dek)?;
        let mut v = Self::init_file(path.as_ref(), bundle, dek)?;
        v.set_meta(VaultMeta {
            vault_name: name.to_string(),
            ..Default::default()
        })?;
        Ok(v)
    }

    /// Create the default `Index` page if the vault has no pages yet.
    pub fn ensure_default_page(&mut self) -> Result<Uuid> {
        if let Some(id) = self.default_page_id() {
            return Ok(id);
        }
        let body = welcome_body(&self.meta.vault_name);
        let page = self.create_page(DEFAULT_PAGE_NAME, &body)?;
        self.set_default_page(Some(page.id))?;
        Ok(page.id)
    }

    /// Create a local vault file from a key bundle fetched from the sync server
    /// (joining an existing vault on a new device).
    pub fn create_from_bundle(
        path: impl AsRef<Path>,
        bundle: KeyBundle,
        password: &str,
    ) -> Result<Self> {
        let dek = bundle.unlock(password)?;
        let v = Self::init_file(path.as_ref(), bundle, dek)?;
        v.set_local("keyring_pushed", b"1")?;
        Ok(v)
    }

    /// Create a local vault file from a synced key bundle and an already-known
    /// 32-byte data key (used to recreate a mounted shared vault on a new owner
    /// device without re-entering its passphrase).
    pub fn create_from_bundle_with_key(
        path: impl AsRef<Path>,
        bundle: KeyBundle,
        key: &[u8],
    ) -> Result<Self> {
        let dek = SecretKey::from_bytes(key)?;
        let v = Self::init_file(path.as_ref(), bundle, dek)?;
        v.set_local("keyring_pushed", b"1")?;
        Ok(v)
    }

    fn init_file(path: &Path, bundle: KeyBundle, dek: SecretKey) -> Result<Self> {
        create_private_file(path)?;
        let conn = open_conn(path)?;
        conn.execute(
            "INSERT INTO header (id, format, vault_id, keybundle, created_at) VALUES (1, ?1, ?2, ?3, ?4)",
            params![FORMAT, bundle.vault_id, serde_json::to_string(&bundle)?, now_ms()],
        )?;
        let device_id = Uuid::new_v4().to_string();
        conn.execute(
            "INSERT INTO local_state (key, value) VALUES ('device_id', ?1)",
            params![device_id.as_bytes()],
        )?;
        Ok(Self {
            conn,
            path: path.to_path_buf(),
            vault_id: bundle.vault_id.clone(),
            key: dek,
            bundle,
            device_id,
            meta: VaultMeta::default(),
            pages: HashMap::new(),
            secrets: HashMap::new(),
            attachments: HashMap::new(),
            outline_nodes: HashMap::new(),
            vault_mounts: HashMap::new(),
            vault_directory: HashMap::new(),
            index: SearchIndex::new(),
            cache: Mutex::default(),
            unreadable: Vec::new(),
        })
    }

    /// Unlock an existing vault. Wrong password → [`Error::WrongPassword`].
    pub fn open(path: impl AsRef<Path>, password: &str) -> Result<Self> {
        Self::open_inner(path.as_ref(), |bundle| bundle.unlock(password))
    }

    /// Unlock with a data key previously obtained from [`Self::export_data_key`]
    /// (OS keychain "Quick Unlock"). A wrong key is reported as a wrong password.
    pub fn open_with_key(path: impl AsRef<Path>, key: &[u8]) -> Result<Self> {
        let key = SecretKey::from_bytes(key)?;
        Self::open_inner(path.as_ref(), |_| Ok(key)).map_err(|e| match e {
            Error::Decrypt => Error::WrongPassword,
            other => other,
        })
    }

    fn open_inner(
        path: &Path,
        unlock: impl FnOnce(&KeyBundle) -> Result<SecretKey>,
    ) -> Result<Self> {
        if !path.exists() {
            return Err(Error::NotFound(path.display().to_string()));
        }
        restrict_permissions(path)?;
        let conn = open_conn(path)?;
        let (vault_id, bundle_json): (String, String) = conn
            .query_row(
                "SELECT vault_id, keybundle FROM header WHERE id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| Error::Invalid("not an rVaultWiki vault".into()))?;
        let bundle: KeyBundle = serde_json::from_str(&bundle_json)?;
        if bundle.vault_id != vault_id {
            return Err(Error::Invalid("vault header mismatch".into()));
        }
        let key = unlock(&bundle)?;
        let device_id: String = conn
            .query_row(
                "SELECT value FROM local_state WHERE key = 'device_id'",
                [],
                |r| r.get::<_, Vec<u8>>(0),
            )
            .optional()?
            .map(|b| String::from_utf8_lossy(&b).to_string())
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let mut v = Self {
            conn,
            path: path.to_path_buf(),
            vault_id,
            key,
            bundle,
            device_id,
            meta: VaultMeta::default(),
            pages: HashMap::new(),
            secrets: HashMap::new(),
            attachments: HashMap::new(),
            outline_nodes: HashMap::new(),
            vault_mounts: HashMap::new(),
            vault_directory: HashMap::new(),
            index: SearchIndex::new(),
            cache: Mutex::default(),
            unreadable: Vec::new(),
        };
        v.reload()?;
        Ok(v)
    }

    /// Lock the vault (drops it, zeroizing every decrypted record and the key).
    pub fn lock(self) {
        drop(self);
    }

    /// Re-read and decrypt every record into memory.
    ///
    /// One damaged row, or a record type added by a newer version of the app,
    /// must not lock the user out of the whole vault: such rows are skipped,
    /// listed in [`Self::unreadable_records`] and left untouched on disk (a
    /// later sync can replace a damaged row with a good copy, and a newer app
    /// version can read an unknown one). Only when *no* record authenticates
    /// (a wrong key, e.g. a stale Quick Unlock key) does opening fail.
    fn reload(&mut self) -> Result<()> {
        self.wipe();
        self.unreadable.clear();
        let rows: Vec<(String, Vec<u8>)> = {
            let mut stmt = self
                .conn
                .prepare("SELECT record_id, ciphertext FROM records WHERE deleted = 0")?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        let mut readable = 0usize;
        let mut auth_failed = 0usize;
        for (id, ct) in rows {
            if id == KEYRING_RECORD_ID
                || id.starts_with(OUTLINE_REV_PREFIX)
                || id.starts_with(SEALED_SECRET_PREFIX)
            {
                continue;
            }
            match self.decode_payload(&id, &ct) {
                Ok(Decoded::Known(payload)) => {
                    readable += 1;
                    match *payload {
                        RecordPayload::Page(p) => {
                            self.index.upsert(&p);
                            self.pages.insert(p.id, p);
                        }
                        RecordPayload::Secret(s) => {
                            self.secrets.insert(s.id, s);
                        }
                        RecordPayload::Attachment(a) => {
                            self.attachments.insert(a.id, a);
                        }
                        RecordPayload::Meta(m) => self.meta = m,
                        RecordPayload::OutlineNode(n) => {
                            if !n.deleted {
                                self.index.upsert_outline_node(&n);
                            }
                            self.outline_nodes.insert(n.id.clone(), n);
                        }
                        RecordPayload::OutlineRev(_) => {
                            // Revisions are loaded lazily on demand and never indexed.
                        }
                        RecordPayload::SealedSecret(_) => {
                            // Sealed secrets are loaded lazily on demand and never indexed.
                        }
                        RecordPayload::VaultMount(m) => {
                            // Mounted shared vault records are never indexed in full-text search.
                            self.vault_mounts.insert(m.id.clone(), m);
                        }
                        RecordPayload::VaultDirectory(e) => {
                            // Vault directory entries are never indexed in full-text search.
                            self.vault_directory.insert(e.id.clone(), e);
                        }
                        RecordPayload::OutlineEditing(_) => {
                            // Editing markers are read on demand from disk.
                        }
                    }
                }
                Ok(Decoded::Unknown(kind)) => {
                    readable += 1;
                    self.unreadable.push(UnreadableRecord {
                        record_id: id,
                        unknown_kind: true,
                        reason: format!(
                            "unknown record type \"{kind}\" (made by a newer version of the app?)"
                        ),
                    });
                }
                Err(e) => {
                    if matches!(e, Error::Decrypt) {
                        auth_failed += 1;
                    }
                    self.unreadable.push(UnreadableRecord {
                        record_id: id,
                        unknown_kind: false,
                        reason: unreadable_reason(&e),
                    });
                }
            }
        }
        if readable == 0 && auth_failed > 0 {
            // Nothing authenticates: the key is wrong. Never open such a vault
            // "empty" (a later write would mix two keys in one file).
            self.wipe();
            self.unreadable.clear();
            return Err(Error::Decrypt);
        }
        self.sync_link_rules();
        Ok(())
    }

    /// Records that could not be loaded when the vault was (re)loaded:
    /// damaged rows and record types from a newer app version.
    pub fn unreadable_records(&self) -> &[UnreadableRecord] {
        &self.unreadable
    }

    fn wipe(&mut self) {
        for p in self.pages.values_mut() {
            p.zeroize();
        }
        for s in self.secrets.values_mut() {
            s.zeroize();
        }
        for a in self.attachments.values_mut() {
            a.zeroize();
        }
        for n in self.outline_nodes.values_mut() {
            n.zeroize();
        }
        for m in self.vault_mounts.values_mut() {
            m.zeroize();
        }
        for d in self.vault_directory.values_mut() {
            d.zeroize();
        }
        self.pages.clear();
        self.secrets.clear();
        self.attachments.clear();
        self.outline_nodes.clear();
        self.vault_mounts.clear();
        self.vault_directory.clear();
        self.meta.zeroize();
        self.index.clear();
        self.cache().clear();
    }

    fn cache(&self) -> MutexGuard<'_, LinkCache> {
        self.cache.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ------------------------------------------------------------------ accessors

    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn vault_id(&self) -> &str {
        &self.vault_id
    }
    pub fn device_id(&self) -> &str {
        &self.device_id
    }
    pub fn meta(&self) -> &VaultMeta {
        &self.meta
    }
    pub fn key_bundle(&self) -> &KeyBundle {
        &self.bundle
    }
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }
    pub fn page(&self, id: Uuid) -> Option<&Page> {
        self.pages.get(&id)
    }
    pub fn pages(&self) -> impl Iterator<Item = &Page> {
        self.pages.values()
    }

    /// Find a page by display name or alias (case-insensitive).
    pub fn page_by_name(&self, name: &str) -> Option<&Page> {
        let key = page_key(name);
        if key.is_empty() {
            return None;
        }
        self.pages
            .values()
            .find(|p| p.key == key)
            .or_else(|| self.pages.values().find(|p| p.link_keys().contains(&key)))
    }

    /// All pages, sorted by name.
    pub fn list_pages(&self) -> Vec<PageRef> {
        let mut v: Vec<PageRef> = self.pages.values().map(PageRef::from).collect();
        v.sort_by(|a, b| {
            a.display_name
                .to_lowercase()
                .cmp(&b.display_name.to_lowercase())
                .then(a.id.cmp(&b.id))
        });
        v
    }

    /// Most recently modified pages first.
    pub fn recent_pages(&self, limit: usize) -> Vec<PageRef> {
        let mut v: Vec<PageRef> = self.pages.values().map(PageRef::from).collect();
        v.sort_by_key(|a| std::cmp::Reverse(a.modified_at));
        v.truncate(limit);
        v
    }

    /// The home page: the configured default, else `Index`, else the first page.
    pub fn default_page_id(&self) -> Option<Uuid> {
        self.meta
            .default_page_id
            .filter(|id| self.pages.contains_key(id))
            .or_else(|| self.page_by_name(DEFAULT_PAGE_NAME).map(|p| p.id))
            .or_else(|| self.list_pages().first().map(|p| p.id))
    }

    pub fn stats(&self) -> VaultStats {
        VaultStats {
            pages: self.pages.len(),
            secrets: self.secrets.len(),
            attachments: self.attachments.len(),
            pages_with_detected_secrets: {
                let mut cache = self.cache();
                self.pages
                    .values()
                    .filter(|p| cache.has_detected_secrets(p))
                    .count()
            },
        }
    }

    // ------------------------------------------------------------------ crypto helpers

    fn encrypt_payload(&self, record_id: &str, payload: &RecordPayload) -> Result<Vec<u8>> {
        let plain = Zeroizing::new(serde_json::to_vec(payload)?);
        crypto::encrypt(
            &self.key,
            &plain,
            &crypto::record_aad(&self.vault_id, record_id),
        )
    }

    fn decrypt_payload(&self, record_id: &str, ct: &[u8]) -> Result<RecordPayload> {
        match self.decode_payload(record_id, ct)? {
            Decoded::Known(p) => Ok(*p),
            Decoded::Unknown(kind) => {
                Err(Error::Invalid(format!("unknown record type \"{kind}\"")))
            }
        }
    }

    /// Decrypt and parse a record, telling an authentic record of an unknown
    /// (newer) type apart from a damaged one.
    fn decode_payload(&self, record_id: &str, ct: &[u8]) -> Result<Decoded> {
        let plain = crypto::decrypt(
            &self.key,
            ct,
            &crypto::record_aad(&self.vault_id, record_id),
        )?;
        let payload: RecordPayload = match serde_json::from_slice(&plain) {
            Ok(p) => p,
            Err(e) => {
                return match unknown_kind(&plain) {
                    Some(kind) => Ok(Decoded::Unknown(kind)),
                    None => Err(e.into()),
                }
            }
        };
        // The record id is authenticated (AAD); the id inside must agree.
        let inner = match &payload {
            RecordPayload::Page(p) => p.id.to_string(),
            RecordPayload::Secret(s) => s.id.to_string(),
            RecordPayload::Attachment(a) => a.id.to_string(),
            RecordPayload::Meta(_) => META_RECORD_ID.to_string(),
            RecordPayload::OutlineNode(n) => n.id.clone(),
            RecordPayload::OutlineRev(r) => r.id.clone(),
            RecordPayload::SealedSecret(s) => s.id.clone(),
            RecordPayload::VaultMount(m) => m.id.clone(),
            RecordPayload::VaultDirectory(e) => e.id.clone(),
            RecordPayload::OutlineEditing(m) => m.id.clone(),
        };
        if inner != record_id {
            return Err(Error::Invalid("record id mismatch".into()));
        }
        if matches!(&payload, RecordPayload::VaultMount(_))
            && !record_id.starts_with(VAULT_MOUNT_PREFIX)
        {
            return Err(Error::Invalid(
                "vault mount id must start with mount_".into(),
            ));
        }
        if matches!(&payload, RecordPayload::OutlineEditing(_))
            && !record_id.starts_with(OUTLINE_EDITING_PREFIX)
        {
            return Err(Error::Invalid(
                "outline editing marker id must start with rev_editing_".into(),
            ));
        }
        if matches!(&payload, RecordPayload::VaultDirectory(_))
            && !record_id.starts_with(VAULT_DIR_PREFIX)
        {
            return Err(Error::Invalid(
                "vault directory id must start with vdir_".into(),
            ));
        }
        Ok(Decoded::Known(Box::new(payload)))
    }

    fn row(&self, record_id: &str) -> Result<Option<RecordRow>> {
        Ok(self
            .conn
            .query_row(
                "SELECT updated_at, device_id, deleted, ciphertext, base, dirty FROM records WHERE record_id = ?1",
                params![record_id],
                |r| {
                    Ok(RecordRow {
                        updated_at: r.get(0)?,
                        device_id: r.get(1)?,
                        deleted: r.get::<_, i64>(2)? != 0,
                        ciphertext: r.get(3)?,
                        base: r.get(4)?,
                        dirty: r.get::<_, i64>(5)? != 0,
                    })
                },
            )
            .optional()?)
    }

    #[allow(clippy::too_many_arguments)]
    fn write_row(
        &self,
        record_id: &str,
        updated_at: i64,
        device_id: &str,
        deleted: bool,
        ciphertext: &[u8],
        base: Option<&[u8]>,
        dirty: bool,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO records (record_id, updated_at, device_id, deleted, ciphertext, base, dirty)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(record_id) DO UPDATE SET updated_at = ?2, device_id = ?3, deleted = ?4,
                 ciphertext = ?5, base = ?6, dirty = ?7",
            params![record_id, updated_at, device_id, i64::from(deleted), ciphertext, base, i64::from(dirty)],
        )?;
        Ok(())
    }

    fn next_timestamp(&self, record_id: &str) -> Result<i64> {
        let prev = self.row(record_id)?.map(|r| r.updated_at).unwrap_or(0);
        Ok(now_ms().max(prev + 1))
    }

    /// Local edit: encrypt & store, mark dirty (keeps the existing sync base).
    fn store_local(&self, record_id: &str, payload: &RecordPayload, ts: i64) -> Result<()> {
        let ct = self.encrypt_payload(record_id, payload)?;
        let base = self.row(record_id)?.and_then(|r| r.base);
        self.write_row(
            record_id,
            ts,
            &self.device_id,
            false,
            &ct,
            base.as_deref(),
            true,
        )
    }

    /// Local delete: authenticated tombstone, marked dirty.
    fn store_tombstone(&self, record_id: &str) -> Result<()> {
        let Some(row) = self.row(record_id)? else {
            return Ok(());
        };
        let ts = now_ms().max(row.updated_at + 1);
        let t = crypto::seal_tombstone(&self.key, &self.vault_id, record_id)?;
        self.write_row(
            record_id,
            ts,
            &self.device_id,
            true,
            &t,
            row.base.as_deref(),
            true,
        )
    }

    fn in_transaction<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.conn.execute_batch("BEGIN")?;
        match f(self) {
            Ok(v) => {
                self.conn.execute_batch("COMMIT")?;
                Ok(v)
            }
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                // Memory may be ahead of disk now; re-sync it.
                let _ = self.reload();
                Err(e)
            }
        }
    }

    // ------------------------------------------------------------------ meta

    fn set_meta(&mut self, mut meta: VaultMeta) -> Result<()> {
        let ts = self.next_timestamp(META_RECORD_ID)?;
        meta.updated_at = ts;
        meta.device_id = self.device_id.clone();
        self.store_local(META_RECORD_ID, &RecordPayload::Meta(meta.clone()), ts)?;
        self.meta = meta;
        Ok(())
    }

    pub fn set_vault_name(&mut self, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Error::Invalid("vault name must not be empty".into()));
        }
        let mut m = self.meta.clone();
        m.vault_name = name.to_string();
        self.set_meta(m)
    }

    pub fn set_default_page(&mut self, id: Option<Uuid>) -> Result<()> {
        if let Some(id) = id {
            if !self.pages.contains_key(&id) {
                return Err(Error::NotFound(format!("page {id}")));
            }
        }
        let mut m = self.meta.clone();
        m.default_page_id = id;
        self.set_meta(m)
    }

    // ------------------------------------------------------------------ pages

    fn check_name_free(&self, name: &str, except: Option<Uuid>) -> Result<String> {
        let key = page_key(name);
        if key.is_empty() {
            return Err(Error::Invalid("page name must not be empty".into()));
        }
        if key.starts_with("secret:") || key.starts_with("attachment:") {
            return Err(Error::Invalid(
                "page names can't start with secret: or attachment:".into(),
            ));
        }
        if self
            .pages
            .values()
            .any(|p| p.key == key && Some(p.id) != except)
        {
            return Err(Error::AlreadyExists(format!(
                "a page named \"{}\"",
                name.trim()
            )));
        }
        Ok(key)
    }

    /// Create a new page. Names are unique (case-insensitive).
    pub fn create_page(&mut self, name: &str, body_md: &str) -> Result<Page> {
        self.check_name_free(name, None)?;
        self.save_page(Page::new(name, body_md))
    }

    /// Insert or update a page (name, aliases, categories, body…).
    pub fn save_page(&mut self, mut page: Page) -> Result<Page> {
        normalize_page_fields(&mut page);
        page.key = self.check_name_free(&page.display_name, Some(page.id))?;
        if let Some(existing) = self.pages.get(&page.id) {
            if existing == &page {
                return Ok(page);
            }
            page.created_at = existing.created_at;
        }
        let rid = page.id.to_string();
        let ts = self.next_timestamp(&rid)?;
        page.modified_at = ts;
        page.deleted = false;
        page.device_id = self.device_id.clone();
        self.store_local(&rid, &RecordPayload::Page(page.clone()), ts)?;
        self.index.upsert(&page);
        self.cache().page_changed(self.pages.get(&page.id), &page);
        self.pages.insert(page.id, page.clone());
        Ok(page)
    }

    /// Save an open editor draft of page `edit.id`.
    ///
    /// `expected_rev` is the [`Page::content_rev`] the draft was loaded from
    /// (or last saved as). When the stored page has different content now —
    /// it was changed by sync / live sync, or deleted, while the draft was
    /// open — the stored page is **not** overwritten: the draft is kept as a
    /// new `(Conflict …)` page instead, so neither version is lost. A draft
    /// that already matches the stored content is not saved again.
    /// Without `expected_rev` the draft is saved over the stored page.
    pub fn save_page_edit(
        &mut self,
        edit: PageEdit,
        expected_rev: Option<&str>,
    ) -> Result<PageSaveOutcome> {
        let PageEdit {
            id,
            display_name,
            body_md,
            aliases,
            categories,
        } = edit;
        let Some(current) = self.pages.get(&id).cloned() else {
            if expected_rev.is_none() {
                return Err(Error::NotFound(format!("page {id}")));
            }
            // Deleted elsewhere while the draft was open: keep the draft.
            let mut p = Page::new(&display_name, &body_md);
            p.aliases = aliases;
            p.categories = categories;
            let copy = self.save_conflict_page(p, None)?;
            return Ok(PageSaveOutcome::ConflictCopy {
                original: None,
                copy,
            });
        };
        let mut page = current.clone();
        page.display_name = display_name;
        page.body_md = body_md;
        page.aliases = aliases;
        page.categories = categories;
        if let Some(expected) = expected_rev {
            let stored = current.content_rev();
            if stored != expected {
                let mut normalized = page.clone();
                normalize_page_fields(&mut normalized);
                if normalized.content_rev() == stored {
                    return Ok(PageSaveOutcome::Saved(current));
                }
                let copy = self.save_conflict_page(page, Some(current.id))?;
                return Ok(PageSaveOutcome::ConflictCopy {
                    original: Some(current),
                    copy,
                });
            }
        }
        Ok(PageSaveOutcome::Saved(self.save_page(page)?))
    }

    /// Store `p` as a new `"<title> (Conflict <UTC time>)"` page.
    fn save_conflict_page(&mut self, mut p: Page, original: Option<Uuid>) -> Result<Page> {
        normalize_page_fields(&mut p);
        let stamp = format_utc(now_ms());
        let mut base = format!("{} (Conflict {stamp})", p.display_name);
        if !matches!(
            self.check_name_free(&base, None),
            Ok(_) | Err(Error::AlreadyExists(_))
        ) {
            base = format!("Untitled (Conflict {stamp})");
        }
        let mut name = base.clone();
        let mut i = 2;
        while self.check_name_free(&name, None).is_err() {
            if i > 1000 {
                return Err(Error::Invalid("no free name for the conflict copy".into()));
            }
            name = format!("{base} {i}");
            i += 1;
        }
        p.id = Uuid::new_v4();
        p.display_name = name;
        p.key = page_key(&p.display_name);
        p.conflict_of = original;
        p.aliases.clear();
        p.created_at = now_ms();
        self.save_page(p)
    }

    /// Update only the Markdown body of a page.
    pub fn update_page_body(&mut self, id: Uuid, body_md: &str) -> Result<Page> {
        let mut p = self
            .pages
            .get(&id)
            .cloned()
            .ok_or_else(|| Error::NotFound(format!("page {id}")))?;
        p.body_md = body_md.to_string();
        self.save_page(p)
    }

    /// Delete a page together with its secrets and attachments.
    pub fn delete_page(&mut self, id: Uuid) -> Result<()> {
        if !self.pages.contains_key(&id) {
            return Err(Error::NotFound(format!("page {id}")));
        }
        let secret_ids: Vec<Uuid> = self
            .secrets
            .values()
            .filter(|s| s.page_id == id)
            .map(|s| s.id)
            .collect();
        let att_ids: Vec<Uuid> = self
            .attachments
            .values()
            .filter(|a| a.page_id == id)
            .map(|a| a.id)
            .collect();
        self.in_transaction(|v| {
            for sid in &secret_ids {
                v.store_tombstone(&sid.to_string())?;
            }
            for aid in &att_ids {
                v.store_tombstone(&aid.to_string())?;
            }
            v.store_tombstone(&id.to_string())
        })?;
        for sid in secret_ids {
            if let Some(mut s) = self.secrets.remove(&sid) {
                s.zeroize();
            }
        }
        for aid in att_ids {
            if let Some(mut a) = self.attachments.remove(&aid) {
                a.zeroize();
            }
        }
        if let Some(mut p) = self.pages.remove(&id) {
            p.zeroize();
        }
        self.index.remove(id);
        self.cache().page_removed(id);
        if self.meta.default_page_id == Some(id) {
            self.set_default_page(None)?;
        }
        let mut ui = self.ui_state()?;
        if ui.open_tab_page_ids.contains(&id) || ui.active_tab_page_id == Some(id) {
            ui.open_tab_page_ids.retain(|t| *t != id);
            if ui.active_tab_page_id == Some(id) {
                ui.active_tab_page_id = ui.open_tab_page_ids.first().copied();
            }
            self.set_ui_state(&ui)?;
        }
        Ok(())
    }

    // ------------------------------------------------------------------ wiki

    /// Matcher over every page name and alias.
    ///
    /// Cached; rebuilt only when a page name, alias or auto-link opt-out changes.
    pub fn link_matcher(&self) -> Arc<LinkMatcher> {
        self.cache().matcher(&self.pages)
    }

    /// Links inside arbitrary text (e.g. the editor's unsaved buffer).
    ///
    /// `exclude` is the page being edited: it is never linked to itself and
    /// its `unlinked_words` are skipped for automatic links. Vault-wide link
    /// settings (CamelCase WikiWords, ignored words) apply too.
    pub fn find_links(&self, text: &str, exclude: Option<Uuid>) -> Vec<LinkSpan> {
        let unlinked: &[String] = exclude
            .and_then(|id| self.pages.get(&id))
            .map_or(&[], |p| p.unlinked_words.as_slice());
        let rules = self.link_rules();
        self.link_matcher()
            .find_links_ruled(text, exclude, unlinked, &rules)
    }

    /// Vault-wide auto-link settings from the (synced) vault metadata.
    pub fn link_rules(&self) -> LinkRules {
        LinkRules {
            camelcase: self.meta.autolink_camelcase,
            ignored: self.meta.ignored_autolink_words.clone(),
        }
    }

    fn sync_link_rules(&self) {
        let rules = self.link_rules();
        self.cache().set_rules(rules);
    }

    /// Turn CamelCase WikiWord auto-linking on or off for the whole vault.
    pub fn set_autolink_camelcase(&mut self, on: bool) -> Result<()> {
        let mut m = self.meta.clone();
        m.autolink_camelcase = on;
        self.set_meta(m)?;
        self.sync_link_rules();
        Ok(())
    }

    /// Never auto-link `word` anywhere in the vault (explicit `[[word]]`
    /// links still work).
    pub fn ignore_autolink_word(&mut self, word: &str) -> Result<()> {
        let key = page_key(word);
        if key.is_empty() {
            return Err(Error::Invalid("nothing to ignore".into()));
        }
        let mut m = self.meta.clone();
        if !m.ignored_autolink_words.iter().any(|w| page_key(w) == key) {
            m.ignored_autolink_words.push(key);
            self.set_meta(m)?;
            self.sync_link_rules();
        }
        Ok(())
    }

    /// Undo [`ignore_autolink_word`](Self::ignore_autolink_word).
    pub fn unignore_autolink_word(&mut self, word: &str) -> Result<()> {
        let key = page_key(word);
        let mut m = self.meta.clone();
        let before = m.ignored_autolink_words.len();
        m.ignored_autolink_words.retain(|w| page_key(w) != key);
        if m.ignored_autolink_words.len() != before {
            self.set_meta(m)?;
            self.sync_link_rules();
        }
        Ok(())
    }

    fn update_page_with(&mut self, id: Uuid, f: impl FnOnce(&mut Page)) -> Result<Page> {
        let mut p = self
            .pages
            .get(&id)
            .cloned()
            .ok_or_else(|| Error::NotFound(format!("page {id}")))?;
        f(&mut p);
        self.save_page(p)
    }

    /// Opt a page's title and aliases in or out of *automatic* linking in
    /// other pages (explicit `[[Title]]` links keep working).
    pub fn set_page_no_autolink(&mut self, id: Uuid, no_autolink: bool) -> Result<Page> {
        self.update_page_with(id, |p| p.no_autolink = no_autolink)
    }

    /// Stop `word` (case-insensitive) auto-linking on page `id`.
    pub fn unlink_word_on_page(&mut self, id: Uuid, word: &str) -> Result<Page> {
        let key = page_key(word);
        if key.is_empty() {
            return Err(Error::Invalid("nothing to unlink".into()));
        }
        self.update_page_with(id, |p| {
            if !p.unlinked_words.iter().any(|w| page_key(w) == key) {
                p.unlinked_words.push(key);
            }
        })
    }

    /// Undo [`unlink_word_on_page`](Self::unlink_word_on_page).
    pub fn relink_word_on_page(&mut self, id: Uuid, word: &str) -> Result<Page> {
        let key = page_key(word);
        self.update_page_with(id, |p| p.unlinked_words.retain(|w| page_key(w) != key))
    }

    /// Mark a detected value (by SHA-256 fingerprint) "not a secret" on page `id`.
    pub fn dismiss_secret_on_page(&mut self, id: Uuid, fingerprint: &str) -> Result<Page> {
        let fp = fingerprint.trim().to_ascii_lowercase();
        if fp.len() != 64 || !fp.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(Error::Invalid("invalid secret fingerprint".into()));
        }
        self.update_page_with(id, |p| {
            if !p.dismissed_secrets.contains(&fp) {
                p.dismissed_secrets.push(fp);
            }
        })
    }

    /// Undo "Not a secret" for one value (by SHA-256 fingerprint) on page `id`,
    /// leaving the page's other dismissals alone.
    pub fn undismiss_secret_on_page(&mut self, id: Uuid, fingerprint: &str) -> Result<Page> {
        let fp = fingerprint.trim().to_ascii_lowercase();
        if fp.len() != 64 || !fp.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(Error::Invalid("invalid secret fingerprint".into()));
        }
        self.update_page_with(id, |p| p.dismissed_secrets.retain(|f| *f != fp))
    }

    /// Forget every "not a secret" dismissal on page `id`.
    pub fn clear_dismissed_secrets(&mut self, id: Uuid) -> Result<Page> {
        self.update_page_with(id, |p| p.dismissed_secrets.clear())
    }

    /// Pages linking to `page_id` (auto-links and explicit links), sorted by
    /// name. Served from the cached link graph, so it does not scan the vault.
    pub fn backlinks_for(&self, page_id: Uuid) -> Vec<PageRef> {
        let ids = self.cache().backlink_ids(&self.pages, page_id);
        let mut out: Vec<PageRef> = ids
            .iter()
            .filter_map(|id| self.pages.get(id))
            .map(PageRef::from)
            .collect();
        out.sort_by_key(|r| r.display_name.to_lowercase());
        out
    }

    /// Full-text search over names, aliases, categories and bodies. Secret
    /// values are never indexed and unextracted secrets are masked.
    pub fn search(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        self.index.search(query, limit)
    }

    // ------------------------------------------------------------------ secrets

    pub fn secrets_for(&self, page_id: Uuid) -> Vec<&PageSecret> {
        let mut v: Vec<&PageSecret> = self
            .secrets
            .values()
            .filter(|s| s.page_id == page_id)
            .collect();
        v.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        v
    }

    /// Secrets that no page links to: either the page they belong to is gone
    /// (for example it was deleted on another device) or its text has no
    /// `[[secret:<id>|label]]` reference to them. Never includes values.
    pub fn unlinked_secrets(&self) -> Vec<UnlinkedSecret> {
        let mut out: Vec<UnlinkedSecret> = self
            .secrets
            .values()
            .filter_map(|s| {
                let page = self.pages.get(&s.page_id);
                if page.is_some_and(|p| secrets::body_links_secret(&p.body_md, s.id)) {
                    return None;
                }
                Some(UnlinkedSecret {
                    id: s.id,
                    page_id: s.page_id,
                    label: s.label.clone(),
                    kind: s.kind,
                    page_title: page.map(|p| p.display_name.clone()),
                    created_at: s.created_at,
                })
            })
            .collect();
        out.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        out
    }

    pub fn secret(&self, id: Uuid) -> Option<&PageSecret> {
        self.secrets.get(&id)
    }

    pub fn secret_count(&self) -> usize {
        self.secrets.len()
    }

    fn store_secret(&mut self, mut s: PageSecret) -> Result<PageSecret> {
        if !self.pages.contains_key(&s.page_id) {
            return Err(Error::NotFound(format!("page {}", s.page_id)));
        }
        s.label = secrets::sanitize_label(&s.label);
        let tidy = |v: Option<String>| v.map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        s.username = tidy(s.username.take());
        s.url = tidy(s.url.take());
        let rid = s.id.to_string();
        if let Some(existing) = self.secrets.get(&s.id) {
            s.created_at = existing.created_at;
            s.page_id = existing.page_id;
        }
        let ts = self.next_timestamp(&rid)?;
        s.modified_at = ts;
        s.deleted = false;
        s.device_id = self.device_id.clone();
        self.store_local(&rid, &RecordPayload::Secret(s.clone()), ts)?;
        self.secrets.insert(s.id, s.clone());
        Ok(s)
    }

    /// Add a secret to a page by hand.
    pub fn add_secret(
        &mut self,
        page_id: Uuid,
        label: &str,
        kind: SecretKind,
        value: &str,
        notes: &str,
    ) -> Result<PageSecret> {
        self.add_secret_full(page_id, label, kind, value, notes, None, None)
    }

    /// [`add_secret`](Self::add_secret) with the account name and URL it belongs to.
    #[allow(clippy::too_many_arguments)]
    pub fn add_secret_full(
        &mut self,
        page_id: Uuid,
        label: &str,
        kind: SecretKind,
        value: &str,
        notes: &str,
        username: Option<&str>,
        url: Option<&str>,
    ) -> Result<PageSecret> {
        let mut s = PageSecret::new(page_id, label, kind, value);
        s.notes = notes.to_string();
        s.username = username.map(String::from);
        s.url = url.map(String::from);
        self.store_secret(s)
    }

    /// Update an existing secret (label, kind, value, notes).
    pub fn update_secret(&mut self, s: PageSecret) -> Result<PageSecret> {
        if !self.secrets.contains_key(&s.id) {
            return Err(Error::NotFound(format!("secret {}", s.id)));
        }
        self.store_secret(s)
    }

    pub fn delete_secret(&mut self, id: Uuid) -> Result<()> {
        if !self.secrets.contains_key(&id) {
            return Err(Error::NotFound(format!("secret {id}")));
        }
        self.store_tombstone(&id.to_string())?;
        if let Some(mut s) = self.secrets.remove(&id) {
            s.zeroize();
        }
        Ok(())
    }

    /// Scan a stored page for unextracted secrets.
    pub fn detect_secrets(&self, page_id: Uuid) -> Result<Vec<SecretCandidate>> {
        let p = self
            .pages
            .get(&page_id)
            .ok_or_else(|| Error::NotFound(format!("page {page_id}")))?;
        Ok(secrets::detect_secrets_titled(
            &p.body_md,
            &p.dismissed_secrets,
            &p.display_name,
        ))
    }

    /// Move a detected secret out of the page body into the page's encrypted
    /// Secrets drawer, leaving a `[[secret:<id>|<label>]]` placeholder.
    pub fn extract_secret_from_page(
        &mut self,
        page_id: Uuid,
        candidate: &SecretCandidate,
        label: &str,
    ) -> Result<PageSecret> {
        self.extract_secret_with(page_id, candidate, &SecretMeta::default(), label)
    }

    /// [`extract_secret_from_page`](Self::extract_secret_from_page) with
    /// user-edited label / username / URL / notes / kind / value.
    pub fn extract_secret_with(
        &mut self,
        page_id: Uuid,
        candidate: &SecretCandidate,
        meta: &SecretMeta,
        label: &str,
    ) -> Result<PageSecret> {
        let mut page = self
            .pages
            .get(&page_id)
            .cloned()
            .ok_or_else(|| Error::NotFound(format!("page {page_id}")))?;
        let secret = secrets::extract_from_page_with(&mut page, candidate, meta, label)?;
        self.in_transaction(|v| {
            let s = v.store_secret(secret)?;
            v.save_page(page)?;
            Ok(s)
        })
    }

    /// Extract every detected secret on a page (labels = suggestions).
    pub fn extract_all_secrets(&mut self, page_id: Uuid) -> Result<Vec<PageSecret>> {
        let mut out = Vec::new();
        // Extract back-to-front so earlier spans stay valid.
        let mut cands = self.detect_secrets(page_id)?;
        cands.reverse();
        for c in cands {
            let label = c.suggested_label.clone();
            out.push(self.extract_secret_from_page(page_id, &c, &label)?);
        }
        out.reverse();
        Ok(out)
    }

    // ------------------------------------------------------------------ attachments

    pub fn attachments_for(&self, page_id: Uuid) -> Vec<AttachmentInfo> {
        let mut v: Vec<AttachmentInfo> = self
            .attachments
            .values()
            .filter(|a| a.page_id == page_id)
            .map(Attachment::info)
            .collect();
        v.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then(a.filename.cmp(&b.filename))
        });
        v
    }

    pub fn attachment(&self, id: Uuid) -> Option<&Attachment> {
        self.attachments.get(&id)
    }

    pub fn attachment_count(&self) -> usize {
        self.attachments.len()
    }

    fn store_attachment(&mut self, mut a: Attachment) -> Result<AttachmentInfo> {
        if a.data.len() > MAX_ATTACHMENT_BYTES {
            return Err(Error::Invalid(format!(
                "attachment is larger than {} MiB",
                MAX_ATTACHMENT_BYTES / (1024 * 1024)
            )));
        }
        if !self.pages.contains_key(&a.page_id) {
            return Err(Error::NotFound(format!("page {}", a.page_id)));
        }
        let rid = a.id.to_string();
        let ts = self.next_timestamp(&rid)?;
        a.modified_at = ts;
        a.deleted = false;
        a.device_id = self.device_id.clone();
        self.store_local(&rid, &RecordPayload::Attachment(a.clone()), ts)?;
        let info = a.info();
        self.attachments.insert(a.id, a);
        Ok(info)
    }

    pub fn add_attachment(
        &mut self,
        page_id: Uuid,
        filename: &str,
        mime_type: &str,
        data: Vec<u8>,
    ) -> Result<AttachmentInfo> {
        self.store_attachment(Attachment::new(page_id, filename, mime_type, data))
    }

    pub fn delete_attachment(&mut self, id: Uuid) -> Result<()> {
        if !self.attachments.contains_key(&id) {
            return Err(Error::NotFound(format!("attachment {id}")));
        }
        self.store_tombstone(&id.to_string())?;
        if let Some(mut a) = self.attachments.remove(&id) {
            a.zeroize();
        }
        Ok(())
    }

    // ------------------------------------------------------------------ bulk import

    /// Insert many records in one transaction (used by the `.vpdoc` importer).
    /// Page names that clash get a ` (2)`, ` (3)`… suffix. Original
    /// created/modified dates are preserved.
    pub fn import_batch(
        &mut self,
        pages: Vec<Page>,
        secrets_in: Vec<PageSecret>,
        attachments: Vec<Attachment>,
    ) -> Result<usize> {
        let n = pages.len();
        self.in_transaction(|v| {
            for mut p in pages {
                let base = p.display_name.trim().to_string();
                let base = if base.is_empty() {
                    "Untitled".to_string()
                } else {
                    base
                };
                let mut name = base.clone();
                let mut i = 2;
                while v.check_name_free(&name, Some(p.id)).is_err() {
                    name = format!("{base} ({i})");
                    i += 1;
                }
                p.display_name = name;
                p.key = page_key(&p.display_name);
                p.device_id = v.device_id.clone();
                p.deleted = false;
                let rid = p.id.to_string();
                let ts = v.next_timestamp(&rid)?;
                v.store_local(&rid, &RecordPayload::Page(p.clone()), ts)?;
                v.index.upsert(&p);
                v.cache().page_changed(v.pages.get(&p.id), &p);
                v.pages.insert(p.id, p);
            }
            for s in secrets_in {
                v.store_secret(s)?;
            }
            for a in attachments {
                v.store_attachment(a)?;
            }
            Ok(())
        })?;
        Ok(n)
    }

    // ------------------------------------------------------------------ backup / keys / password

    /// Write a consistent, still fully encrypted copy of this vault file to
    /// `dest` (SQLite `VACUUM INTO`). Refuses to overwrite an existing file.
    pub fn backup_to(&self, dest: impl AsRef<Path>) -> Result<()> {
        let dest = dest.as_ref();
        if dest.exists() {
            return Err(Error::AlreadyExists(dest.display().to_string()));
        }
        let tmp = dest.with_extension("rvaultwiki-backup-tmp");
        let _ = std::fs::remove_file(&tmp);
        create_private_file(&tmp)?;
        let tmp_str = tmp
            .to_str()
            .ok_or_else(|| Error::Invalid("backup path is not valid UTF-8".into()))?;
        self.conn.execute("VACUUM INTO ?1", params![tmp_str])?;
        let check = Connection::open(&tmp)?;
        let ok: (String, i64) = check.query_row(
            "SELECT (SELECT vault_id FROM header WHERE id = 1), (SELECT COUNT(*) FROM records)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        drop(check);
        if ok.0 != self.vault_id || ok.1 != self.raw_record_count()? {
            let _ = std::fs::remove_file(&tmp);
            return Err(Error::Invalid("backup verification failed".into()));
        }
        restrict_permissions(&tmp)?;
        std::fs::rename(&tmp, dest)?;
        Ok(())
    }

    /// Read a vault file's id without unlocking it (the id is not secret).
    pub fn peek_vault_id(path: impl AsRef<Path>) -> Result<String> {
        let path = path.as_ref();
        if !path.exists() {
            return Err(Error::NotFound(path.display().to_string()));
        }
        let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.query_row("SELECT vault_id FROM header WHERE id = 1", [], |r| r.get(0))
            .optional()?
            .ok_or_else(|| Error::Invalid("not an rVaultWiki vault".into()))
    }

    /// The raw data key, for storing in the OS keychain ("Quick Unlock").
    pub fn export_data_key(&self) -> Zeroizing<Vec<u8>> {
        Zeroizing::new(self.key.as_bytes().to_vec())
    }

    /// Check `password` against this open vault's master password (changes nothing).
    /// Used to guard destructive actions such as deleting the vault from this device.
    pub fn verify_password(&self, password: &str) -> Result<()> {
        let k = self.bundle.unlock(password)?;
        // Constant-time comparison of the two data keys.
        let (a, b) = (k.as_bytes(), self.key.as_bytes());
        let same =
            a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0;
        if same {
            Ok(())
        } else {
            Err(Error::WrongPassword)
        }
    }

    /// Delete a **closed** vault file and its SQLite side files (`-wal`, `-shm`,
    /// `-journal`) when they exist. Missing files are fine (idempotent). The caller must
    /// have dropped every [`Vault`] on the file and checked the path is one of the app's vaults.
    pub fn delete_closed_vault_file(path: impl AsRef<Path>) -> Result<()> {
        let path = path.as_ref();
        if path.extension().and_then(|e| e.to_str()) != Some("vault") {
            return Err(Error::Invalid("not a vault file".into()));
        }
        let remove = |p: &Path| match std::fs::remove_file(p) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(Error::Io(e)),
        };
        remove(path)?;
        for suffix in ["-wal", "-shm", "-journal"] {
            let mut side = path.as_os_str().to_os_string();
            side.push(suffix);
            remove(Path::new(&side))?;
        }
        Ok(())
    }

    /// Re-wrap the data key under a new master password (records untouched).
    pub fn change_password(&mut self, old: &str, new: &str) -> Result<()> {
        if new.chars().count() < 4 {
            return Err(Error::Invalid(
                "master password must be at least 4 characters".into(),
            ));
        }
        let k = self.bundle.unlock(old)?;
        if k.as_bytes() != self.key.as_bytes() {
            return Err(Error::WrongPassword);
        }
        let bundle = KeyBundle::create(
            &self.vault_id,
            new,
            KdfParams::with_cost(
                self.bundle.kdf.m_cost,
                self.bundle.kdf.t_cost,
                self.bundle.kdf.p_cost,
            ),
            &self.key,
        )?;
        self.conn.execute(
            "UPDATE header SET keybundle = ?1 WHERE id = 1",
            params![serde_json::to_string(&bundle)?],
        )?;
        self.bundle = bundle;
        self.del_local("keyring_pushed")?;
        Ok(())
    }

    // ------------------------------------------------------------------ invite adoption

    /// Adopt a server-minted sync invite: the vault takes the invite's
    /// `vault_id`, stores the server URL and token, and queues every record
    /// (pages, secrets, attachments, tombstones, vault metadata) plus the key
    /// bundle for the very first push.
    ///
    /// `vault_id` is bound into the key bundle, every record ciphertext, every
    /// tombstone and the encrypted local settings as AEAD associated data, so
    /// a plain header update would make the vault unreadable. Adoption
    /// therefore re-seals everything under the new id inside **one SQLite
    /// transaction** (all-or-nothing) and needs the master password to
    /// re-wrap the data key. A second device that joins the new `vault_id`
    /// with the same password then reads everything like any synced vault.
    ///
    /// Refuses while sync is still configured, so a connected vault is never
    /// silently re-homed (turn sync off first).
    pub fn adopt_sync_invite(&mut self, invite: &SyncInvite, password: &str) -> Result<()> {
        if self.sync_config()?.is_some() {
            return Err(Error::Invalid(
                "This vault is already connected to a sync server. Turn sync off in Settings → Sync first, or use another vault for this invite.".into(),
            ));
        }
        let cfg = invite.sync_config();
        validate_server_url(&cfg.server_url)?;
        if !valid_vault_id(&invite.vault_id) {
            return Err(Error::Invalid("invalid vault id".into()));
        }
        if cfg.token.is_empty() {
            return Err(Error::Invalid("the sync token is empty".into()));
        }
        // The password must really be this vault's (it re-wraps the data key).
        let k = self.bundle.unlock(password)?;
        if k.as_bytes() != self.key.as_bytes() {
            return Err(Error::WrongPassword);
        }
        let old_id = self.vault_id.clone();
        let new_id = invite.vault_id.clone();

        // Re-seal everything in memory first, so a failure changes nothing.
        let rows: Vec<(String, bool, Vec<u8>)> = {
            let mut stmt = self
                .conn
                .prepare("SELECT record_id, deleted, ciphertext FROM records")?;
            let rows =
                stmt.query_map([], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0, r.get(2)?)))?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        let mut resealed: Vec<(String, Vec<u8>)> = Vec::with_capacity(rows.len());
        for (id, deleted, ct) in rows {
            let new_ct = if deleted {
                if !crypto::verify_tombstone(&self.key, &old_id, &id, &ct) {
                    return Err(Error::Invalid(format!(
                        "record {id} failed verification; refusing to re-home this vault"
                    )));
                }
                crypto::seal_tombstone(&self.key, &new_id, &id)?
            } else {
                let plain = crypto::decrypt(&self.key, &ct, &crypto::record_aad(&old_id, &id))?;
                crypto::encrypt(&self.key, &plain, &crypto::record_aad(&new_id, &id))?
            };
            resealed.push((id, new_ct));
        }
        // Encrypted local settings that are bound to the vault id too.
        let ui_resealed = match self.get_local("ui_state")? {
            Some(ct) => {
                let plain = crypto::decrypt(
                    &self.key,
                    &ct,
                    &crypto::record_aad(&old_id, UI_STATE_AAD_ID),
                )?;
                Some(crypto::encrypt(
                    &self.key,
                    &plain,
                    &crypto::record_aad(&new_id, UI_STATE_AAD_ID),
                )?)
            }
            None => None,
        };
        let bundle = KeyBundle::create(
            &new_id,
            password,
            KdfParams::with_cost(
                self.bundle.kdf.m_cost,
                self.bundle.kdf.t_cost,
                self.bundle.kdf.p_cost,
            ),
            &self.key,
        )?;
        let cfg_plain = Zeroizing::new(serde_json::to_vec(&cfg)?);
        let cfg_ct = crypto::encrypt(
            &self.key,
            &cfg_plain,
            &crypto::record_aad(&new_id, SYNC_CONFIG_AAD_ID),
        )?;
        let bundle_json = serde_json::to_string(&bundle)?;

        self.conn.execute_batch("BEGIN")?;
        let res = (|| -> Result<()> {
            for (id, ct) in &resealed {
                // base = NULL, dirty = 1: the first sync pushes every record.
                self.conn.execute(
                    "UPDATE records SET ciphertext = ?1, base = NULL, dirty = 1 WHERE record_id = ?2",
                    params![ct, id],
                )?;
            }
            self.conn.execute(
                "UPDATE header SET vault_id = ?1, keybundle = ?2 WHERE id = 1",
                params![new_id, bundle_json],
            )?;
            self.conn.execute(
                "DELETE FROM local_state WHERE key IN ('last_seq', 'keyring_pushed', 'remote_keybundle')",
                [],
            )?;
            if let Some(ct) = &ui_resealed {
                self.set_local("ui_state", ct)?;
            }
            self.set_local("sync_config", &cfg_ct)
        })();
        match res {
            Ok(()) => self.conn.execute_batch("COMMIT")?,
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                return Err(e);
            }
        }
        self.vault_id = new_id;
        self.bundle = bundle;
        Ok(())
    }

    // ------------------------------------------------------------------ local state

    fn get_local(&self, key: &str) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn
            .query_row(
                "SELECT value FROM local_state WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?)
    }
    fn set_local(&self, key: &str, value: &[u8]) -> Result<()> {
        self.conn.execute(
            "INSERT INTO local_state (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
            params![key, value],
        )?;
        Ok(())
    }
    fn del_local(&self, key: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM local_state WHERE key = ?1", params![key])?;
        Ok(())
    }

    pub(crate) fn get_local_encrypted<T: serde::de::DeserializeOwned>(
        &self,
        key: &str,
        aad_id: &str,
    ) -> Result<Option<T>> {
        match self.get_local(key)? {
            None => Ok(None),
            Some(ct) => {
                let plain =
                    crypto::decrypt(&self.key, &ct, &crypto::record_aad(&self.vault_id, aad_id))?;
                Ok(Some(serde_json::from_slice(&plain)?))
            }
        }
    }

    pub(crate) fn set_local_encrypted<T: Serialize>(
        &self,
        key: &str,
        aad_id: &str,
        value: &T,
    ) -> Result<()> {
        let plain = Zeroizing::new(serde_json::to_vec(value)?);
        let ct = crypto::encrypt(
            &self.key,
            &plain,
            &crypto::record_aad(&self.vault_id, aad_id),
        )?;
        self.set_local(key, &ct)
    }

    /// Open tabs etc. for this device (encrypted, never synced). Ids of pages
    /// that no longer exist are dropped.
    pub fn ui_state(&self) -> Result<UiState> {
        let mut ui: UiState = self
            .get_local_encrypted("ui_state", UI_STATE_AAD_ID)?
            .unwrap_or_default();
        ui.open_tab_page_ids
            .retain(|id| self.pages.contains_key(id));
        let mut seen = std::collections::HashSet::new();
        ui.open_tab_page_ids.retain(|id| seen.insert(*id));
        if ui
            .active_tab_page_id
            .is_some_and(|id| !ui.open_tab_page_ids.contains(&id))
        {
            ui.active_tab_page_id = ui.open_tab_page_ids.first().copied();
        }
        Ok(ui)
    }

    pub fn set_ui_state(&mut self, ui: &UiState) -> Result<()> {
        let mut ui = ui.clone();
        ui.auto_lock_minutes = crate::autolock::clamp_minutes(ui.auto_lock_minutes);
        ui.secret_unlock_minutes = crate::autolock::clamp_minutes(ui.secret_unlock_minutes);
        self.set_local_encrypted("ui_state", UI_STATE_AAD_ID, &ui)
    }

    /// Sync server URL + token, encrypted with the vault key.
    pub fn sync_config(&self) -> Result<Option<SyncConfig>> {
        self.get_local_encrypted("sync_config", SYNC_CONFIG_AAD_ID)
    }

    pub fn set_sync_config(&mut self, cfg: &SyncConfig) -> Result<()> {
        self.set_local_encrypted("sync_config", SYNC_CONFIG_AAD_ID, cfg)
    }

    pub fn clear_sync_config(&mut self) -> Result<()> {
        self.del_local("sync_config")
    }

    pub fn last_seq(&self) -> Result<i64> {
        Ok(self
            .get_local("last_seq")?
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|s| s.parse().ok())
            .unwrap_or(0))
    }

    pub fn set_last_seq(&mut self, seq: i64) -> Result<()> {
        self.set_local("last_seq", seq.to_string().as_bytes())
    }

    // ------------------------------------------------------------------ sync plumbing

    /// Envelopes for every locally changed record (plus the key bundle once).
    pub fn pending_envelopes(&self) -> Result<Vec<Envelope>> {
        let mut stmt = self.conn.prepare(
            "SELECT record_id, updated_at, device_id, deleted, ciphertext FROM records WHERE dirty = 1 ORDER BY updated_at",
        )?;
        let mut out: Vec<Envelope> = stmt
            .query_map([], |r| {
                Ok(Envelope {
                    record_id: r.get(0)?,
                    updated_at: r.get(1)?,
                    device_id: r.get(2)?,
                    deleted: r.get::<_, i64>(3)? != 0,
                    ciphertext: crypto::b64(&r.get::<_, Vec<u8>>(4)?),
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        // Never push a row that is damaged locally: other devices would reject
        // it. (A record of a newer, unknown kind is authentic and stays.)
        out.retain(|e| {
            !self
                .unreadable
                .iter()
                .any(|u| !u.unknown_kind && u.record_id == e.record_id)
        });
        if self.get_local("keyring_pushed")?.is_none() {
            out.insert(
                0,
                Envelope {
                    record_id: KEYRING_RECORD_ID.into(),
                    updated_at: now_ms(),
                    device_id: self.device_id.clone(),
                    deleted: false,
                    ciphertext: crypto::b64(serde_json::to_string(&self.bundle)?.as_bytes()),
                },
            );
        }
        Ok(out)
    }

    /// Mark envelopes as successfully pushed: they become the new sync base.
    pub fn mark_pushed(&mut self, envs: &[Envelope]) -> Result<()> {
        self.in_transaction(|v| {
            for e in envs {
                if e.record_id == KEYRING_RECORD_ID {
                    v.set_local("keyring_pushed", b"1")?;
                    continue;
                }
                let ct = crypto::unb64(&e.ciphertext)?;
                v.conn.execute(
                    "UPDATE records SET dirty = 0, base = ciphertext
                     WHERE record_id = ?1 AND ciphertext = ?2 AND updated_at = ?3",
                    params![e.record_id, ct, e.updated_at],
                )?;
            }
            Ok(())
        })
    }

    /// Apply envelopes pulled from the server (in `seq` order).
    pub fn apply_remote(&mut self, envs: &[Envelope]) -> Result<ApplyReport> {
        let mut rep = ApplyReport::default();
        self.conn.execute_batch("BEGIN")?;
        let res = (|| -> Result<()> {
            for (i, e) in envs.iter().enumerate() {
                let before = rep.rejected;
                self.apply_one(e, &mut rep)?;
                if rep.rejected > before && rep.first_rejected.is_none() {
                    rep.first_rejected = Some(i);
                }
            }
            Ok(())
        })();
        match res {
            Ok(()) => self.conn.execute_batch("COMMIT")?,
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                return Err(e);
            }
        }
        self.reload()?;
        Ok(rep)
    }

    fn apply_one(&mut self, e: &Envelope, rep: &mut ApplyReport) -> Result<()> {
        if e.record_id == KEYRING_RECORD_ID {
            if let Ok(bytes) = crypto::unb64(&e.ciphertext) {
                if let Ok(kb) = serde_json::from_slice::<KeyBundle>(&bytes) {
                    if kb.vault_id == self.vault_id {
                        if kb == self.bundle {
                            self.set_local("keyring_pushed", b"1")?;
                        } else {
                            // Password changed on another device (or ours is newer).
                            self.set_local("remote_keybundle", &bytes)?;
                        }
                    }
                }
            }
            return Ok(());
        }
        let Ok(remote_ct) = crypto::unb64(&e.ciphertext) else {
            rep.rejected += 1;
            return Ok(());
        };
        // Authenticate before accepting anything. Deletions must carry a sealed
        // tombstone, otherwise the server could erase records by flipping a flag.
        let remote = if e.deleted {
            if !crypto::verify_tombstone(&self.key, &self.vault_id, &e.record_id, &remote_ct) {
                rep.rejected += 1;
                return Ok(());
            }
            None
        } else {
            match self.decode_payload(&e.record_id, &remote_ct) {
                Ok(Decoded::Known(p)) => Some(*p),
                Ok(Decoded::Unknown(_)) => {
                    // Authentic, but a record type from a newer app version:
                    // keep it as it is (a newer version reads it); there is
                    // nothing this version can merge. Local unsynced changes
                    // to the same record (not possible today) are kept.
                    match self.row(&e.record_id)? {
                        Some(local) if local.dirty => rep.conflicts += 1,
                        _ => {
                            self.write_row(
                                &e.record_id,
                                e.updated_at,
                                &e.device_id,
                                false,
                                &remote_ct,
                                Some(&remote_ct),
                                false,
                            )?;
                            rep.applied += 1;
                        }
                    }
                    return Ok(());
                }
                Err(_) => {
                    rep.rejected += 1;
                    return Ok(());
                }
            }
        };
        let take_remote = |me: &Self| -> Result<()> {
            me.write_row(
                &e.record_id,
                e.updated_at,
                &e.device_id,
                e.deleted,
                &remote_ct,
                if e.deleted { None } else { Some(&remote_ct) },
                false,
            )
        };
        let is_rev = matches!(remote, Some(RecordPayload::OutlineRev(_)));
        let Some(local) = self.row(&e.record_id)? else {
            take_remote(self)?;
            if is_rev {
                self.record_rev_arrival(&e.record_id)?;
            }
            rep.applied += 1;
            return Ok(());
        };
        let is_sealed_secret = e.record_id.starts_with(SEALED_SECRET_PREFIX);
        if !local.dirty {
            if is_sealed_secret && local.deleted && !e.deleted {
                // Consumed sealed secrets are tombstone-wins and cannot be resurrected by stale copies.
                return Ok(());
            }
            if local.ciphertext != remote_ct || local.deleted != e.deleted {
                take_remote(self)?;
                if is_rev {
                    self.record_rev_arrival(&e.record_id)?;
                }
                rep.applied += 1;
            }
            return Ok(());
        }
        // ---- local has unsynced changes ----
        if !e.deleted && local.base.as_deref() == Some(remote_ct.as_slice()) {
            return Ok(()); // remote is our own already-known base
        }
        match (local.deleted, remote) {
            (true, None) => {
                take_remote(self)?;
                rep.applied += 1;
            }
            (true, Some(remote)) => {
                if is_sealed_secret {
                    // Consumed sealed secrets are tombstone-wins; keep our local tombstone.
                    rep.conflicts += 1;
                    return Ok(());
                }
                // We deleted, they edited -> keep their edit (never lose notes).
                take_remote(self)?;
                if let RecordPayload::OutlineNode(ref remote_node) = remote {
                    if self.store_outline_tombstone_conflict_rev(
                        remote_node,
                        &local.device_id,
                        local.updated_at,
                    )? {
                        rep.conflict_copies += 1;
                    }
                } else if matches!(remote, RecordPayload::OutlineRev(_)) {
                    self.record_rev_arrival(&e.record_id)?;
                }
                rep.applied += 1;
                rep.conflicts += 1;
            }
            (false, None) => {
                if is_sealed_secret {
                    // Consumed sealed secrets are tombstone-wins; accept remote tombstone.
                    take_remote(self)?;
                    rep.applied += 1;
                    return Ok(());
                }
                // They deleted, we edited -> keep ours (stays dirty, re-pushed).
                if let Ok(RecordPayload::OutlineNode(local_node)) =
                    self.decrypt_payload(&e.record_id, &local.ciphertext)
                {
                    if self.store_outline_tombstone_conflict_rev(
                        &local_node,
                        &e.device_id,
                        e.updated_at,
                    )? {
                        rep.conflict_copies += 1;
                    }
                }
                rep.conflicts += 1;
            }
            (false, Some(remote)) => {
                let Ok(local_payload) = self.decrypt_payload(&e.record_id, &local.ciphertext)
                else {
                    take_remote(self)?;
                    if is_rev {
                        self.record_rev_arrival(&e.record_id)?;
                    }
                    rep.applied += 1;
                    return Ok(());
                };
                if content_value(&local_payload)? == content_value(&remote)? {
                    take_remote(self)?;
                    if is_rev {
                        self.record_rev_arrival(&e.record_id)?;
                    }
                    return Ok(());
                }
                match (local_payload, remote) {
                    (
                        RecordPayload::OutlineNode(local_node),
                        RecordPayload::OutlineNode(remote_node),
                    ) => {
                        rep.conflicts += 1;
                        // Delete-vs-edit always preserves the non-deleted edited node.
                        let local_wins = if local_node.deleted != remote_node.deleted {
                            !local_node.deleted
                        } else {
                            (local.updated_at, local.device_id.as_str())
                                > (e.updated_at, e.device_id.as_str())
                        };
                        let (winner, loser) = if local_wins {
                            self.write_row(
                                &e.record_id,
                                local.updated_at,
                                &local.device_id,
                                false,
                                &local.ciphertext,
                                Some(&remote_ct),
                                true,
                            )?;
                            (local_node, remote_node)
                        } else {
                            take_remote(self)?;
                            rep.applied += 1;
                            (remote_node, local_node)
                        };
                        if self.store_outline_conflict_rev(&winner, &loser)? {
                            rep.conflict_copies += 1;
                        }
                    }
                    (RecordPayload::OutlineRev(_), RecordPayload::OutlineRev(_)) => {
                        // Revisions are append-only; LWW without spawning conflict copies.
                        if (local.updated_at, local.device_id.as_str())
                            <= (e.updated_at, e.device_id.as_str())
                        {
                            take_remote(self)?;
                            self.record_rev_arrival(&e.record_id)?;
                            rep.applied += 1;
                        }
                    }
                    (local_payload, remote) => {
                        rep.conflicts += 1;
                        let local_wins = (local.updated_at, local.device_id.as_str())
                            > (e.updated_at, e.device_id.as_str());
                        let loser = if local_wins {
                            self.write_row(
                                &e.record_id,
                                local.updated_at,
                                &local.device_id,
                                false,
                                &local.ciphertext,
                                Some(&remote_ct),
                                true,
                            )?;
                            remote
                        } else {
                            take_remote(self)?;
                            rep.applied += 1;
                            local_payload
                        };
                        if self.store_conflict_copy(loser)? {
                            rep.conflict_copies += 1;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Preserve the losing side of a page / secret conflict as a new record so
    /// no edit is ever silently lost.
    fn store_conflict_copy(&mut self, loser: RecordPayload) -> Result<bool> {
        let stamp = format_utc(now_ms());
        let payload = match loser {
            RecordPayload::Page(mut p) => {
                let original = p.id;
                let base = format!("{} (Conflict {stamp})", p.display_name);
                let mut name = base.clone();
                let mut i = 2;
                while self.page_name_taken_on_disk(&name)? {
                    name = format!("{base} {i}");
                    i += 1;
                }
                p.id = Uuid::new_v4();
                p.display_name = name;
                p.key = page_key(&p.display_name);
                p.conflict_of = Some(original);
                p.aliases.clear();
                RecordPayload::Page(p)
            }
            RecordPayload::Secret(mut s) => {
                s.id = Uuid::new_v4();
                s.label = secrets::sanitize_label(&format!("{} (Conflict {stamp})", s.label));
                RecordPayload::Secret(s)
            }
            // Attachments and vault metadata: last write wins.
            RecordPayload::Attachment(_)
            | RecordPayload::Meta(_)
            | RecordPayload::OutlineNode(_)
            | RecordPayload::OutlineRev(_)
            | RecordPayload::SealedSecret(_)
            | RecordPayload::VaultMount(_)
            | RecordPayload::VaultDirectory(_)
            | RecordPayload::OutlineEditing(_) => return Ok(false),
        };
        let ts = now_ms();
        let payload = match payload {
            RecordPayload::Page(mut p) => {
                p.modified_at = ts;
                p.device_id = self.device_id.clone();
                RecordPayload::Page(p)
            }
            RecordPayload::Secret(mut s) => {
                s.modified_at = ts;
                s.device_id = self.device_id.clone();
                RecordPayload::Secret(s)
            }
            other => other,
        };
        let rid = match &payload {
            RecordPayload::Page(p) => p.id.to_string(),
            RecordPayload::Secret(s) => s.id.to_string(),
            _ => return Ok(false),
        };
        let ct = self.encrypt_payload(&rid, &payload)?;
        self.write_row(&rid, ts, &self.device_id, false, &ct, None, true)?;
        Ok(true)
    }

    /// Page-name check against the database (memory may be stale mid-merge).
    fn page_name_taken_on_disk(&self, name: &str) -> Result<bool> {
        let key = page_key(name);
        let mut stmt = self
            .conn
            .prepare("SELECT record_id, ciphertext FROM records WHERE deleted = 0")?;
        let rows: Vec<(String, Vec<u8>)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<_, _>>()?;
        for (id, ct) in rows {
            if id == KEYRING_RECORD_ID
                || id == META_RECORD_ID
                || id.starts_with(OUTLINE_REV_PREFIX)
                || id.starts_with(SEALED_SECRET_PREFIX)
                || id.starts_with(VAULT_MOUNT_PREFIX)
                || id.starts_with(VAULT_DIR_PREFIX)
            {
                continue;
            }
            if let Ok(RecordPayload::Page(p)) = self.decrypt_payload(&id, &ct) {
                if p.key == key {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    // ------------------------------------------------------------------ outline

    pub fn outline_node(&self, id: &str) -> Option<&OutlineNode> {
        self.outline_nodes.get(id)
    }

    pub fn outline_nodes(&self) -> impl Iterator<Item = &OutlineNode> {
        self.outline_nodes.values()
    }

    pub fn outline_roots(&self, include_deleted: bool) -> Vec<&OutlineNode> {
        let mut roots: Vec<&OutlineNode> = self
            .outline_nodes
            .values()
            .filter(|n| n.is_root() && (include_deleted || !n.deleted))
            .collect();
        roots.sort_by(|a, b| outline::cmp_outline_siblings(a, b));
        roots
    }

    pub fn outline_tree(&self, outline_id: Option<&str>, include_deleted: bool) -> OutlineTree {
        let all: Vec<&OutlineNode> = self.outline_nodes.values().collect();
        outline::build_outline_tree(&all, outline_id, include_deleted)
    }

    pub fn search_outline(&self, query: &str, limit: usize) -> Vec<OutlineSearchHit> {
        self.index.search_outline(query, limit)
    }

    /// Mark this vault as outline-enabled (`outline_version = Some(OUTLINE_FORMAT_VERSION)`).
    pub fn enable_outlines(&mut self) -> Result<()> {
        self.check_outline_writable()?;
        if self.meta.outline_version.is_none() {
            let ts = now_ms();
            let mut meta = self.meta.clone();
            meta.outline_version = Some(OUTLINE_FORMAT_VERSION);
            meta.updated_at = ts;
            meta.device_id = self.device_id.clone();
            self.store_local(META_RECORD_ID, &RecordPayload::Meta(meta.clone()), ts)?;
            self.meta = meta;
        }
        Ok(())
    }

    /// Check that this vault's `outline_version` is supported for writing.
    pub fn check_outline_writable(&self) -> Result<()> {
        if let Some(ver) = self.meta.outline_version {
            if ver > OUTLINE_FORMAT_VERSION {
                return Err(Error::Invalid(format!(
                    "vault outline format version {ver} is newer than supported version {OUTLINE_FORMAT_VERSION}; upgrade rVaultWiki before editing outlines"
                )));
            }
        }
        Ok(())
    }

    fn ensure_outline_version_in_tx(&mut self, ts: i64) -> Result<()> {
        self.check_outline_writable()?;
        if self.meta.outline_version.is_none() {
            let mut meta = self.meta.clone();
            meta.outline_version = Some(OUTLINE_FORMAT_VERSION);
            meta.updated_at = ts;
            meta.device_id = self.device_id.clone();
            self.store_local(META_RECORD_ID, &RecordPayload::Meta(meta.clone()), ts)?;
            self.meta = meta;
        }
        Ok(())
    }

    fn outline_text_warnings(text: &str) -> Vec<String> {
        let mut warnings = outline::concision_warnings(text);
        if !secrets::detect_secrets(text).is_empty() {
            warnings.push(
                "secret: text appears to contain a credential or API key; avoid storing plaintext secrets in outline nodes"
                    .into(),
            );
        }
        warnings
    }

    fn is_outline_descendant(&self, candidate_id: &str, ancestor_id: &str) -> bool {
        let mut cur = Some(candidate_id);
        let mut hops = 0usize;
        let max_hops = self.outline_nodes.len() + 1;
        while let Some(id) = cur {
            if id == ancestor_id {
                return true;
            }
            hops += 1;
            if hops > max_hops {
                break;
            }
            cur = self
                .outline_nodes
                .get(id)
                .and_then(|n| n.parent_id.as_deref());
        }
        false
    }

    fn compute_sibling_order_key(
        &self,
        parent_id: Option<&str>,
        exclude_id: Option<&str>,
        before_id: Option<&str>,
        after_id: Option<&str>,
    ) -> Result<String> {
        if before_id.is_some() && after_id.is_some() {
            return Err(Error::Invalid(
                "specify at most one of --before or --after".into(),
            ));
        }
        let mut siblings: Vec<&OutlineNode> = self
            .outline_nodes
            .values()
            .filter(|n| {
                !n.deleted
                    && n.parent_id.as_deref() == parent_id
                    && exclude_id.is_none_or(|ex| n.id != ex)
            })
            .collect();
        siblings.sort_by(|a, b| outline::cmp_outline_siblings(a, b));

        let (prev, next) = if let Some(bid) = before_id {
            let idx = siblings
                .iter()
                .position(|n| n.id == bid)
                .ok_or_else(|| Error::NotFound(format!("sibling node {bid}")))?;
            let prev = idx.checked_sub(1).map(|i| siblings[i].order_key.as_str());
            (prev, Some(siblings[idx].order_key.as_str()))
        } else if let Some(aid) = after_id {
            let idx = siblings
                .iter()
                .position(|n| n.id == aid)
                .ok_or_else(|| Error::NotFound(format!("sibling node {aid}")))?;
            let next = siblings.get(idx + 1).map(|n| n.order_key.as_str());
            (Some(siblings[idx].order_key.as_str()), next)
        } else {
            (siblings.last().map(|n| n.order_key.as_str()), None)
        };
        Ok(outline::order_key_between(prev, next))
    }

    fn load_arrival_log(&self) -> Result<OutlineArrivalLog> {
        Ok(self
            .get_local_encrypted("outline_arrival_log", OUTLINE_ARRIVAL_AAD_ID)?
            .unwrap_or_default())
    }

    fn record_rev_arrival(&self, rev_id: &str) -> Result<u64> {
        let mut log = self.load_arrival_log()?;
        if let Some((seq, _)) = log.entries.iter().find(|(_, id)| id == rev_id) {
            return Ok(*seq);
        }
        log.next_seq = log.next_seq.saturating_add(1);
        let seq = log.next_seq;
        log.entries.push((seq, rev_id.to_string()));
        self.set_local_encrypted("outline_arrival_log", OUTLINE_ARRIVAL_AAD_ID, &log)?;
        Ok(seq)
    }

    fn write_outline_node_and_rev(&mut self, node: &OutlineNode, rev: &OutlineRev) -> Result<()> {
        self.conn.execute_batch("BEGIN")?;
        let res = (|| -> Result<()> {
            self.ensure_outline_version_in_tx(node.modified_at)?;
            self.store_local(
                &node.id,
                &RecordPayload::OutlineNode(node.clone()),
                node.modified_at,
            )?;
            self.store_local(
                &rev.id,
                &RecordPayload::OutlineRev(rev.clone()),
                rev.timestamp,
            )?;
            self.record_rev_arrival(&rev.id)?;
            Ok(())
        })();
        match res {
            Ok(()) => self.conn.execute_batch("COMMIT")?,
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                return Err(e);
            }
        }
        if node.deleted {
            self.index.remove_outline_node(&node.id);
        } else {
            self.index.upsert_outline_node(node);
        }
        self.outline_nodes.insert(node.id.clone(), node.clone());
        Ok(())
    }

    fn write_conflict_rev_tx(&mut self, rev: &OutlineRev) -> Result<()> {
        self.conn.execute_batch("BEGIN")?;
        let res = (|| -> Result<()> {
            self.ensure_outline_version_in_tx(rev.timestamp)?;
            self.store_local(
                &rev.id,
                &RecordPayload::OutlineRev(rev.clone()),
                rev.timestamp,
            )?;
            self.record_rev_arrival(&rev.id)?;
            Ok(())
        })();
        match res {
            Ok(()) => self.conn.execute_batch("COMMIT")?,
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                return Err(e);
            }
        }
        Ok(())
    }

    /// Add a new outline node. When `parent_id` is `None`, creates a new root
    /// outline page (`outline_id == id`).
    #[allow(clippy::too_many_arguments)]
    pub fn add_outline_node(
        &mut self,
        parent_id: Option<&str>,
        text: &str,
        status: OutlineStatus,
        author: &str,
        links: Vec<OutlineLink>,
        before_id: Option<&str>,
        after_id: Option<&str>,
    ) -> Result<OutlineMutationOutcome> {
        self.check_outline_writable()?;
        let text = text.trim();
        if text.is_empty() {
            return Err(Error::Invalid("outline node text must not be empty".into()));
        }
        let author = author.trim();
        let author = if author.is_empty() { "Owner" } else { author };

        let node_id = OutlineNode::new_id();
        let outline_id = match parent_id {
            None => node_id.clone(),
            Some(pid) => {
                let parent = self
                    .outline_nodes
                    .get(pid)
                    .filter(|p| !p.deleted)
                    .ok_or_else(|| Error::NotFound(format!("parent outline node {pid}")))?;
                parent.outline_id.clone()
            }
        };

        let order_key = self.compute_sibling_order_key(parent_id, None, before_id, after_id)?;
        let ts = now_ms();
        let rev_id = OutlineRev::new_id();
        let node = OutlineNode {
            id: node_id.clone(),
            outline_id: outline_id.clone(),
            parent_id: parent_id.map(str::to_string),
            order_key: order_key.clone(),
            text: text.to_string(),
            status,
            author: author.to_string(),
            modified_by: author.to_string(),
            created_at: ts,
            modified_at: ts,
            deleted: false,
            head_rev: rev_id.clone(),
            links,
            device_id: self.device_id.clone(),
        };
        let rev = OutlineRev {
            id: rev_id,
            node_id,
            outline_id,
            timestamp: ts,
            author: author.to_string(),
            op: OutlineOp::Create,
            base_rev: None,
            prev_text: None,
            new_text: Some(text.to_string()),
            prev_status: None,
            new_status: Some(status),
            prev_parent_id: None,
            new_parent_id: parent_id.map(str::to_string),
            prev_order_key: None,
            new_order_key: Some(order_key),
            conflict_of: None,
            secret_id: None,
            secret_label: None,
            prev_links: None,
            new_links: None,
        };
        self.write_outline_node_and_rev(&node, &rev)?;
        let warnings = Self::outline_text_warnings(text);
        Ok(OutlineMutationOutcome::Saved {
            node,
            rev,
            warnings,
        })
    }

    /// Edit an outline node's text with optional optimistic concurrency (`expect_rev`).
    pub fn edit_outline_node(
        &mut self,
        id: &str,
        new_text: &str,
        author: &str,
        expect_rev: Option<&str>,
    ) -> Result<OutlineMutationOutcome> {
        self.check_outline_writable()?;
        let new_text = new_text.trim();
        if new_text.is_empty() {
            return Err(Error::Invalid("outline node text must not be empty".into()));
        }
        let author = author.trim();
        let author = if author.is_empty() { "Owner" } else { author };
        let current = self
            .outline_nodes
            .get(id)
            .cloned()
            .ok_or_else(|| Error::NotFound(format!("outline node {id}")))?;

        if let Some(exp) = expect_rev {
            if exp != current.head_rev {
                let ts = self.next_timestamp(&current.id)?;
                let conflict_rev = OutlineRev {
                    id: OutlineRev::new_id(),
                    node_id: current.id.clone(),
                    outline_id: current.outline_id.clone(),
                    timestamp: ts,
                    author: author.to_string(),
                    op: OutlineOp::Conflict,
                    base_rev: Some(exp.to_string()),
                    prev_text: Some(current.text.clone()),
                    new_text: Some(new_text.to_string()),
                    prev_status: None,
                    new_status: None,
                    prev_parent_id: None,
                    new_parent_id: None,
                    prev_order_key: None,
                    new_order_key: None,
                    conflict_of: Some(current.head_rev.clone()),
                    secret_id: None,
                    secret_label: None,
                    prev_links: None,
                    new_links: None,
                };
                self.write_conflict_rev_tx(&conflict_rev)?;
                return Ok(OutlineMutationOutcome::Conflict {
                    current,
                    conflict_rev,
                });
            }
        }

        if current.text == new_text {
            return Ok(OutlineMutationOutcome::NoOp { node: current });
        }

        let ts = self.next_timestamp(&current.id)?;
        let rev_id = OutlineRev::new_id();
        let prev_text = current.text.clone();
        let base_rev = current.head_rev.clone();
        let mut node = current;
        node.text = new_text.to_string();
        node.modified_by = author.to_string();
        node.modified_at = ts;
        node.head_rev = rev_id.clone();
        node.device_id = self.device_id.clone();

        let rev = OutlineRev {
            id: rev_id,
            node_id: node.id.clone(),
            outline_id: node.outline_id.clone(),
            timestamp: ts,
            author: author.to_string(),
            op: OutlineOp::Edit,
            base_rev: Some(base_rev),
            prev_text: Some(prev_text),
            new_text: Some(new_text.to_string()),
            prev_status: None,
            new_status: None,
            prev_parent_id: None,
            new_parent_id: None,
            prev_order_key: None,
            new_order_key: None,
            conflict_of: None,
            secret_id: None,
            secret_label: None,
            prev_links: None,
            new_links: None,
        };
        self.write_outline_node_and_rev(&node, &rev)?;
        let warnings = Self::outline_text_warnings(new_text);
        Ok(OutlineMutationOutcome::Saved {
            node,
            rev,
            warnings,
        })
    }

    /// Replace an outline node's links, optionally together with its text, with
    /// optional optimistic concurrency (`expect_rev`). Records one `edit`
    /// revision that keeps the links before and after the change.
    pub fn set_outline_links(
        &mut self,
        id: &str,
        new_text: Option<&str>,
        new_links: Vec<OutlineLink>,
        author: &str,
        expect_rev: Option<&str>,
    ) -> Result<OutlineMutationOutcome> {
        self.check_outline_writable()?;
        let new_text = match new_text {
            Some(t) => {
                let t = t.trim();
                if t.is_empty() {
                    return Err(Error::Invalid("outline node text must not be empty".into()));
                }
                Some(t.to_string())
            }
            None => None,
        };
        let mut cleaned: Vec<OutlineLink> = Vec::with_capacity(new_links.len());
        for l in new_links {
            let label = l.label.trim().to_string();
            let target = l.target.trim().to_string();
            if label.is_empty() || target.is_empty() {
                return Err(Error::Invalid(
                    "outline link label and target must not be empty".into(),
                ));
            }
            cleaned.push(OutlineLink { label, target });
        }
        let author = author.trim();
        let author = if author.is_empty() { "Owner" } else { author };
        let current = self
            .outline_nodes
            .get(id)
            .cloned()
            .ok_or_else(|| Error::NotFound(format!("outline node {id}")))?;
        let text_after = new_text.clone().unwrap_or_else(|| current.text.clone());

        if let Some(exp) = expect_rev {
            if exp != current.head_rev {
                let ts = self.next_timestamp(&current.id)?;
                let conflict_rev = OutlineRev {
                    id: OutlineRev::new_id(),
                    node_id: current.id.clone(),
                    outline_id: current.outline_id.clone(),
                    timestamp: ts,
                    author: author.to_string(),
                    op: OutlineOp::Conflict,
                    base_rev: Some(exp.to_string()),
                    prev_text: Some(current.text.clone()),
                    new_text: Some(text_after),
                    prev_status: None,
                    new_status: None,
                    prev_parent_id: None,
                    new_parent_id: None,
                    prev_order_key: None,
                    new_order_key: None,
                    conflict_of: Some(current.head_rev.clone()),
                    secret_id: None,
                    secret_label: None,
                    prev_links: Some(current.links.clone()),
                    new_links: Some(cleaned),
                };
                self.write_conflict_rev_tx(&conflict_rev)?;
                return Ok(OutlineMutationOutcome::Conflict {
                    current,
                    conflict_rev,
                });
            }
        }

        if current.links == cleaned && text_after == current.text {
            return Ok(OutlineMutationOutcome::NoOp { node: current });
        }

        let ts = self.next_timestamp(&current.id)?;
        let rev_id = OutlineRev::new_id();
        let prev_text = current.text.clone();
        let prev_links = current.links.clone();
        let base_rev = current.head_rev.clone();
        let mut node = current;
        node.text = text_after.clone();
        node.links = cleaned.clone();
        node.modified_by = author.to_string();
        node.modified_at = ts;
        node.head_rev = rev_id.clone();
        node.device_id = self.device_id.clone();

        let rev = OutlineRev {
            id: rev_id,
            node_id: node.id.clone(),
            outline_id: node.outline_id.clone(),
            timestamp: ts,
            author: author.to_string(),
            op: OutlineOp::Edit,
            base_rev: Some(base_rev),
            prev_text: Some(prev_text),
            new_text: Some(text_after.clone()),
            prev_status: None,
            new_status: None,
            prev_parent_id: None,
            new_parent_id: None,
            prev_order_key: None,
            new_order_key: None,
            conflict_of: None,
            secret_id: None,
            secret_label: None,
            prev_links: Some(prev_links),
            new_links: Some(cleaned),
        };
        self.write_outline_node_and_rev(&node, &rev)?;
        let warnings = Self::outline_text_warnings(&text_after);
        Ok(OutlineMutationOutcome::Saved {
            node,
            rev,
            warnings,
        })
    }

    /// Change an outline node's status with optional optimistic concurrency (`expect_rev`).
    pub fn set_outline_status(
        &mut self,
        id: &str,
        new_status: OutlineStatus,
        author: &str,
        expect_rev: Option<&str>,
    ) -> Result<OutlineMutationOutcome> {
        self.check_outline_writable()?;
        let author = author.trim();
        let author = if author.is_empty() { "Owner" } else { author };
        let current = self
            .outline_nodes
            .get(id)
            .cloned()
            .ok_or_else(|| Error::NotFound(format!("outline node {id}")))?;

        if let Some(exp) = expect_rev {
            if exp != current.head_rev {
                let ts = self.next_timestamp(&current.id)?;
                let conflict_rev = OutlineRev {
                    id: OutlineRev::new_id(),
                    node_id: current.id.clone(),
                    outline_id: current.outline_id.clone(),
                    timestamp: ts,
                    author: author.to_string(),
                    op: OutlineOp::Conflict,
                    base_rev: Some(exp.to_string()),
                    prev_text: None,
                    new_text: None,
                    prev_status: Some(current.status),
                    new_status: Some(new_status),
                    prev_parent_id: None,
                    new_parent_id: None,
                    prev_order_key: None,
                    new_order_key: None,
                    conflict_of: Some(current.head_rev.clone()),
                    secret_id: None,
                    secret_label: None,
                    prev_links: None,
                    new_links: None,
                };
                self.write_conflict_rev_tx(&conflict_rev)?;
                return Ok(OutlineMutationOutcome::Conflict {
                    current,
                    conflict_rev,
                });
            }
        }

        if current.status == new_status {
            return Ok(OutlineMutationOutcome::NoOp { node: current });
        }

        let ts = self.next_timestamp(&current.id)?;
        let rev_id = OutlineRev::new_id();
        let prev_status = current.status;
        let base_rev = current.head_rev.clone();
        let mut node = current;
        node.status = new_status;
        node.modified_by = author.to_string();
        node.modified_at = ts;
        node.head_rev = rev_id.clone();
        node.device_id = self.device_id.clone();

        let rev = OutlineRev {
            id: rev_id,
            node_id: node.id.clone(),
            outline_id: node.outline_id.clone(),
            timestamp: ts,
            author: author.to_string(),
            op: OutlineOp::Status,
            base_rev: Some(base_rev),
            prev_text: None,
            new_text: None,
            prev_status: Some(prev_status),
            new_status: Some(new_status),
            prev_parent_id: None,
            new_parent_id: None,
            prev_order_key: None,
            new_order_key: None,
            conflict_of: None,
            secret_id: None,
            secret_label: None,
            prev_links: None,
            new_links: None,
        };
        self.write_outline_node_and_rev(&node, &rev)?;
        Ok(OutlineMutationOutcome::Saved {
            node,
            rev,
            warnings: Vec::new(),
        })
    }

    /// Move/reorder an outline node under `new_parent_id`. Rejects cycles.
    #[allow(clippy::too_many_arguments)]
    pub fn move_outline_node(
        &mut self,
        id: &str,
        new_parent_id: &str,
        before_id: Option<&str>,
        after_id: Option<&str>,
        author: &str,
        expect_rev: Option<&str>,
    ) -> Result<OutlineMutationOutcome> {
        self.check_outline_writable()?;
        let author = author.trim();
        let author = if author.is_empty() { "Owner" } else { author };
        let current = self
            .outline_nodes
            .get(id)
            .cloned()
            .ok_or_else(|| Error::NotFound(format!("outline node {id}")))?;
        if current.is_root() {
            return Err(Error::Invalid(
                "cannot move a root outline page under another node".into(),
            ));
        }
        let new_parent = self
            .outline_nodes
            .get(new_parent_id)
            .filter(|p| !p.deleted)
            .cloned()
            .ok_or_else(|| Error::NotFound(format!("target parent node {new_parent_id}")))?;

        if new_parent_id == id || self.is_outline_descendant(new_parent_id, id) {
            return Err(Error::Invalid(
                "move would create a cycle in the outline".into(),
            ));
        }

        let new_order_key =
            self.compute_sibling_order_key(Some(new_parent_id), Some(id), before_id, after_id)?;

        if let Some(exp) = expect_rev {
            if exp != current.head_rev {
                let ts = self.next_timestamp(&current.id)?;
                let conflict_rev = OutlineRev {
                    id: OutlineRev::new_id(),
                    node_id: current.id.clone(),
                    outline_id: current.outline_id.clone(),
                    timestamp: ts,
                    author: author.to_string(),
                    op: OutlineOp::Conflict,
                    base_rev: Some(exp.to_string()),
                    prev_text: None,
                    new_text: None,
                    prev_status: None,
                    new_status: None,
                    prev_parent_id: current.parent_id.clone(),
                    new_parent_id: Some(new_parent_id.to_string()),
                    prev_order_key: Some(current.order_key.clone()),
                    new_order_key: Some(new_order_key),
                    conflict_of: Some(current.head_rev.clone()),
                    secret_id: None,
                    secret_label: None,
                    prev_links: None,
                    new_links: None,
                };
                self.write_conflict_rev_tx(&conflict_rev)?;
                return Ok(OutlineMutationOutcome::Conflict {
                    current,
                    conflict_rev,
                });
            }
        }

        // No-op if same parent and already in the exact requested position.
        if current.parent_id.as_deref() == Some(new_parent_id)
            && before_id.is_none()
            && after_id.is_none()
        {
            let any_after = self.outline_nodes.values().any(|n| {
                !n.deleted
                    && n.id != current.id
                    && n.parent_id.as_deref() == Some(new_parent_id)
                    && outline::cmp_outline_siblings(n, &current) == std::cmp::Ordering::Greater
            });
            if !any_after {
                return Ok(OutlineMutationOutcome::NoOp { node: current });
            }
        }

        let ts = self.next_timestamp(&current.id)?;
        let rev_id = OutlineRev::new_id();
        let prev_parent_id = current.parent_id.clone();
        let prev_order_key = current.order_key.clone();
        let base_rev = current.head_rev.clone();
        let new_outline_id = new_parent.outline_id.clone();
        let outline_changed = new_outline_id != current.outline_id;

        let mut node = current;
        node.parent_id = Some(new_parent_id.to_string());
        node.outline_id = new_outline_id.clone();
        node.order_key = new_order_key.clone();
        node.modified_by = author.to_string();
        node.modified_at = ts;
        node.head_rev = rev_id.clone();
        node.device_id = self.device_id.clone();

        let rev = OutlineRev {
            id: rev_id,
            node_id: node.id.clone(),
            outline_id: new_outline_id.clone(),
            timestamp: ts,
            author: author.to_string(),
            op: OutlineOp::Move,
            base_rev: Some(base_rev),
            prev_text: None,
            new_text: None,
            prev_status: None,
            new_status: None,
            prev_parent_id,
            new_parent_id: Some(new_parent_id.to_string()),
            prev_order_key: Some(prev_order_key),
            new_order_key: Some(new_order_key),
            conflict_of: None,
            secret_id: None,
            secret_label: None,
            prev_links: None,
            new_links: None,
        };

        // If moved across outlines, also update descendants' outline_id atomically.
        let mut updated_descendants: Vec<OutlineNode> = Vec::new();
        if outline_changed {
            let desc_ids: Vec<String> = self
                .outline_nodes
                .keys()
                .filter(|k| k.as_str() != node.id && self.is_outline_descendant(k, &node.id))
                .cloned()
                .collect();
            for did in desc_ids {
                if let Some(mut d) = self.outline_nodes.get(&did).cloned() {
                    d.outline_id = new_outline_id.clone();
                    d.modified_at = ts;
                    d.device_id = self.device_id.clone();
                    updated_descendants.push(d);
                }
            }
        }

        self.conn.execute_batch("BEGIN")?;
        let res = (|| -> Result<()> {
            self.ensure_outline_version_in_tx(ts)?;
            self.store_local(&node.id, &RecordPayload::OutlineNode(node.clone()), ts)?;
            for d in &updated_descendants {
                self.store_local(&d.id, &RecordPayload::OutlineNode(d.clone()), ts)?;
            }
            self.store_local(&rev.id, &RecordPayload::OutlineRev(rev.clone()), ts)?;
            self.record_rev_arrival(&rev.id)?;
            Ok(())
        })();
        match res {
            Ok(()) => self.conn.execute_batch("COMMIT")?,
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                return Err(e);
            }
        }
        if !node.deleted {
            self.index.upsert_outline_node(&node);
        }
        self.outline_nodes.insert(node.id.clone(), node.clone());
        for d in updated_descendants {
            if !d.deleted {
                self.index.upsert_outline_node(&d);
            }
            self.outline_nodes.insert(d.id.clone(), d);
        }
        Ok(OutlineMutationOutcome::Saved {
            node,
            rev,
            warnings: Vec::new(),
        })
    }

    /// Soft-delete an outline node (`deleted = true`) and record a `delete` revision.
    pub fn delete_outline_node(
        &mut self,
        id: &str,
        author: &str,
    ) -> Result<OutlineMutationOutcome> {
        self.check_outline_writable()?;
        let author = author.trim();
        let author = if author.is_empty() { "Owner" } else { author };
        let current = self
            .outline_nodes
            .get(id)
            .cloned()
            .ok_or_else(|| Error::NotFound(format!("outline node {id}")))?;
        if current.deleted {
            return Ok(OutlineMutationOutcome::NoOp { node: current });
        }
        let ts = self.next_timestamp(&current.id)?;
        let rev_id = OutlineRev::new_id();
        let base_rev = current.head_rev.clone();
        let mut node = current;
        node.deleted = true;
        node.modified_by = author.to_string();
        node.modified_at = ts;
        node.head_rev = rev_id.clone();
        node.device_id = self.device_id.clone();

        let rev = OutlineRev {
            id: rev_id,
            node_id: node.id.clone(),
            outline_id: node.outline_id.clone(),
            timestamp: ts,
            author: author.to_string(),
            op: OutlineOp::Delete,
            base_rev: Some(base_rev),
            prev_text: Some(node.text.clone()),
            new_text: None,
            prev_status: None,
            new_status: None,
            prev_parent_id: None,
            new_parent_id: None,
            prev_order_key: None,
            new_order_key: None,
            conflict_of: None,
            secret_id: None,
            secret_label: None,
            prev_links: None,
            new_links: None,
        };
        self.write_outline_node_and_rev(&node, &rev)?;
        Ok(OutlineMutationOutcome::Saved {
            node,
            rev,
            warnings: Vec::new(),
        })
    }

    /// Restore a soft-deleted outline node (`deleted = false`) and record a `restore` revision.
    pub fn restore_outline_node(
        &mut self,
        id: &str,
        author: &str,
    ) -> Result<OutlineMutationOutcome> {
        self.check_outline_writable()?;
        let author = author.trim();
        let author = if author.is_empty() { "Owner" } else { author };
        let current = self
            .outline_nodes
            .get(id)
            .cloned()
            .ok_or_else(|| Error::NotFound(format!("outline node {id}")))?;
        if !current.deleted {
            return Ok(OutlineMutationOutcome::NoOp { node: current });
        }
        let ts = self.next_timestamp(&current.id)?;
        let rev_id = OutlineRev::new_id();
        let base_rev = current.head_rev.clone();
        let mut node = current;
        node.deleted = false;
        node.modified_by = author.to_string();
        node.modified_at = ts;
        node.head_rev = rev_id.clone();
        node.device_id = self.device_id.clone();

        let rev = OutlineRev {
            id: rev_id,
            node_id: node.id.clone(),
            outline_id: node.outline_id.clone(),
            timestamp: ts,
            author: author.to_string(),
            op: OutlineOp::Restore,
            base_rev: Some(base_rev),
            prev_text: None,
            new_text: Some(node.text.clone()),
            prev_status: None,
            new_status: None,
            prev_parent_id: None,
            new_parent_id: None,
            prev_order_key: None,
            new_order_key: None,
            conflict_of: None,
            secret_id: None,
            secret_label: None,
            prev_links: None,
            new_links: None,
        };
        self.write_outline_node_and_rev(&node, &rev)?;
        Ok(OutlineMutationOutcome::Saved {
            node,
            rev,
            warnings: Vec::new(),
        })
    }

    /// Render an outline branch to a normal Markdown page and soft-delete the
    /// branch nodes (plus an `archive` revision) in a single transaction.
    pub fn archive_outline_branch(
        &mut self,
        root_id: &str,
        page_name: Option<&str>,
        author: &str,
    ) -> Result<OutlineArchiveResult> {
        self.check_outline_writable()?;
        let author = author.trim();
        let author = if author.is_empty() { "Owner" } else { author };
        let all: Vec<&OutlineNode> = self.outline_nodes.values().collect();
        let (markdown, branch_ids) = outline::render_outline_markdown(&all, root_id)
            .ok_or_else(|| Error::NotFound(format!("active outline node {root_id}")))?;
        let branch_set: std::collections::HashSet<&str> =
            branch_ids.iter().map(String::as_str).collect();
        let uncollected_secret_ids: Vec<String> = self
            .list_sealed_secrets(None)?
            .into_iter()
            .filter(|s| branch_set.contains(s.node_id.as_str()))
            .map(|s| s.id)
            .collect();
        let archive_warnings = if uncollected_secret_ids.is_empty() {
            Vec::new()
        } else {
            vec![format!(
                "archived branch still has {} uncollected sealed secret(s): {}",
                uncollected_secret_ids.len(),
                uncollected_secret_ids.join(", ")
            )]
        };
        let root = self.outline_nodes[root_id].clone();

        let raw_name = page_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                let t: String = root
                    .text
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(80)
                    .collect();
                format!("Archive - {t}")
            });
        let mut final_name = raw_name.clone();
        let mut suffix = 2usize;
        while self.page_by_name(&final_name).is_some() {
            final_name = format!("{raw_name} {suffix}");
            suffix += 1;
        }

        let ts = now_ms();
        let mut page = Page::new(&final_name, &markdown);
        page.created_at = ts;
        page.modified_at = ts;
        page.device_id = self.device_id.clone();

        let rev_id = OutlineRev::new_id();
        let rev = OutlineRev {
            id: rev_id.clone(),
            node_id: root.id.clone(),
            outline_id: root.outline_id.clone(),
            timestamp: ts,
            author: author.to_string(),
            op: OutlineOp::Archive,
            base_rev: Some(root.head_rev.clone()),
            prev_text: Some(root.text.clone()),
            new_text: Some(format!("Archived to page: {}", page.display_name)),
            prev_status: None,
            new_status: None,
            prev_parent_id: None,
            new_parent_id: None,
            prev_order_key: None,
            new_order_key: None,
            conflict_of: None,
            secret_id: None,
            secret_label: None,
            prev_links: None,
            new_links: None,
        };

        let mut updated_nodes: Vec<OutlineNode> = Vec::with_capacity(branch_ids.len());
        for nid in &branch_ids {
            if let Some(mut n) = self.outline_nodes.get(nid).cloned() {
                n.deleted = true;
                n.modified_by = author.to_string();
                n.modified_at = ts.max(n.modified_at + 1);
                if n.id == root.id {
                    n.head_rev = rev_id.clone();
                }
                n.device_id = self.device_id.clone();
                updated_nodes.push(n);
            }
        }

        let page_rid = page.id.to_string();
        self.conn.execute_batch("BEGIN")?;
        let res = (|| -> Result<()> {
            self.ensure_outline_version_in_tx(ts)?;
            self.store_local(&page_rid, &RecordPayload::Page(page.clone()), ts)?;
            for n in &updated_nodes {
                self.store_local(&n.id, &RecordPayload::OutlineNode(n.clone()), n.modified_at)?;
            }
            self.store_local(&rev.id, &RecordPayload::OutlineRev(rev.clone()), ts)?;
            self.record_rev_arrival(&rev.id)?;
            Ok(())
        })();
        match res {
            Ok(()) => self.conn.execute_batch("COMMIT")?,
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                return Err(e);
            }
        }

        self.index.upsert(&page);
        self.pages.insert(page.id, page.clone());
        self.cache().page_changed(None, &page);
        for n in updated_nodes {
            self.index.remove_outline_node(&n.id);
            self.outline_nodes.insert(n.id.clone(), n);
        }

        Ok(OutlineArchiveResult {
            page,
            archived_node_ids: branch_ids,
            rev,
            uncollected_secret_ids,
            warnings: archive_warnings,
        })
    }

    /// Lazily decrypt outline revisions from SQLite on demand (never cached in RAM).
    pub fn load_outline_revisions(
        &self,
        filter: &OutlineTimelineFilter,
    ) -> Result<Vec<OutlineRev>> {
        let rows: Vec<(String, Vec<u8>)> = {
            let mut stmt = self.conn.prepare(
                "SELECT record_id, ciphertext FROM records WHERE deleted = 0 AND record_id LIKE 'rev_%'",
            )?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        let mut revs = Vec::new();
        for (id, ct) in rows {
            let Ok(RecordPayload::OutlineRev(rev)) = self.decrypt_payload(&id, &ct) else {
                continue;
            };
            if let Some(ref nid) = filter.node_id {
                if &rev.node_id != nid {
                    continue;
                }
            }
            if let Some(ref oid) = filter.outline_id {
                if &rev.outline_id != oid {
                    continue;
                }
            }
            if let Some(ref author) = filter.author {
                if !rev.author.eq_ignore_ascii_case(author) {
                    continue;
                }
            }
            if let Some(since) = filter.since {
                if rev.timestamp < since {
                    continue;
                }
            }
            if filter.conflicts_only && rev.op != OutlineOp::Conflict {
                continue;
            }
            revs.push(rev);
        }
        revs.sort_by(|a, b| b.timestamp.cmp(&a.timestamp).then_with(|| b.id.cmp(&a.id)));
        if filter.offset > 0 {
            if filter.offset >= revs.len() {
                return Ok(Vec::new());
            }
            revs.drain(..filter.offset);
        }
        if let Some(limit) = filter.limit {
            revs.truncate(limit);
        }
        Ok(revs)
    }

    /// Alias for [`Self::load_outline_revisions`].
    pub fn outline_timeline(&self, filter: &OutlineTimelineFilter) -> Result<Vec<OutlineRev>> {
        self.load_outline_revisions(filter)
    }

    /// Return outline revisions in chronological order since `since_ms` and/or
    /// local arrival `cursor` (catching late-arriving offline edits).
    pub fn outline_changes_since(
        &self,
        since_ms: Option<i64>,
        cursor: Option<u64>,
    ) -> Result<OutlineChangesResult> {
        let log = self.load_arrival_log()?;
        let current_cursor = log.next_seq;
        let mut changes = Vec::new();

        if let Some(c) = cursor {
            for (seq, rev_id) in &log.entries {
                if *seq <= c {
                    continue;
                }
                let Some(row) = self.row(rev_id)? else {
                    continue;
                };
                if row.deleted {
                    continue;
                }
                if let Ok(RecordPayload::OutlineRev(rev)) =
                    self.decrypt_payload(rev_id, &row.ciphertext)
                {
                    changes.push(rev);
                }
            }
            if let Some(since) = since_ms {
                // Also include any revision matching since_ms that arrived earlier if requested.
                let mut seen: std::collections::HashSet<String> =
                    changes.iter().map(|r| r.id.clone()).collect();
                let by_time = self.load_outline_revisions(&OutlineTimelineFilter {
                    since: Some(since),
                    ..Default::default()
                })?;
                for r in by_time {
                    if seen.insert(r.id.clone()) {
                        changes.push(r);
                    }
                }
            }
        } else {
            changes = self.load_outline_revisions(&OutlineTimelineFilter {
                since: since_ms,
                ..Default::default()
            })?;
        }

        changes.sort_by(|a, b| a.timestamp.cmp(&b.timestamp).then_with(|| a.id.cmp(&b.id)));
        Ok(OutlineChangesResult {
            changes,
            cursor: current_cursor,
        })
    }

    /// Manually prune old outline revisions (owner-only when sync role is set).
    ///
    /// Never prunes unsynced (`dirty`) revisions, unresolved `conflict` revisions,
    /// or any revision referenced by a node's `head_rev`.
    pub fn prune_outline_revisions(
        &mut self,
        before_ts: Option<i64>,
        keep_per_node: Option<usize>,
        apply: bool,
    ) -> Result<OutlinePruneReport> {
        self.check_outline_writable()?;
        if self.is_member_vault() {
            return Err(Error::Invalid(
                "only the vault owner can prune outline revisions".into(),
            ));
        }
        if before_ts.is_none() && keep_per_node.is_none() {
            return Err(Error::Invalid(
                "specify --before and/or --keep-per-node to select revisions to prune".into(),
            ));
        }

        let head_revs: std::collections::HashSet<String> = self
            .outline_nodes
            .values()
            .map(|n| n.head_rev.clone())
            .collect();

        let rows: Vec<(String, Vec<u8>, bool)> = {
            let mut stmt = self.conn.prepare(
                "SELECT record_id, ciphertext, dirty FROM records WHERE deleted = 0 AND record_id LIKE 'rev_%'",
            )?;
            let rows =
                stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0)))?;
            rows.collect::<std::result::Result<_, _>>()?
        };

        let mut by_node: HashMap<String, Vec<(OutlineRev, bool)>> = HashMap::new();
        for (id, ct, dirty) in rows {
            if let Ok(RecordPayload::OutlineRev(rev)) = self.decrypt_payload(&id, &ct) {
                by_node
                    .entry(rev.node_id.clone())
                    .or_default()
                    .push((rev, dirty));
            }
        }

        let mut protected_count = 0usize;
        let mut pruned_ids = Vec::new();

        for list in by_node.values_mut() {
            list.sort_by(|(a, _), (b, _)| {
                b.timestamp.cmp(&a.timestamp).then_with(|| b.id.cmp(&a.id))
            });
            for (idx, (rev, dirty)) in list.iter().enumerate() {
                let is_protected =
                    *dirty || rev.op == OutlineOp::Conflict || head_revs.contains(&rev.id);
                if is_protected {
                    protected_count += 1;
                    continue;
                }
                let matches_time = before_ts.is_none_or(|ts| rev.timestamp < ts);
                let matches_keep = keep_per_node.is_none_or(|k| idx >= k);
                if matches_time && matches_keep {
                    pruned_ids.push(rev.id.clone());
                }
            }
        }

        pruned_ids.sort();
        if apply && !pruned_ids.is_empty() {
            self.conn.execute_batch("BEGIN")?;
            let res = (|| -> Result<()> {
                for id in &pruned_ids {
                    self.store_tombstone(id)?;
                }
                Ok(())
            })();
            match res {
                Ok(()) => self.conn.execute_batch("COMMIT")?,
                Err(e) => {
                    let _ = self.conn.execute_batch("ROLLBACK");
                    return Err(e);
                }
            }
        }

        Ok(OutlinePruneReport {
            candidate_count: pruned_ids.len(),
            protected_count,
            pruned_ids,
            applied: apply,
        })
    }

    /// Deterministic conflict revision for two colliding `OutlineNode` edits.
    fn store_outline_conflict_rev(
        &mut self,
        winner: &OutlineNode,
        loser: &OutlineNode,
    ) -> Result<bool> {
        let cid = OutlineRev::conflict_id(&winner.head_rev, &loser.head_rev);
        if self.row(&cid)?.is_some() {
            return Ok(false);
        }
        let ts = loser.modified_at.max(winner.modified_at);
        let rev = OutlineRev {
            id: cid.clone(),
            node_id: winner.id.clone(),
            outline_id: winner.outline_id.clone(),
            timestamp: ts,
            author: loser.modified_by.clone(),
            op: OutlineOp::Conflict,
            base_rev: Some(loser.head_rev.clone()),
            prev_text: Some(winner.text.clone()),
            new_text: if loser.deleted {
                Some("[deleted]".into())
            } else {
                Some(loser.text.clone())
            },
            prev_status: Some(winner.status),
            new_status: Some(loser.status),
            prev_parent_id: winner.parent_id.clone(),
            new_parent_id: loser.parent_id.clone(),
            prev_order_key: Some(winner.order_key.clone()),
            new_order_key: Some(loser.order_key.clone()),
            conflict_of: Some(winner.head_rev.clone()),
            secret_id: None,
            secret_label: None,
            prev_links: None,
            new_links: None,
        };
        let ct = self.encrypt_payload(&cid, &RecordPayload::OutlineRev(rev))?;
        self.write_row(&cid, ts, &self.device_id, false, &ct, None, true)?;
        self.record_rev_arrival(&cid)?;
        Ok(true)
    }

    // --------------------------------------------------------- sealed secrets

    /// Return the published X25519 recipient public key metadata for write-only
    /// sealed secrets, if configured on this vault.
    pub fn sealed_secret_public_key(&self) -> Option<&SealedSecretKeyMeta> {
        self.meta.sealed_secret_key.as_ref()
    }

    /// Publish (or rotate) the X25519 recipient public key for write-only sealed
    /// secrets in [`VaultMeta`]. Owner-only when sync role is set.
    pub fn set_sealed_secret_public_key(&mut self, pubkey_meta: SealedSecretKeyMeta) -> Result<()> {
        if self.is_member_vault() {
            return Err(Error::Invalid(
                "only the vault owner can set the sealed secret public key".into(),
            ));
        }
        sealed::verify_key_meta(&pubkey_meta)?;
        let mut m = self.meta.clone();
        m.sealed_secret_key = Some(pubkey_meta);
        self.set_meta(m)
    }

    /// Resolve and verify the vault's sealed secret public key against `pinned_key_id`.
    fn resolve_verified_sealed_key(&self, pinned_key_id: &str) -> Result<([u8; 32], String)> {
        let pinned = pinned_key_id.trim();
        if pinned.is_empty() {
            return Err(Error::Invalid(
                "pinned key_id fingerprint is required to deposit a sealed secret".into(),
            ));
        }
        let key_meta = self.meta.sealed_secret_key.as_ref().ok_or_else(|| {
            Error::Invalid(
                "vault has no sealed secret public key configured (owner must run `secret init-key` first)".into(),
            )
        })?;
        let recipient_pk = sealed::verify_key_meta(key_meta)?;
        if key_meta.key_id != pinned {
            return Err(Error::Invalid(format!(
                "sealed secret key_id mismatch: pinned {pinned}, vault has {}",
                key_meta.key_id
            )));
        }
        Ok((recipient_pk, key_meta.key_id.clone()))
    }

    fn append_secret_reference(text: &str, reference: &str) -> String {
        if text.contains(reference) {
            text.to_string()
        } else if text.is_empty() {
            reference.to_string()
        } else {
            format!("{text} {reference}")
        }
    }

    /// Deposit a write-only sealed secret onto an existing active outline node.
    ///
    /// Verifies the vault's published public key matches `pinned_key_id` (and
    /// `SHA-256(public_key)`), seals `payload`, writes `ssec_<uuid>`, appends
    /// `[[secret:ssec_<uuid>|<label>]]` to the node text, and records a
    /// `SecretAdd` revision — all in a single SQLite transaction. Never stores
    /// secret plaintext in the node, revision, or search index.
    pub fn deposit_sealed_secret(
        &mut self,
        node_id: &str,
        label: &str,
        author: &str,
        pinned_key_id: &str,
        payload: &SealedSecretPayload,
    ) -> Result<SealedDepositResult> {
        self.check_outline_writable()?;
        let label = label.trim();
        if label.is_empty() {
            return Err(Error::Invalid(
                "sealed secret label must not be empty".into(),
            ));
        }
        if payload.value.is_empty() {
            return Err(Error::Invalid(
                "sealed secret value must not be empty".into(),
            ));
        }
        let author = author.trim();
        let author = if author.is_empty() { "Owner" } else { author };

        let (recipient_pk, key_id) = self.resolve_verified_sealed_key(pinned_key_id)?;
        let current = self
            .outline_nodes
            .get(node_id)
            .filter(|n| !n.deleted)
            .cloned()
            .ok_or_else(|| Error::NotFound(format!("active outline node {node_id}")))?;

        let secret_id = SealedSecretRecord::new_id();
        let reference = format!("[[secret:{secret_id}|{label}]]");
        let sealed_ct = sealed::seal_secret(
            &recipient_pk,
            &self.vault_id,
            &secret_id,
            &current.id,
            &key_id,
            payload,
        )?;

        let ts = self.next_timestamp(&current.id)?;
        let rev_id = OutlineRev::new_id();
        let prev_text = current.text.clone();
        let prev_head = current.head_rev.clone();
        let mut node = current;
        node.text = Self::append_secret_reference(&node.text, &reference);
        node.modified_by = author.to_string();
        node.modified_at = ts;
        node.head_rev = rev_id.clone();
        node.device_id = self.device_id.clone();

        let secret_rec = SealedSecretRecord {
            id: secret_id.clone(),
            outline_id: node.outline_id.clone(),
            node_id: node.id.clone(),
            label: label.to_string(),
            author: author.to_string(),
            created_at: ts,
            key_id,
            version: SEALED_SECRET_VERSION,
            ephemeral_public_key: crypto::b64(&sealed_ct.ephemeral_public_key),
            nonce: crypto::b64(&sealed_ct.nonce),
            sealed: crypto::b64(&sealed_ct.ciphertext),
            device_id: self.device_id.clone(),
        };

        let rev = OutlineRev {
            id: rev_id,
            node_id: node.id.clone(),
            outline_id: node.outline_id.clone(),
            timestamp: ts,
            author: author.to_string(),
            op: OutlineOp::SecretAdd,
            base_rev: Some(prev_head),
            prev_text: Some(prev_text),
            new_text: Some(node.text.clone()),
            prev_status: None,
            new_status: None,
            prev_parent_id: None,
            new_parent_id: None,
            prev_order_key: None,
            new_order_key: None,
            conflict_of: None,
            secret_id: Some(secret_id.clone()),
            secret_label: Some(label.to_string()),
            prev_links: None,
            new_links: None,
        };

        self.conn.execute_batch("BEGIN")?;
        let res = (|| -> Result<()> {
            self.ensure_outline_version_in_tx(ts)?;
            self.store_local(&secret_id, &RecordPayload::SealedSecret(secret_rec), ts)?;
            self.store_local(&node.id, &RecordPayload::OutlineNode(node.clone()), ts)?;
            self.store_local(&rev.id, &RecordPayload::OutlineRev(rev.clone()), ts)?;
            self.record_rev_arrival(&rev.id)?;
            Ok(())
        })();
        match res {
            Ok(()) => self.conn.execute_batch("COMMIT")?,
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                return Err(e);
            }
        }
        self.index.upsert_outline_node(&node);
        self.outline_nodes.insert(node.id.clone(), node.clone());

        Ok(SealedDepositResult {
            secret_id,
            reference,
            node,
            rev,
        })
    }

    /// Atomically add a new outline node and deposit a write-only sealed secret
    /// on it in a single SQLite transaction.
    #[allow(clippy::too_many_arguments)]
    pub fn add_outline_node_with_secret(
        &mut self,
        parent_id: Option<&str>,
        text: &str,
        status: OutlineStatus,
        author: &str,
        links: Vec<OutlineLink>,
        before_id: Option<&str>,
        after_id: Option<&str>,
        secret_label: &str,
        pinned_key_id: &str,
        payload: &SealedSecretPayload,
    ) -> Result<(OutlineMutationOutcome, SealedDepositResult)> {
        self.check_outline_writable()?;
        let text = text.trim();
        if text.is_empty() {
            return Err(Error::Invalid("outline node text must not be empty".into()));
        }
        let secret_label = secret_label.trim();
        if secret_label.is_empty() {
            return Err(Error::Invalid(
                "sealed secret label must not be empty".into(),
            ));
        }
        if payload.value.is_empty() {
            return Err(Error::Invalid(
                "sealed secret value must not be empty".into(),
            ));
        }
        let author = author.trim();
        let author = if author.is_empty() { "Owner" } else { author };

        let (recipient_pk, key_id) = self.resolve_verified_sealed_key(pinned_key_id)?;

        let node_id = OutlineNode::new_id();
        let outline_id = match parent_id {
            None => node_id.clone(),
            Some(pid) => {
                let parent = self
                    .outline_nodes
                    .get(pid)
                    .filter(|p| !p.deleted)
                    .ok_or_else(|| Error::NotFound(format!("parent outline node {pid}")))?;
                parent.outline_id.clone()
            }
        };
        let order_key = self.compute_sibling_order_key(parent_id, None, before_id, after_id)?;

        let secret_id = SealedSecretRecord::new_id();
        let reference = format!("[[secret:{secret_id}|{secret_label}]]");
        let sealed_ct = sealed::seal_secret(
            &recipient_pk,
            &self.vault_id,
            &secret_id,
            &node_id,
            &key_id,
            payload,
        )?;

        let ts = now_ms();
        let ts_secret = ts + 1;
        let create_rev_id = OutlineRev::new_id();
        let secret_rev_id = OutlineRev::new_id();
        let final_text = Self::append_secret_reference(text, &reference);

        let node = OutlineNode {
            id: node_id.clone(),
            outline_id: outline_id.clone(),
            parent_id: parent_id.map(str::to_string),
            order_key: order_key.clone(),
            text: final_text.clone(),
            status,
            author: author.to_string(),
            modified_by: author.to_string(),
            created_at: ts,
            modified_at: ts_secret,
            deleted: false,
            head_rev: secret_rev_id.clone(),
            links,
            device_id: self.device_id.clone(),
        };

        let create_rev = OutlineRev {
            id: create_rev_id.clone(),
            node_id: node_id.clone(),
            outline_id: outline_id.clone(),
            timestamp: ts,
            author: author.to_string(),
            op: OutlineOp::Create,
            base_rev: None,
            prev_text: None,
            new_text: Some(text.to_string()),
            prev_status: None,
            new_status: Some(status),
            prev_parent_id: None,
            new_parent_id: parent_id.map(str::to_string),
            prev_order_key: None,
            new_order_key: Some(order_key),
            conflict_of: None,
            secret_id: None,
            secret_label: None,
            prev_links: None,
            new_links: None,
        };

        let secret_rev = OutlineRev {
            id: secret_rev_id,
            node_id: node_id.clone(),
            outline_id: outline_id.clone(),
            timestamp: ts_secret,
            author: author.to_string(),
            op: OutlineOp::SecretAdd,
            base_rev: Some(create_rev_id.clone()),
            prev_text: Some(text.to_string()),
            new_text: Some(final_text),
            prev_status: None,
            new_status: None,
            prev_parent_id: None,
            new_parent_id: None,
            prev_order_key: None,
            new_order_key: None,
            conflict_of: None,
            secret_id: Some(secret_id.clone()),
            secret_label: Some(secret_label.to_string()),
            prev_links: None,
            new_links: None,
        };

        let secret_rec = SealedSecretRecord {
            id: secret_id.clone(),
            outline_id,
            node_id,
            label: secret_label.to_string(),
            author: author.to_string(),
            created_at: ts_secret,
            key_id,
            version: SEALED_SECRET_VERSION,
            ephemeral_public_key: crypto::b64(&sealed_ct.ephemeral_public_key),
            nonce: crypto::b64(&sealed_ct.nonce),
            sealed: crypto::b64(&sealed_ct.ciphertext),
            device_id: self.device_id.clone(),
        };

        self.conn.execute_batch("BEGIN")?;
        let res = (|| -> Result<()> {
            self.ensure_outline_version_in_tx(ts)?;
            self.store_local(
                &secret_id,
                &RecordPayload::SealedSecret(secret_rec),
                ts_secret,
            )?;
            self.store_local(
                &node.id,
                &RecordPayload::OutlineNode(node.clone()),
                ts_secret,
            )?;
            self.store_local(&create_rev_id, &RecordPayload::OutlineRev(create_rev), ts)?;
            self.record_rev_arrival(&create_rev_id)?;
            self.store_local(
                &secret_rev.id,
                &RecordPayload::OutlineRev(secret_rev.clone()),
                ts_secret,
            )?;
            self.record_rev_arrival(&secret_rev.id)?;
            Ok(())
        })();
        match res {
            Ok(()) => self.conn.execute_batch("COMMIT")?,
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                return Err(e);
            }
        }
        self.index.upsert_outline_node(&node);
        self.outline_nodes.insert(node.id.clone(), node.clone());

        let warnings = Self::outline_text_warnings(text);
        let outcome = OutlineMutationOutcome::Saved {
            node: node.clone(),
            rev: secret_rev.clone(),
            warnings,
        };
        let deposit = SealedDepositResult {
            secret_id,
            reference,
            node,
            rev: secret_rev,
        };
        Ok((outcome, deposit))
    }

    /// Atomically edit an outline node's text and deposit a write-only sealed
    /// secret on it in a single SQLite transaction.
    ///
    /// If `expect_rev` mismatches the node's current `head_rev`, records a
    /// conflict revision and does NOT seal or store the secret.
    #[allow(clippy::too_many_arguments)]
    pub fn edit_outline_node_with_secret(
        &mut self,
        id: &str,
        new_text: &str,
        author: &str,
        expect_rev: Option<&str>,
        secret_label: &str,
        pinned_key_id: &str,
        payload: &SealedSecretPayload,
    ) -> Result<(OutlineMutationOutcome, Option<SealedDepositResult>)> {
        self.check_outline_writable()?;
        let new_text = new_text.trim();
        if new_text.is_empty() {
            return Err(Error::Invalid("outline node text must not be empty".into()));
        }
        let secret_label = secret_label.trim();
        if secret_label.is_empty() {
            return Err(Error::Invalid(
                "sealed secret label must not be empty".into(),
            ));
        }
        if payload.value.is_empty() {
            return Err(Error::Invalid(
                "sealed secret value must not be empty".into(),
            ));
        }
        let author = author.trim();
        let author = if author.is_empty() { "Owner" } else { author };

        let (recipient_pk, key_id) = self.resolve_verified_sealed_key(pinned_key_id)?;
        let current = self
            .outline_nodes
            .get(id)
            .filter(|n| !n.deleted)
            .cloned()
            .ok_or_else(|| Error::NotFound(format!("active outline node {id}")))?;

        if let Some(exp) = expect_rev {
            if exp != current.head_rev {
                let ts = self.next_timestamp(&current.id)?;
                let conflict_rev = OutlineRev {
                    id: OutlineRev::new_id(),
                    node_id: current.id.clone(),
                    outline_id: current.outline_id.clone(),
                    timestamp: ts,
                    author: author.to_string(),
                    op: OutlineOp::Conflict,
                    base_rev: Some(exp.to_string()),
                    prev_text: Some(current.text.clone()),
                    new_text: Some(new_text.to_string()),
                    prev_status: None,
                    new_status: None,
                    prev_parent_id: None,
                    new_parent_id: None,
                    prev_order_key: None,
                    new_order_key: None,
                    conflict_of: Some(current.head_rev.clone()),
                    secret_id: None,
                    secret_label: None,
                    prev_links: None,
                    new_links: None,
                };
                self.write_conflict_rev_tx(&conflict_rev)?;
                return Ok((
                    OutlineMutationOutcome::Conflict {
                        current,
                        conflict_rev,
                    },
                    None,
                ));
            }
        }

        let secret_id = SealedSecretRecord::new_id();
        let reference = format!("[[secret:{secret_id}|{secret_label}]]");
        let sealed_ct = sealed::seal_secret(
            &recipient_pk,
            &self.vault_id,
            &secret_id,
            &current.id,
            &key_id,
            payload,
        )?;

        let ts = self.next_timestamp(&current.id)?;
        let text_changed = current.text != new_text;
        let ts_secret = if text_changed { ts + 1 } else { ts };
        let prev_text = current.text.clone();
        let base_rev = current.head_rev.clone();
        let final_text = Self::append_secret_reference(new_text, &reference);

        let edit_rev = if text_changed {
            Some(OutlineRev {
                id: OutlineRev::new_id(),
                node_id: current.id.clone(),
                outline_id: current.outline_id.clone(),
                timestamp: ts,
                author: author.to_string(),
                op: OutlineOp::Edit,
                base_rev: Some(base_rev.clone()),
                prev_text: Some(prev_text),
                new_text: Some(new_text.to_string()),
                prev_status: None,
                new_status: None,
                prev_parent_id: None,
                new_parent_id: None,
                prev_order_key: None,
                new_order_key: None,
                conflict_of: None,
                secret_id: None,
                secret_label: None,
                prev_links: None,
                new_links: None,
            })
        } else {
            None
        };

        let secret_base_rev = edit_rev.as_ref().map(|r| r.id.clone()).unwrap_or(base_rev);
        let secret_rev_id = OutlineRev::new_id();
        let secret_rev = OutlineRev {
            id: secret_rev_id.clone(),
            node_id: current.id.clone(),
            outline_id: current.outline_id.clone(),
            timestamp: ts_secret,
            author: author.to_string(),
            op: OutlineOp::SecretAdd,
            base_rev: Some(secret_base_rev),
            prev_text: Some(new_text.to_string()),
            new_text: Some(final_text.clone()),
            prev_status: None,
            new_status: None,
            prev_parent_id: None,
            new_parent_id: None,
            prev_order_key: None,
            new_order_key: None,
            conflict_of: None,
            secret_id: Some(secret_id.clone()),
            secret_label: Some(secret_label.to_string()),
            prev_links: None,
            new_links: None,
        };

        let mut node = current;
        node.text = final_text;
        node.modified_by = author.to_string();
        node.modified_at = ts_secret;
        node.head_rev = secret_rev_id;
        node.device_id = self.device_id.clone();

        let secret_rec = SealedSecretRecord {
            id: secret_id.clone(),
            outline_id: node.outline_id.clone(),
            node_id: node.id.clone(),
            label: secret_label.to_string(),
            author: author.to_string(),
            created_at: ts_secret,
            key_id,
            version: SEALED_SECRET_VERSION,
            ephemeral_public_key: crypto::b64(&sealed_ct.ephemeral_public_key),
            nonce: crypto::b64(&sealed_ct.nonce),
            sealed: crypto::b64(&sealed_ct.ciphertext),
            device_id: self.device_id.clone(),
        };

        self.conn.execute_batch("BEGIN")?;
        let res = (|| -> Result<()> {
            self.ensure_outline_version_in_tx(ts)?;
            self.store_local(
                &secret_id,
                &RecordPayload::SealedSecret(secret_rec),
                ts_secret,
            )?;
            self.store_local(
                &node.id,
                &RecordPayload::OutlineNode(node.clone()),
                ts_secret,
            )?;
            if let Some(ref er) = edit_rev {
                self.store_local(&er.id, &RecordPayload::OutlineRev(er.clone()), ts)?;
                self.record_rev_arrival(&er.id)?;
            }
            self.store_local(
                &secret_rev.id,
                &RecordPayload::OutlineRev(secret_rev.clone()),
                ts_secret,
            )?;
            self.record_rev_arrival(&secret_rev.id)?;
            Ok(())
        })();
        match res {
            Ok(()) => self.conn.execute_batch("COMMIT")?,
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                return Err(e);
            }
        }
        self.index.upsert_outline_node(&node);
        self.outline_nodes.insert(node.id.clone(), node.clone());

        let warnings = Self::outline_text_warnings(new_text);
        let outcome = OutlineMutationOutcome::Saved {
            node: node.clone(),
            rev: secret_rev.clone(),
            warnings,
        };
        let deposit = SealedDepositResult {
            secret_id,
            reference,
            node,
            rev: secret_rev,
        };
        Ok((outcome, Some(deposit)))
    }

    /// Lazily list non-secret metadata for active `ssec_` records (never unseals).
    pub fn list_sealed_secrets(&self, node_id: Option<&str>) -> Result<Vec<SealedSecretSummary>> {
        let rows: Vec<(String, Vec<u8>)> = {
            let mut stmt = self.conn.prepare(
                "SELECT record_id, ciphertext FROM records WHERE deleted = 0 AND record_id LIKE 'ssec_%'",
            )?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        let mut out = Vec::new();
        for (id, ct) in rows {
            let Ok(RecordPayload::SealedSecret(rec)) = self.decrypt_payload(&id, &ct) else {
                continue;
            };
            if let Some(target) = node_id {
                if rec.node_id != target {
                    continue;
                }
            }
            out.push(SealedSecretSummary {
                id: rec.id,
                outline_id: rec.outline_id,
                node_id: rec.node_id,
                label: rec.label,
                author: rec.author,
                created_at: rec.created_at,
                key_id: rec.key_id,
            });
        }
        out.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(out)
    }

    /// Owner-side decryption of a sealed secret using the recipient [`SealedKeypair`].
    pub fn unseal_sealed_secret(
        &self,
        secret_id: &str,
        private_key: &SealedKeypair,
    ) -> Result<(SealedSecretRecord, SealedSecretPayload)> {
        if !secret_id.starts_with(SEALED_SECRET_PREFIX) {
            return Err(Error::Invalid(format!(
                "invalid sealed secret id: {secret_id}"
            )));
        }
        let row = self
            .row(secret_id)?
            .filter(|r| !r.deleted)
            .ok_or_else(|| Error::NotFound(format!("sealed secret {secret_id}")))?;
        let payload = self.decrypt_payload(secret_id, &row.ciphertext)?;
        let RecordPayload::SealedSecret(rec) = payload else {
            return Err(Error::Invalid(format!(
                "record {secret_id} is not a sealed secret"
            )));
        };
        let plain = sealed::unseal_record(private_key, &self.vault_id, &rec)?;
        Ok((rec, plain))
    }

    /// Consume (delete) a sealed secret by writing an authenticated tombstone
    /// and logging an `OutlineOp::SecretRemove` revision in one transaction.
    ///
    /// Consumed sealed secrets are tombstone-wins during sync so stale offline
    /// copies cannot resurrect them.
    pub fn consume_sealed_secret(&mut self, secret_id: &str, author: &str) -> Result<()> {
        self.check_outline_writable()?;
        if !secret_id.starts_with(SEALED_SECRET_PREFIX) {
            return Err(Error::Invalid(format!(
                "invalid sealed secret id: {secret_id}"
            )));
        }
        let author = author.trim();
        let author = if author.is_empty() { "Owner" } else { author };
        let row = self
            .row(secret_id)?
            .filter(|r| !r.deleted)
            .ok_or_else(|| Error::NotFound(format!("sealed secret {secret_id}")))?;
        let payload = self.decrypt_payload(secret_id, &row.ciphertext)?;
        let RecordPayload::SealedSecret(rec) = payload else {
            return Err(Error::Invalid(format!(
                "record {secret_id} is not a sealed secret"
            )));
        };

        let ts = now_ms().max(row.updated_at + 1);
        let rev = OutlineRev {
            id: OutlineRev::new_id(),
            node_id: rec.node_id,
            outline_id: rec.outline_id,
            timestamp: ts,
            author: author.to_string(),
            op: OutlineOp::SecretRemove,
            base_rev: None,
            prev_text: None,
            new_text: None,
            prev_status: None,
            new_status: None,
            prev_parent_id: None,
            new_parent_id: None,
            prev_order_key: None,
            new_order_key: None,
            conflict_of: None,
            secret_id: Some(rec.id),
            secret_label: Some(rec.label),
            prev_links: None,
            new_links: None,
        };

        self.conn.execute_batch("BEGIN")?;
        let res = (|| -> Result<()> {
            self.ensure_outline_version_in_tx(ts)?;
            self.store_tombstone(secret_id)?;
            self.store_local(&rev.id, &RecordPayload::OutlineRev(rev.clone()), ts)?;
            self.record_rev_arrival(&rev.id)?;
            Ok(())
        })();
        match res {
            Ok(()) => self.conn.execute_batch("COMMIT")?,
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                return Err(e);
            }
        }
        Ok(())
    }

    /// Return the owner's wrapped X25519 private key stored in this primary vault's metadata.
    pub fn sealed_private_key(&self) -> Option<&crate::sealed::WrappedSealedPrivateKey> {
        self.meta.sealed_private_key.as_ref()
    }

    /// Store or clear the owner's passphrase-wrapped X25519 private key in this
    /// primary vault's metadata so it syncs encrypted to all owner devices.
    ///
    /// Blocked on member-joined shared vaults.
    pub fn set_sealed_private_key(
        &mut self,
        wrapped: Option<crate::sealed::WrappedSealedPrivateKey>,
    ) -> Result<()> {
        if self.is_member_vault() {
            return Err(Error::Invalid(
                "only private/owner vaults can store a sealed secret private key".into(),
            ));
        }
        let mut meta = self.meta.clone();
        meta.sealed_private_key = wrapped;
        self.set_meta(meta)
    }

    // ------------------------------------------------------------------ mounted shared vaults

    /// List all mounted shared vaults configured in this primary vault, sorted
    /// by display name (case-insensitive) then id.
    pub fn list_mounts(&self) -> Vec<VaultMount> {
        let mut out: Vec<VaultMount> = self.vault_mounts.values().cloned().collect();
        out.sort_by(|a, b| {
            a.display_name
                .to_lowercase()
                .cmp(&b.display_name.to_lowercase())
                .then_with(|| a.id.cmp(&b.id))
        });
        out
    }

    pub fn get_mount(&self, id: &str) -> Option<&VaultMount> {
        self.vault_mounts.get(id)
    }

    pub fn get_mount_by_vault_id(&self, shared_vault_id: &str) -> Option<&VaultMount> {
        self.vault_mounts
            .values()
            .find(|m| m.shared_vault_id == shared_vault_id)
    }

    /// Save (create or update) a mounted shared vault record in this primary vault.
    ///
    /// Only allowed on private/owner vaults. Enforces a unique, non-empty
    /// `link_prefix` (case-insensitive), unique `shared_vault_id`, valid 32-byte
    /// base64 `data_key_b64`, and `mount_` record ID prefix.
    pub fn save_mount(&mut self, mut mount: VaultMount) -> Result<VaultMount> {
        if self.is_member_vault() {
            return Err(Error::Invalid(
                "only private/owner vaults can mount shared vaults".into(),
            ));
        }
        if mount.id.trim().is_empty() {
            mount.id = VaultMount::new_id();
        }
        if !mount.id.starts_with(VAULT_MOUNT_PREFIX) {
            return Err(Error::Invalid(format!(
                "mount id must start with '{VAULT_MOUNT_PREFIX}'"
            )));
        }
        mount.shared_vault_id = mount.shared_vault_id.trim().to_string();
        if !valid_vault_id(&mount.shared_vault_id) {
            return Err(Error::Invalid("invalid shared vault id".into()));
        }
        if mount.shared_vault_id == self.vault_id {
            return Err(Error::Invalid("a vault cannot mount itself".into()));
        }
        mount.display_name = mount.display_name.trim().to_string();
        if mount.display_name.is_empty() {
            return Err(Error::Invalid("mount display name cannot be empty".into()));
        }
        mount.link_prefix = normalize_link_prefix(&mount.link_prefix);
        if mount.link_prefix.is_empty()
            || mount.link_prefix.contains(':')
            || mount.link_prefix.contains('[')
            || mount.link_prefix.contains(']')
        {
            return Err(Error::Invalid(
                "mount link_prefix must be non-empty and must not contain ':', '[' or ']'".into(),
            ));
        }
        let raw_key = crypto::unb64(&mount.data_key_b64)
            .map_err(|_| Error::Invalid("mount data_key_b64 is not valid base64".into()))?;
        if raw_key.len() != 32 {
            return Err(Error::Invalid(
                "mount data_key_b64 must decode to 32 bytes".into(),
            ));
        }
        if let Some(ref url) = mount.sync_server_url {
            if !url.trim().is_empty() {
                validate_server_url(url)?;
            }
        }
        let prefix_lower = mount.link_prefix.to_lowercase();
        for existing in self.vault_mounts.values() {
            if existing.id == mount.id {
                continue;
            }
            if existing.link_prefix.to_lowercase() == prefix_lower {
                return Err(Error::AlreadyExists(format!(
                    "link prefix '{}' is already used by mount '{}'",
                    mount.link_prefix, existing.display_name
                )));
            }
            if existing.shared_vault_id == mount.shared_vault_id {
                return Err(Error::AlreadyExists(format!(
                    "shared vault '{}' is already mounted as '{}'",
                    mount.shared_vault_id, existing.display_name
                )));
            }
        }

        let ts = self.next_timestamp(&mount.id)?;
        if mount.created_at == 0 {
            mount.created_at = ts;
        }
        mount.modified_at = ts;
        mount.device_id = self.device_id.clone();

        self.store_local(&mount.id, &RecordPayload::VaultMount(mount.clone()), ts)?;
        self.vault_mounts.insert(mount.id.clone(), mount.clone());
        Ok(mount)
    }

    /// Remove a mounted shared vault record from this primary vault.
    pub fn delete_mount(&mut self, id: &str) -> Result<()> {
        if self.is_member_vault() {
            return Err(Error::Invalid(
                "only private/owner vaults can unmount shared vaults".into(),
            ));
        }
        if !self.vault_mounts.contains_key(id) {
            return Err(Error::NotFound(format!("vault mount {id}")));
        }
        self.store_tombstone(id)?;
        if let Some(mut m) = self.vault_mounts.remove(id) {
            m.zeroize();
        }
        Ok(())
    }

    // ------------------------------------------------------------------ synced vault directory

    /// List all synced vault directory entries (`vdir_<vault_id>`) stored in this
    /// primary vault, sorted by name (case-insensitive) then vault ID.
    pub fn list_vault_directory(&self) -> Vec<VaultDirectoryEntry> {
        let mut out: Vec<VaultDirectoryEntry> = self.vault_directory.values().cloned().collect();
        out.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.vault_id.cmp(&b.vault_id))
        });
        out
    }

    pub fn get_vault_directory_entry(&self, vault_id: &str) -> Option<&VaultDirectoryEntry> {
        self.vault_directory
            .get(&VaultDirectoryEntry::record_id(vault_id))
    }

    /// Save (create or update) a vault directory entry (`vdir_<vault_id>`) in this
    /// primary vault. Only allowed on non-member vaults. Standalone entries never
    /// contain a data key.
    pub fn save_vault_directory_entry(
        &mut self,
        mut entry: VaultDirectoryEntry,
    ) -> Result<VaultDirectoryEntry> {
        if self.is_member_vault() {
            return Err(Error::Invalid(
                "only private/owner vaults can maintain a vault directory".into(),
            ));
        }
        entry.vault_id = entry.vault_id.trim().to_string();
        if !valid_vault_id(&entry.vault_id) {
            return Err(Error::Invalid("invalid directory vault id".into()));
        }
        entry.id = VaultDirectoryEntry::record_id(&entry.vault_id);
        entry.name = entry.name.trim().to_string();
        if entry.name.is_empty() {
            return Err(Error::Invalid(
                "directory vault name cannot be empty".into(),
            ));
        }
        entry.role = entry.role.trim().to_lowercase();
        if entry.role != "owner" && entry.role != "member" {
            return Err(Error::Invalid(
                "directory entry role must be 'owner' or 'member'".into(),
            ));
        }
        if let Some(ref url) = entry.sync_server_url {
            if !url.trim().is_empty() {
                validate_server_url(url)?;
            }
        }
        entry.sync_server_url = entry
            .sync_server_url
            .map(|u| u.trim().trim_end_matches('/').to_string())
            .filter(|u| !u.is_empty());
        entry.sync_token = entry
            .sync_token
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());
        entry.source_device_name = entry
            .source_device_name
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let ts = self.next_timestamp(&entry.id)?;
        entry.updated_at = ts;
        entry.device_id = self.device_id.clone();

        self.store_local(&entry.id, &RecordPayload::VaultDirectory(entry.clone()), ts)?;
        self.vault_directory.insert(entry.id.clone(), entry.clone());
        Ok(entry)
    }

    /// Tombstone and remove a vault directory entry (`vdir_<vault_id>`).
    /// Never touches any local vault file.
    pub fn delete_vault_directory_entry(&mut self, vault_id: &str) -> Result<()> {
        if self.is_member_vault() {
            return Err(Error::Invalid(
                "only private/owner vaults can edit a vault directory".into(),
            ));
        }
        let id = VaultDirectoryEntry::record_id(vault_id.trim());
        if !self.vault_directory.contains_key(&id) {
            return Err(Error::NotFound(format!("vault directory entry {id}")));
        }
        self.store_tombstone(&id)?;
        if let Some(mut e) = self.vault_directory.remove(&id) {
            e.zeroize();
        }
        Ok(())
    }

    // ------------------------------------------------------------------ outline editing markers

    /// Mark an outline as being edited on this device for `ttl_ms` from now
    /// (default `OUTLINE_EDITING_TTL_MS`). Writes or refreshes this device's
    /// marker record for the outline. Creates no outline revision.
    pub fn set_outline_editing(
        &mut self,
        outline_id: &str,
        ttl_ms: Option<i64>,
    ) -> Result<OutlineEditingMarker> {
        self.check_outline_writable()?;
        let outline_id = outline_id.trim();
        match self.outline_nodes.get(outline_id) {
            Some(n) if n.is_root() => {}
            Some(_) => {
                return Err(Error::Invalid(format!(
                    "{outline_id} is not a root outline"
                )))
            }
            None => return Err(Error::NotFound(format!("outline {outline_id}"))),
        }
        let ttl = ttl_ms
            .unwrap_or(OUTLINE_EDITING_TTL_MS)
            .clamp(1_000, 10 * 60_000);
        let id = OutlineEditingMarker::record_id(outline_id, &self.device_id);
        let ts = self.next_timestamp(&id)?;
        let marker = OutlineEditingMarker {
            id: id.clone(),
            outline_id: outline_id.to_string(),
            device_id: self.device_id.clone(),
            author: self.outline_author(),
            editing_until: now_ms().saturating_add(ttl),
            updated_at: ts,
        };
        self.store_local(&id, &RecordPayload::OutlineEditing(marker.clone()), ts)?;
        Ok(marker)
    }

    /// Clear this device's editing marker for an outline (editing stopped or
    /// the outline closed). Returns `false` when there was nothing to clear.
    /// The marker stays as an inactive record (`editing_until = 0`) so the
    /// clear syncs to other devices.
    pub fn clear_outline_editing(&mut self, outline_id: &str) -> Result<bool> {
        let outline_id = outline_id.trim();
        let id = OutlineEditingMarker::record_id(outline_id, &self.device_id);
        let Some(row) = self.row(&id)? else {
            return Ok(false);
        };
        if row.deleted {
            return Ok(false);
        }
        let Ok(RecordPayload::OutlineEditing(mut marker)) =
            self.decrypt_payload(&id, &row.ciphertext)
        else {
            return Ok(false);
        };
        if marker.editing_until == 0 {
            return Ok(false);
        }
        let ts = self.next_timestamp(&id)?;
        marker.editing_until = 0;
        marker.updated_at = ts;
        self.store_local(&id, &RecordPayload::OutlineEditing(marker), ts)?;
        Ok(true)
    }

    /// Every stored editing marker (active or not), read straight from disk
    /// because marker records are skipped when the vault is loaded.
    fn all_outline_editing_markers(&self) -> Result<Vec<OutlineEditingMarker>> {
        let rows: Vec<(String, Vec<u8>)> = {
            let mut stmt = self.conn.prepare(
                "SELECT record_id, ciphertext FROM records WHERE deleted = 0 AND record_id LIKE 'rev_editing_%'",
            )?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        let mut out = Vec::new();
        for (id, ct) in rows {
            if let Ok(RecordPayload::OutlineEditing(m)) = self.decrypt_payload(&id, &ct) {
                out.push(m);
            }
        }
        Ok(out)
    }

    /// Editing markers that are active at `now_ms` (not cleared, not expired),
    /// optionally only for one outline. Sorted by outline, then device.
    pub fn active_outline_editing(
        &self,
        outline_id: Option<&str>,
        now_ms: i64,
    ) -> Result<Vec<OutlineEditingMarker>> {
        let mut out: Vec<OutlineEditingMarker> = self
            .all_outline_editing_markers()?
            .into_iter()
            .filter(|m| m.is_active(now_ms))
            .filter(|m| outline_id.is_none_or(|o| m.outline_id == o))
            .collect();
        out.sort_by(|a, b| {
            a.outline_id
                .cmp(&b.outline_id)
                .then_with(|| a.device_id.cmp(&b.device_id))
        });
        Ok(out)
    }

    /// Deterministic conflict revision when one side tombstoned an `OutlineNode`
    /// while another side edited it.
    fn store_outline_tombstone_conflict_rev(
        &mut self,
        winner: &OutlineNode,
        deleter_device: &str,
        delete_ts: i64,
    ) -> Result<bool> {
        let synthetic_del = format!("del:{deleter_device}:{delete_ts}");
        let cid = OutlineRev::conflict_id(&winner.head_rev, &synthetic_del);
        if self.row(&cid)?.is_some() {
            return Ok(false);
        }
        let ts = winner.modified_at.max(delete_ts);
        let rev = OutlineRev {
            id: cid.clone(),
            node_id: winner.id.clone(),
            outline_id: winner.outline_id.clone(),
            timestamp: ts,
            author: deleter_device.to_string(),
            op: OutlineOp::Conflict,
            base_rev: None,
            prev_text: Some(winner.text.clone()),
            new_text: Some("[deleted]".into()),
            prev_status: Some(winner.status),
            new_status: None,
            prev_parent_id: winner.parent_id.clone(),
            new_parent_id: None,
            prev_order_key: None,
            new_order_key: None,
            conflict_of: Some(winner.head_rev.clone()),
            secret_id: None,
            secret_label: None,
            prev_links: None,
            new_links: None,
        };
        let ct = self.encrypt_payload(&cid, &RecordPayload::OutlineRev(rev))?;
        self.write_row(&cid, ts, &self.device_id, false, &ct, None, true)?;
        self.record_rev_arrival(&cid)?;
        Ok(true)
    }
    /// Raw record rows on disk (for tests / diagnostics).
    pub fn raw_record_count(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("SELECT COUNT(*) FROM records", [], |r| r.get(0))?)
    }
}

#[cfg(test)]
mod unlinked_tests {
    use super::*;
    use crate::crypto::KdfParams;

    #[test]
    fn secrets_without_a_page_are_listed_as_unlinked() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::create_with_kdf(
            dir.path().join("u.vault"),
            "u",
            "correct horse battery",
            KdfParams::insecure_for_tests(),
        )
        .unwrap();
        let page = v.create_page("Alpha", "body").unwrap();
        let s = v
            .add_secret(page.id, "Phrase", SecretKind::Password, "x y z", "")
            .unwrap();
        // A secret whose page was deleted elsewhere (arrives later through sync).
        let mut stray = PageSecret::new(Uuid::new_v4(), "Stray", SecretKind::Password, "q");
        stray.created_at = s.created_at + 1;
        v.secrets.insert(stray.id, stray.clone());
        let list = v.unlinked_secrets();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, s.id);
        assert_eq!(list[0].page_title.as_deref(), Some("Alpha"));
        assert_eq!(list[1].id, stray.id);
        assert_eq!(list[1].page_title, None);
    }

    #[test]
    fn vault_mount_crud_uniqueness_and_search_exclusion() {
        let dir = tempfile::tempdir().unwrap();
        let primary_path = dir.path().join("primary.vault");
        let shared_path = dir.path().join("shared.vault");

        let mut primary = Vault::create(&primary_path, "Primary", "primary-pass-123").unwrap();
        let shared = Vault::create(&shared_path, "Shared Coordination", "shared-pass-123").unwrap();
        let shared_key_b64 = crate::crypto::b64(&shared.export_data_key());

        let m1 = primary
            .save_mount(VaultMount {
                id: String::new(),
                shared_vault_id: shared.vault_id().to_string(),
                display_name: "Coordination Alpha".into(),
                link_prefix: "Alpha".into(),
                data_key_b64: shared_key_b64.clone(),
                sync_server_url: Some("https://sync.example.com".into()),
                sync_token: Some("tok-example-1".into()),
                created_at: 0,
                modified_at: 0,
                device_id: String::new(),
            })
            .unwrap();
        assert!(m1.id.starts_with(VAULT_MOUNT_PREFIX));
        assert!(!format!("{m1:?}").contains(&shared_key_b64));
        assert!(!format!("{m1:?}").contains("tok-example-1"));

        // Duplicate link_prefix (case-insensitive) is rejected.
        let dup_prefix = primary.save_mount(VaultMount {
            id: String::new(),
            shared_vault_id: Uuid::new_v4().to_string(),
            display_name: "Other".into(),
            link_prefix: "alpha".into(),
            data_key_b64: shared_key_b64.clone(),
            sync_server_url: None,
            sync_token: None,
            created_at: 0,
            modified_at: 0,
            device_id: String::new(),
        });
        assert!(matches!(dup_prefix, Err(Error::AlreadyExists(_))));

        // Duplicate shared_vault_id is rejected.
        let dup_vault = primary.save_mount(VaultMount {
            id: String::new(),
            shared_vault_id: shared.vault_id().to_string(),
            display_name: "Other".into(),
            link_prefix: "Beta".into(),
            data_key_b64: shared_key_b64.clone(),
            sync_server_url: None,
            sync_token: None,
            created_at: 0,
            modified_at: 0,
            device_id: String::new(),
        });
        assert!(matches!(dup_vault, Err(Error::AlreadyExists(_))));

        // Mount records are never indexed in full-text search.
        assert!(primary.search("Coordination Alpha", 10).is_empty());
        assert!(primary.search("tok-example-1", 10).is_empty());

        // Persists across close/reopen.
        drop(primary);
        let mut reopened = Vault::open(&primary_path, "primary-pass-123").unwrap();
        let listed = reopened.list_mounts();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, m1.id);
        assert_eq!(listed[0].link_prefix, "Alpha");

        // Delete mount removes it cleanly.
        reopened.delete_mount(&m1.id).unwrap();
        assert!(reopened.list_mounts().is_empty());
    }

    #[test]
    fn create_from_bundle_with_key_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let src_path = dir.path().join("src.vault");
        let dst_path = dir.path().join("dst.vault");

        let mut src = Vault::create(&src_path, "Shared Hub", "hub-pass-123").unwrap();
        src.add_outline_node(
            None,
            "Root Plan",
            OutlineStatus::Open,
            "owner",
            Vec::new(),
            None,
            None,
        )
        .unwrap();
        let bundle = src.key_bundle().clone();
        let raw_key = src.export_data_key();

        let mut dst = Vault::create_from_bundle_with_key(&dst_path, bundle, &raw_key).unwrap();
        let dirty = src.pending_envelopes().unwrap();
        let report = dst.apply_remote(&dirty).unwrap();
        assert_eq!(report.rejected, 0);
        assert_eq!(dst.outline_roots(false).len(), 1);
        assert_eq!(dst.outline_roots(false)[0].text, "Root Plan");
    }

    #[test]
    fn wrapped_sealed_private_key_persists_in_primary_vault_meta() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("primary-sealed.vault");
        let mut v = Vault::create(&path, "Primary", "owner-pass-123").unwrap();

        let kp = crate::sealed::SealedKeypair::generate();
        let wrapped = kp
            .wrap("owner-pass-123", KdfParams::insecure_for_tests())
            .unwrap();
        v.set_sealed_private_key(Some(wrapped.clone())).unwrap();
        drop(v);

        let reopened = Vault::open(&path, "owner-pass-123").unwrap();
        let stored = reopened.sealed_private_key().expect("stored wrapped key");
        assert_eq!(stored.key_id, kp.key_id());
        let unwrapped = crate::sealed::SealedKeypair::unwrap(stored, "owner-pass-123").unwrap();
        assert_eq!(unwrapped.key_id(), kp.key_id());
    }

    #[test]
    fn ui_state_persists_mounted_page_and_outline_tabs_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tabs.vault");
        let mut v = Vault::create(&path, "Tabs", "pw-12345678").unwrap();
        let mut ui = v.ui_state().unwrap();
        ui.open_extra_tabs = vec![
            PersistedExtraTab {
                key: "page:shared-1:page-1".into(),
                kind: "page".into(),
                id: "page-1".into(),
                vault_id: Some("shared-1".into()),
                title: "Shared Notes".into(),
                mount_name: Some("Agents".into()),
            },
            PersistedExtraTab {
                key: "outline:shared-1:node-1".into(),
                kind: "outline".into(),
                id: "node-1".into(),
                vault_id: Some("shared-1".into()),
                title: "Agent Board".into(),
                mount_name: Some("Agents".into()),
            },
        ];
        ui.active_extra_tab_key = Some("outline:shared-1:node-1".into());
        v.set_ui_state(&ui).unwrap();
        drop(v);

        let reopened = Vault::open(&path, "pw-12345678").unwrap();
        let loaded = reopened.ui_state().unwrap();
        assert_eq!(loaded.open_extra_tabs.len(), 2);
        assert_eq!(
            loaded.open_extra_tabs[0].vault_id.as_deref(),
            Some("shared-1")
        );
        assert_eq!(loaded.open_extra_tabs[1].kind, "outline");
        assert_eq!(
            loaded.active_extra_tab_key.as_deref(),
            Some("outline:shared-1:node-1")
        );

        // Older UiState JSON without extra-tab fields still deserializes cleanly.
        let legacy: UiState =
            serde_json::from_str(r#"{"open_tab_page_ids":[],"active_tab_page_id":null}"#).unwrap();
        assert!(legacy.open_extra_tabs.is_empty());
        assert_eq!(legacy.active_extra_tab_key, None);
    }

    #[test]
    fn vault_directory_round_trip_search_exclusion_and_no_data_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("primary.vault");
        let mut primary = Vault::create(&path, "Primary", "pw-12345678").unwrap();

        let saved = primary
            .save_vault_directory_entry(VaultDirectoryEntry {
                id: String::new(),
                vault_id: "11111111-1111-4111-8111-111111111111".into(),
                name: "Work Wiki".into(),
                role: "owner".into(),
                sync_server_url: Some("https://sync.example.com/".into()),
                sync_token: Some("tok-standalone-secret".into()),
                mounted: false,
                source_device_name: Some("Mac".into()),
                updated_at: 0,
                device_id: String::new(),
            })
            .unwrap();
        assert_eq!(saved.id, "vdir_11111111-1111-4111-8111-111111111111");
        assert_eq!(
            saved.sync_server_url.as_deref(),
            Some("https://sync.example.com")
        );

        // Standalone entries must NEVER carry a data key in their serialized payload.
        let json = serde_json::to_string(&RecordPayload::VaultDirectory(saved.clone())).unwrap();
        assert!(!json.contains("data_key"));
        assert!(!json.contains("data_key_b64"));

        // Never indexed in full-text search.
        assert!(primary.search("Work Wiki", 10).is_empty());
        assert!(primary.search("tok-standalone-secret", 10).is_empty());

        // Survives close + reopen.
        drop(primary);
        let mut reopened = Vault::open(&path, "pw-12345678").unwrap();
        let list = reopened.list_vault_directory();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].vault_id, "11111111-1111-4111-8111-111111111111");
        assert_eq!(list[0].name, "Work Wiki");
        assert_eq!(list[0].role, "owner");
        assert!(!list[0].mounted);
        assert!(list[0].has_sync());

        // Delete tombstones the entry.
        reopened
            .delete_vault_directory_entry("11111111-1111-4111-8111-111111111111")
            .unwrap();
        assert!(reopened.list_vault_directory().is_empty());
        drop(reopened);
        let reopened2 = Vault::open(&path, "pw-12345678").unwrap();
        assert!(reopened2.list_vault_directory().is_empty());
    }
}
