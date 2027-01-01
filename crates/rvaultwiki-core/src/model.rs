//! Data model. Every type here is stored **only** as an encrypted record
//! inside the `.vault` SQLite file (see [`crate::vault`]).

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

/// Record id of the password-wrapped key bundle published to the sync server.
pub const KEYRING_RECORD_ID: &str = "__keyring__";
/// Record id of the (synced) vault metadata record.
pub const META_RECORD_ID: &str = "__meta__";
/// Default home page name (VoodooPad's convention).
pub const DEFAULT_PAGE_NAME: &str = "Index";
/// Largest attachment accepted (bytes, before encryption).
pub const MAX_ATTACHMENT_BYTES: usize = 20 * 1024 * 1024;
/// Current outline record schema version stored in `VaultMeta::outline_version`.
pub const OUTLINE_FORMAT_VERSION: u32 = 1;
/// Record ID prefix for outline nodes (`node_<uuid>`).
pub const OUTLINE_NODE_PREFIX: &str = "node_";
/// Record ID prefix for append-only outline revisions (`rev_<uuid>` or `rev_cf_<hex>`).
pub const OUTLINE_REV_PREFIX: &str = "rev_";
/// Record ID prefix reserved for write-only sealed secrets (`ssec_<uuid>`).
pub const SEALED_SECRET_PREFIX: &str = "ssec_";
/// Record ID prefix reserved for mounted shared vaults (`mount_<uuid>`).
pub const VAULT_MOUNT_PREFIX: &str = "mount_";
/// Record ID prefix for synced vault directory entries stored inside a primary vault.
pub const VAULT_DIR_PREFIX: &str = "vdir_";
/// Record ID prefix for outline "editing" markers. It starts with `rev_` on
/// purpose: older app versions skip `rev_` records when opening a vault and
/// ignore ones that are not outline revisions, so a marker never shows up as a
/// record "made by a newer version" there.
pub const OUTLINE_EDITING_PREFIX: &str = "rev_editing_";
/// How far ahead an editing marker's `editing_until` is set (2 minutes).
pub const OUTLINE_EDITING_TTL_MS: i64 = 120_000;

/// Normalised link key for a page name or alias: trimmed, whitespace
/// collapsed, lowercase. `"  Pop!_OS  Notes "` → `"pop!_os notes"`.
pub fn page_key(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// One wiki page (Markdown body).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Zeroize)]
pub struct Page {
    #[zeroize(skip)]
    pub id: Uuid,
    pub display_name: String,
    /// Lowercase link key (see [`page_key`]).
    pub key: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub body_md: String,
    #[serde(default = "default_true")]
    pub should_highlight_links: bool,
    pub created_at: i64,
    pub modified_at: i64,
    #[serde(default)]
    pub deleted: bool,
    /// Device that made the last edit (used for deterministic sync tie-breaks).
    #[serde(default)]
    pub device_id: String,
    /// Set on a page created to preserve the losing side of a sync conflict.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[zeroize(skip)]
    pub conflict_of: Option<Uuid>,
    /// Opt this page out of *automatic* linking of its title and aliases in
    /// other pages. Explicit `[[Title]]` links still resolve.
    #[serde(default)]
    pub no_autolink: bool,
    /// Words / phrases (stored as [`page_key`]s) that must not be auto-linked
    /// on *this* page. Explicit `[[Title]]` links are unaffected.
    #[serde(default)]
    pub unlinked_words: Vec<String>,
    /// SHA-256 hex fingerprints of detected values the user marked "not a
    /// secret" on this page (never the values themselves).
    #[serde(default)]
    pub dismissed_secrets: Vec<String>,
}

fn default_true() -> bool {
    true
}

impl Page {
    pub fn new(display_name: &str, body_md: &str) -> Self {
        let now = crate::now_ms();
        Self {
            id: Uuid::new_v4(),
            display_name: display_name.trim().to_string(),
            key: page_key(display_name),
            aliases: Vec::new(),
            categories: Vec::new(),
            body_md: body_md.to_string(),
            should_highlight_links: true,
            created_at: now,
            modified_at: now,
            deleted: false,
            device_id: String::new(),
            conflict_of: None,
            no_autolink: false,
            unlinked_words: Vec::new(),
            dismissed_secrets: Vec::new(),
        }
    }

    /// Opaque revision token of the user-editable content (title, aliases,
    /// categories and body). Two pages with the same token have the same
    /// content. Used as the expected revision when saving an open draft, so an
    /// edit made elsewhere in the meantime (e.g. by sync) is never silently
    /// overwritten. Metadata such as link preferences does not change it.
    /// RAM / IPC only: never stored.
    pub fn content_rev(&self) -> String {
        use sha2::{Digest, Sha256};
        use std::fmt::Write as _;
        let mut h = Sha256::new();
        for part in [&self.display_name, &self.body_md] {
            h.update((part.len() as u64).to_le_bytes());
            h.update(part.as_bytes());
        }
        for list in [&self.aliases, &self.categories] {
            h.update((list.len() as u64).to_le_bytes());
            for item in list {
                h.update((item.len() as u64).to_le_bytes());
                h.update(item.as_bytes());
            }
        }
        let digest = h.finalize();
        let mut out = String::with_capacity(32);
        for b in &digest[..16] {
            let _ = write!(out, "{b:02x}");
        }
        out
    }

    /// Every link key this page answers to (its own key plus alias keys).
    pub fn link_keys(&self) -> Vec<String> {
        let mut out = vec![page_key(&self.display_name)];
        for a in &self.aliases {
            let k = page_key(a);
            if !k.is_empty() && !out.contains(&k) {
                out.push(k);
            }
        }
        out
    }
}

/// What sort of secret a [`PageSecret`] holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SecretKind {
    ApiKey,
    BearerToken,
    Password,
    PrivateKey,
    ConnectionString,
    GenericSecret,
}

impl SecretKind {
    pub fn label(self) -> &'static str {
        match self {
            SecretKind::ApiKey => "API key",
            SecretKind::BearerToken => "Token",
            SecretKind::Password => "Password",
            SecretKind::PrivateKey => "Private key",
            SecretKind::ConnectionString => "Connection string",
            SecretKind::GenericSecret => "Secret",
        }
    }
}

/// A secret attached to a page. Its value is never shown in the page text,
/// never indexed for search and never logged; `Debug` redacts it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageSecret {
    pub id: Uuid,
    pub page_id: Uuid,
    pub label: String,
    pub kind: SecretKind,
    pub value: Zeroizing<String>,
    #[serde(default)]
    pub notes: String,
    /// Account / user name or e-mail this secret belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// Site / host the secret is for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub created_at: i64,
    pub modified_at: i64,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub device_id: String,
}

impl Zeroize for PageSecret {
    fn zeroize(&mut self) {
        self.label.zeroize();
        self.value.zeroize();
        self.notes.zeroize();
        self.username.zeroize();
        self.url.zeroize();
    }
}

impl std::fmt::Debug for PageSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PageSecret")
            .field("id", &self.id)
            .field("page_id", &self.page_id)
            .field("kind", &self.kind)
            .field("value", &"<redacted>")
            .finish_non_exhaustive()
    }
}

impl PageSecret {
    pub fn new(page_id: Uuid, label: &str, kind: SecretKind, value: &str) -> Self {
        let now = crate::now_ms();
        Self {
            id: Uuid::new_v4(),
            page_id,
            label: label.to_string(),
            kind,
            value: Zeroizing::new(value.to_string()),
            notes: String::new(),
            username: None,
            url: None,
            created_at: now,
            modified_at: now,
            deleted: false,
            device_id: String::new(),
        }
    }
}

/// A file attached to a page (images, PDFs, imported RTFD attachments…).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Zeroize)]
pub struct Attachment {
    #[zeroize(skip)]
    pub id: Uuid,
    #[zeroize(skip)]
    pub page_id: Uuid,
    pub filename: String,
    pub mime_type: String,
    #[serde(with = "b64bytes")]
    pub data: Vec<u8>,
    pub created_at: i64,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub modified_at: i64,
    #[serde(default)]
    pub device_id: String,
}

impl std::fmt::Debug for Attachment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Attachment")
            .field("id", &self.id)
            .field("page_id", &self.page_id)
            .field("mime_type", &self.mime_type)
            .field("bytes", &self.data.len())
            .finish_non_exhaustive()
    }
}

impl Attachment {
    pub fn new(page_id: Uuid, filename: &str, mime_type: &str, data: Vec<u8>) -> Self {
        let now = crate::now_ms();
        Self {
            id: Uuid::new_v4(),
            page_id,
            filename: filename.to_string(),
            mime_type: mime_type.to_string(),
            data,
            created_at: now,
            deleted: false,
            modified_at: now,
            device_id: String::new(),
        }
    }

    /// Metadata without the file bytes (for listings).
    pub fn info(&self) -> AttachmentInfo {
        AttachmentInfo {
            id: self.id,
            page_id: self.page_id,
            filename: self.filename.clone(),
            mime_type: self.mime_type.clone(),
            size: self.data.len(),
            created_at: self.created_at,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentInfo {
    pub id: Uuid,
    pub page_id: Uuid,
    pub filename: String,
    pub mime_type: String,
    pub size: usize,
    pub created_at: i64,
}

/// Public X25519 recipient key published in [`VaultMeta`] for write-only sealed secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Zeroize)]
pub struct SealedSecretKeyMeta {
    /// Base64-encoded 32-byte X25519 public key.
    pub public_key: String,
    /// Deterministic 64-char lowercase hex SHA-256 fingerprint of the raw public key.
    pub key_id: String,
    #[zeroize(skip)]
    pub version: u32,
}

/// Synced, vault-wide metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Zeroize)]
pub struct VaultMeta {
    pub vault_name: String,
    #[zeroize(skip)]
    pub default_page_id: Option<Uuid>,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub device_id: String,
    /// Automatically link CamelCase WikiWords (e.g. `MyNewPage`) even when no
    /// page with that name exists yet (VoodooPad-style). On by default.
    #[serde(default = "default_true")]
    #[zeroize(skip)]
    pub autolink_camelcase: bool,
    /// Words (stored as [`page_key`]s) that are never auto-linked anywhere in
    /// the vault ("Never auto-link …" on a CamelCase word). Explicit
    /// `[[Word]]` links still resolve.
    #[serde(default)]
    pub ignored_autolink_words: Vec<String>,
    /// Outline schema version. `None` for vaults that have not used outlines yet.
    /// If greater than [`OUTLINE_FORMAT_VERSION`], outline writes are blocked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[zeroize(skip)]
    pub outline_version: Option<u32>,
    /// Published X25519 public key for write-only sealed secrets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed_secret_key: Option<SealedSecretKeyMeta>,
    /// Owner's passphrase-wrapped X25519 private key (stored in the primary
    /// vault so it syncs encrypted across the owner's devices).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[zeroize(skip)]
    pub sealed_private_key: Option<crate::sealed::WrappedSealedPrivateKey>,
}

impl Default for VaultMeta {
    fn default() -> Self {
        Self {
            vault_name: String::new(),
            default_page_id: None,
            updated_at: 0,
            device_id: String::new(),
            autolink_camelcase: true,
            ignored_autolink_words: Vec::new(),
            outline_version: None,
            sealed_secret_key: None,
            sealed_private_key: None,
        }
    }
}

/// A persisted non-primary-page tab (mounted vault page, mounted outline, or
/// primary outline) stored inside local `UiState`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedExtraTab {
    /// Unique tab key (e.g. `outline:primary:<id>`, `outline:<vault_id>:<id>`, `page:<vault_id>:<id>`).
    pub key: String,
    /// `"page"` or `"outline"`.
    pub kind: String,
    /// Page UUID or outline node ID.
    pub id: String,
    /// Mounted shared vault ID (`None` for primary-vault outlines).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_id: Option<String>,
    /// Cached title shown while the mount is still opening.
    #[serde(default)]
    pub title: String,
    /// Cached mount display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount_name: Option<String>,
}

/// Per-device UI state (open tabs etc.). Stored encrypted in the local vault
/// file only, so every machine remembers its own tabs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiState {
    #[serde(default)]
    pub open_tab_page_ids: Vec<Uuid>,
    #[serde(default)]
    pub active_tab_page_id: Option<Uuid>,
    /// Open mounted-vault page tabs and outline tabs (primary or mounted).
    #[serde(default)]
    pub open_extra_tabs: Vec<PersistedExtraTab>,
    /// Active extra tab key, if an outline or mounted page was active when closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_extra_tab_key: Option<String>,
    /// When the whole vault locks itself: once per app launch / calendar day
    /// (the default, also for older vault files) or after an idle timeout.
    #[serde(default = "default_lock_mode")]
    pub lock_mode: LockMode,
    /// Idle minutes before the app locks itself when `lock_mode` is
    /// [`LockMode::Idle`] (1..=240).
    #[serde(default = "default_auto_lock")]
    pub auto_lock_minutes: u32,
    /// Minutes that Show / Copy / Edit on secrets stay allowed after typing
    /// the master password, on devices without Face ID / Touch ID / an app PIN
    /// (1..=240). Devices with one of those confirm every secret access.
    #[serde(default = "default_secret_unlock_minutes")]
    pub secret_unlock_minutes: u32,
    /// Kept for older vault files. Sync is always automatic once configured,
    /// so this no longer gates anything.
    #[serde(default = "default_true")]
    pub auto_sync: bool,
}

fn default_auto_lock() -> u32 {
    10
}

fn default_lock_mode() -> LockMode {
    LockMode::Daily
}

fn default_secret_unlock_minutes() -> u32 {
    30
}

/// How the whole vault locks itself (see [`UiState::lock_mode`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LockMode {
    /// Stay unlocked until the app quits or a new local calendar day starts.
    #[default]
    Daily,
    /// Lock after `auto_lock_minutes` without activity.
    Idle,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            open_tab_page_ids: Vec::new(),
            active_tab_page_id: None,
            open_extra_tabs: Vec::new(),
            active_extra_tab_key: None,
            lock_mode: default_lock_mode(),
            auto_lock_minutes: default_auto_lock(),
            secret_unlock_minutes: default_secret_unlock_minutes(),
            auto_sync: true,
        }
    }
}

/// Status tag for an [`OutlineNode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutlineStatus {
    #[default]
    Open,
    Decided,
    Done,
    Blocked,
    Info,
}

impl OutlineStatus {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "open" => Some(Self::Open),
            "decided" => Some(Self::Decided),
            "done" => Some(Self::Done),
            "blocked" => Some(Self::Blocked),
            "info" => Some(Self::Info),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Decided => "decided",
            Self::Done => "done",
            Self::Blocked => "blocked",
            Self::Info => "info",
        }
    }
}

impl std::fmt::Display for OutlineStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A labelled external or internal reference attached to an [`OutlineNode`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Zeroize)]
pub struct OutlineLink {
    pub label: String,
    pub target: String,
}

/// Operation kind recorded by an append-only [`OutlineRev`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutlineOp {
    Create,
    Edit,
    Move,
    Status,
    Delete,
    Restore,
    Archive,
    Conflict,
    SecretAdd,
    SecretRemove,
}

impl OutlineOp {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Edit => "edit",
            Self::Move => "move",
            Self::Status => "status",
            Self::Delete => "delete",
            Self::Restore => "restore",
            Self::Archive => "archive",
            Self::Conflict => "conflict",
            Self::SecretAdd => "secret_add",
            Self::SecretRemove => "secret_remove",
        }
    }
}

impl std::fmt::Display for OutlineOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One node in an encrypted outline page.
///
/// Root outline pages have `outline_id == id` and `parent_id == None`; their
/// `text` is the outline page title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Zeroize)]
pub struct OutlineNode {
    pub id: String,
    pub outline_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub order_key: String,
    pub text: String,
    #[serde(default)]
    #[zeroize(skip)]
    pub status: OutlineStatus,
    pub author: String,
    pub modified_by: String,
    pub created_at: i64,
    pub modified_at: i64,
    #[serde(default)]
    pub deleted: bool,
    pub head_rev: String,
    #[serde(default)]
    pub links: Vec<OutlineLink>,
    #[serde(default)]
    pub device_id: String,
}

impl OutlineNode {
    pub fn new_id() -> String {
        format!("{OUTLINE_NODE_PREFIX}{}", Uuid::new_v4())
    }

    pub fn is_root(&self) -> bool {
        self.parent_id.is_none() && self.outline_id == self.id
    }
}

/// One append-only revision entry for an [`OutlineNode`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Zeroize)]
pub struct OutlineRev {
    pub id: String,
    pub node_id: String,
    pub outline_id: String,
    pub timestamp: i64,
    pub author: String,
    #[zeroize(skip)]
    pub op: OutlineOp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_rev: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[zeroize(skip)]
    pub prev_status: Option<OutlineStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[zeroize(skip)]
    pub new_status: Option<OutlineStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_parent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_parent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_order_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_order_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict_of: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_label: Option<String>,
    /// Links before a change to an outline node's links (link edits only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_links: Option<Vec<OutlineLink>>,
    /// Links after a change to an outline node's links (link edits only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_links: Option<Vec<OutlineLink>>,
}

impl OutlineRev {
    pub fn new_id() -> String {
        format!("{OUTLINE_REV_PREFIX}{}", Uuid::new_v4())
    }

    /// Deterministic conflict revision ID derived from the two colliding
    /// `head_rev` IDs so repeated merges never create duplicate conflict records.
    pub fn conflict_id(rev_a: &str, rev_b: &str) -> String {
        use sha2::{Digest, Sha256};
        let (first, second) = if rev_a <= rev_b {
            (rev_a, rev_b)
        } else {
            (rev_b, rev_a)
        };
        let mut hasher = Sha256::new();
        hasher.update(first.as_bytes());
        hasher.update(b"\0");
        hasher.update(second.as_bytes());
        let digest = hasher.finalize();
        let mut hex = String::with_capacity(32);
        for b in &digest[..16] {
            use std::fmt::Write as _;
            let _ = write!(hex, "{b:02x}");
        }
        format!("{OUTLINE_REV_PREFIX}cf_{hex}")
    }
}
/// One write-only sealed secret deposited on an outline node (`ssec_<uuid>`).
///
/// Its inner `sealed` payload is encrypted to the vault owner's X25519 public
/// key so agents with access to the coordination vault can deposit credentials
/// without ever being able to unseal them. Never indexed in full-text search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Zeroize)]
pub struct SealedSecretRecord {
    pub id: String,
    pub outline_id: String,
    pub node_id: String,
    pub label: String,
    pub author: String,
    pub created_at: i64,
    pub key_id: String,
    #[zeroize(skip)]
    pub version: u32,
    pub ephemeral_public_key: String,
    pub nonce: String,
    pub sealed: String,
    #[serde(default)]
    pub device_id: String,
}

impl SealedSecretRecord {
    pub fn new_id() -> String {
        format!("{SEALED_SECRET_PREFIX}{}", Uuid::new_v4())
    }
}

/// Non-secret metadata for a [`SealedSecretRecord`] (returned by list calls).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SealedSecretSummary {
    pub id: String,
    pub outline_id: String,
    pub node_id: String,
    pub label: String,
    pub author: String,
    pub created_at: i64,
    pub key_id: String,
}

/// Result of depositing a write-only sealed secret onto an outline node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SealedDepositResult {
    pub secret_id: String,
    pub reference: String,
    pub node: OutlineNode,
    pub rev: OutlineRev,
}

/// A mounted shared vault stored inside the owner's primary vault (`mount_<uuid>`).
///
/// Stored encrypted inside the primary vault so unlocking the primary vault
/// automatically opens mounted shared vaults across all owner devices without
/// switching vaults. Never indexed in full-text search.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Zeroize)]
pub struct VaultMount {
    pub id: String,
    pub shared_vault_id: String,
    pub display_name: String,
    pub link_prefix: String,
    pub data_key_b64: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_server_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_token: Option<String>,
    pub created_at: i64,
    pub modified_at: i64,
    #[serde(default)]
    pub device_id: String,
}

impl std::fmt::Debug for VaultMount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VaultMount")
            .field("id", &self.id)
            .field("shared_vault_id", &self.shared_vault_id)
            .field("display_name", &self.display_name)
            .field("link_prefix", &self.link_prefix)
            .field("data_key_b64", &"<redacted>")
            .field("sync_server_url", &self.sync_server_url)
            .field(
                "sync_token",
                &self.sync_token.as_ref().map(|_| "<redacted>"),
            )
            .finish_non_exhaustive()
    }
}

impl VaultMount {
    pub fn new_id() -> String {
        format!("{VAULT_MOUNT_PREFIX}{}", Uuid::new_v4())
    }
}

/// Normalize a cross-vault link prefix (trimmed, collapsed whitespace).
pub fn normalize_link_prefix(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn default_dir_role() -> String {
    "owner".into()
}

/// An encrypted vault directory entry stored inside a primary vault (`vdir_<vault_id>`).
///
/// Tracks other vaults the owner creates or joins across their devices so a new
/// vault can be discovered and added on another device without scanning a QR
/// code. Standalone entries MUST NOT contain the vault's data key — adding a
/// discovered vault still requires its master password. Never indexed in search.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Zeroize)]
pub struct VaultDirectoryEntry {
    /// Record ID: always `vdir_<vault_id>`.
    pub id: String,
    pub vault_id: String,
    pub name: String,
    /// `"owner"` or `"member"` from this device's perspective.
    #[serde(default = "default_dir_role")]
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_server_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_token: Option<String>,
    /// `true` when this vault is also mounted inside the primary vault; `false` for standalone vaults.
    #[serde(default)]
    pub mounted: bool,
    /// Friendly device label where this entry was last updated (e.g. `"Mac"`, `"iPhone"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_device_name: Option<String>,
    pub updated_at: i64,
    #[serde(default)]
    pub device_id: String,
}

impl std::fmt::Debug for VaultDirectoryEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VaultDirectoryEntry")
            .field("id", &self.id)
            .field("vault_id", &self.vault_id)
            .field("name", &self.name)
            .field("role", &self.role)
            .field("sync_server_url", &self.sync_server_url)
            .field(
                "sync_token",
                &self.sync_token.as_ref().map(|_| "<redacted>"),
            )
            .field("mounted", &self.mounted)
            .field("source_device_name", &self.source_device_name)
            .field("updated_at", &self.updated_at)
            .finish_non_exhaustive()
    }
}

impl VaultDirectoryEntry {
    pub fn record_id(vault_id: &str) -> String {
        format!("{VAULT_DIR_PREFIX}{vault_id}")
    }

    pub fn has_sync(&self) -> bool {
        self.sync_server_url
            .as_deref()
            .is_some_and(|u| !u.trim().is_empty())
            && self
                .sync_token
                .as_deref()
                .is_some_and(|t| !t.trim().is_empty())
    }
}

/// One decrypted record as stored inside a ciphertext.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum RecordPayload {
    Page(Page),
    Secret(PageSecret),
    Attachment(Attachment),
    Meta(VaultMeta),
    OutlineNode(OutlineNode),
    OutlineRev(OutlineRev),
    SealedSecret(SealedSecretRecord),
    VaultMount(VaultMount),
    VaultDirectory(VaultDirectoryEntry),
    OutlineEditing(OutlineEditingMarker),
}

/// A synced "someone is editing this outline right now" marker.
///
/// One record per outline and device (`rev_editing_<outline_id>_<device_id>`).
/// The app refreshes it while an item is being edited and sets
/// `editing_until` to 0 when editing stops. A marker counts as active only
/// while `editing_until` is in the future, so a crash or a lost device leaves
/// nothing stuck. Markers are not outline nodes or revisions: they never show
/// in outline history, change dots, or count as changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutlineEditingMarker {
    /// Record ID: `rev_editing_<outline_id>_<device_id>`.
    pub id: String,
    /// Root outline node ID (`node_<uuid>`).
    pub outline_id: String,
    /// Device that wrote the marker.
    pub device_id: String,
    /// Author name that device writes as ("Owner" unless a member label is set).
    pub author: String,
    /// Unix ms until which the outline counts as being edited (0 = not editing).
    pub editing_until: i64,
    /// Unix ms when the marker was last written.
    pub updated_at: i64,
}

impl OutlineEditingMarker {
    pub fn record_id(outline_id: &str, device_id: &str) -> String {
        format!("{OUTLINE_EDITING_PREFIX}{outline_id}_{device_id}")
    }

    /// Active while editing and not yet expired.
    pub fn is_active(&self, now_ms: i64) -> bool {
        self.editing_until > now_ms
    }
}

impl RecordPayload {
    /// `(timestamp, device id)` used for last-write-wins ordering.
    pub fn version(&self) -> (i64, &str) {
        match self {
            RecordPayload::Page(p) => (p.modified_at, &p.device_id),
            RecordPayload::Secret(s) => (s.modified_at, &s.device_id),
            RecordPayload::Attachment(a) => (a.modified_at.max(a.created_at), &a.device_id),
            RecordPayload::Meta(m) => (m.updated_at, &m.device_id),
            RecordPayload::OutlineNode(n) => (n.modified_at, &n.device_id),
            RecordPayload::OutlineRev(r) => (r.timestamp, ""),
            RecordPayload::SealedSecret(s) => (s.created_at, &s.device_id),
            RecordPayload::VaultMount(m) => (m.modified_at, &m.device_id),
            RecordPayload::VaultDirectory(e) => (e.updated_at, &e.device_id),
            RecordPayload::OutlineEditing(m) => (m.updated_at, &m.device_id),
        }
    }
}

mod b64bytes {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&crate::crypto::b64(v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        crate::crypto::unb64(&s).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_normalised() {
        assert_eq!(page_key("  Pop!_OS   Notes "), "pop!_os notes");
        assert_eq!(page_key("NOTES"), "notes");
        let mut p = Page::new("Home Server", "");
        p.aliases = vec!["HomeLab".into(), "home server".into(), " ".into()];
        assert_eq!(p.link_keys(), vec!["home server", "homelab"]);
    }

    #[test]
    fn secret_debug_is_redacted() {
        let s = PageSecret::new(Uuid::new_v4(), "x", SecretKind::Password, "hunter2-value");
        assert!(!format!("{s:?}").contains("hunter2"));
        let a = Attachment::new(Uuid::new_v4(), "a.txt", "text/plain", b"abc".to_vec());
        let j = serde_json::to_string(&a).unwrap();
        assert!(j.contains("YWJj"));
        let back: Attachment = serde_json::from_str(&j).unwrap();
        assert_eq!(back.data, b"abc");
    }

    #[test]
    fn page_defaults_on_deserialize() {
        let p: Page = serde_json::from_str(&format!(
            r#"{{"id":"{}","display_name":"A","key":"a","created_at":1,"modified_at":2}}"#,
            Uuid::new_v4()
        ))
        .unwrap();
        assert!(p.should_highlight_links);
        assert!(p.aliases.is_empty() && !p.deleted);
        // Fields added later default cleanly for pre-existing vault payloads.
        assert!(!p.no_autolink);
        assert!(p.unlinked_words.is_empty() && p.dismissed_secrets.is_empty());
    }

    #[test]
    fn page_autolink_fields_round_trip() {
        let mut p = Page::new("Write", "");
        p.no_autolink = true;
        p.unlinked_words = vec!["write".into()];
        p.dismissed_secrets = vec!["ab12".into()];
        let back: Page = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(back, p);
        assert!(back.no_autolink);
    }

    #[test]
    fn vault_meta_link_settings_are_backwards_compatible() {
        let old = r#"{"vault_name":"Old","default_page_id":null,"updated_at":1,"device_id":"d"}"#;
        let m: VaultMeta = serde_json::from_str(old).unwrap();
        assert!(
            m.autolink_camelcase,
            "older vaults get CamelCase linking on"
        );
        assert!(m.ignored_autolink_words.is_empty());
        assert!(VaultMeta::default().autolink_camelcase);
        let mut m2 = m.clone();
        m2.autolink_camelcase = false;
        m2.ignored_autolink_words = vec!["mynewpage".into()];
        let back: VaultMeta = serde_json::from_str(&serde_json::to_string(&m2).unwrap()).unwrap();
        assert_eq!(back, m2);
    }

    #[test]
    fn secret_record_metadata_is_backwards_compatible() {
        let id = Uuid::new_v4();
        let old = format!(
            r#"{{"id":"{id}","page_id":"{id}","label":"x","kind":"Password","value":"example-pass-1234","created_at":1,"modified_at":2}}"#
        );
        let s: PageSecret = serde_json::from_str(&old).unwrap();
        assert!(s.username.is_none() && s.url.is_none() && s.notes.is_empty());
        // Absent metadata is not written back out.
        let j = serde_json::to_string(&s).unwrap();
        assert!(!j.contains("username") && !j.contains("\"url\""));
        let mut s2 = s.clone();
        s2.username = Some("user@example.com".into());
        s2.url = Some("https://example.com".into());
        s2.notes = "synthetic".into();
        let back: PageSecret = serde_json::from_str(&serde_json::to_string(&s2).unwrap()).unwrap();
        assert_eq!(back, s2);
        assert!(!format!("{back:?}").contains("example-pass-1234"));
    }

    #[test]
    fn ui_state_defaults_and_old_files() {
        let d = UiState::default();
        assert_eq!(d.lock_mode, LockMode::Daily);
        assert_eq!(d.secret_unlock_minutes, 30);
        assert_eq!(d.auto_lock_minutes, 10);
        // A vault written before lock modes existed (it had picked 10 idle
        // minutes) now locks daily and gets the 30-minute secret window.
        let old = r#"{"open_tab_page_ids":[],"active_tab_page_id":null,"auto_lock_minutes":15,"auto_sync":false}"#;
        let u: UiState = serde_json::from_str(old).unwrap();
        assert_eq!(u.lock_mode, LockMode::Daily);
        assert_eq!(u.auto_lock_minutes, 15);
        assert_eq!(u.secret_unlock_minutes, 30);
        let empty: UiState = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, UiState::default());
        // Round trip with the lowercase wire names the UI uses.
        let idle = UiState {
            lock_mode: LockMode::Idle,
            secret_unlock_minutes: 5,
            ..Default::default()
        };
        let j = serde_json::to_string(&idle).unwrap();
        assert!(j.contains(r#""lock_mode":"idle""#), "{j}");
        assert_eq!(serde_json::from_str::<UiState>(&j).unwrap(), idle);
        assert!(serde_json::to_string(&d)
            .unwrap()
            .contains(r#""lock_mode":"daily""#));
    }
}
