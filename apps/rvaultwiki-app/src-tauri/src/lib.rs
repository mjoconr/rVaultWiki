//! Tauri 2 backend: exposes the encrypted wiki vault to the React UI.
//!
//! Only the currently unlocked vault is held in memory (behind a mutex);
//! locking drops it, which zeroizes the vault key. Secret values never travel
//! to the web view unless the user explicitly presses **Show** or **Edit**;
//! **Copy** is done entirely on the Rust side.
//!
//! Locking has two tiers:
//! * **The vault** locks when the app quits and, by default, when a new local
//!   calendar day starts (or, if the user picks it, after an idle timeout).
//! * **Secrets** (Show / Copy / Edit) need a fresh Face ID / Touch ID / app PIN
//!   confirmation every time on devices that have one, or the master password
//!   at most every `secret_unlock_minutes` elsewhere. Enforced here in Rust:
//!   `reveal_secret` / `copy_secret` fail with [`SECRET_AUTH_REQUIRED`] until
//!   `authorize_secret_access` succeeds.

mod directory;
#[cfg(target_os = "macos")]
mod drag_drop_macos;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod drop_collect;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod drop_payload;
mod live_sync;
mod mounts;
mod outliner;
mod pairing;
mod quick_unlock;
mod shared;
mod updater;
mod vaults;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine as _;
use rvaultwiki_core::autolock::{self, LocalDay};
use rvaultwiki_core::invite::{self, parse_sync_invite};
use rvaultwiki_core::model::{AttachmentInfo, LockMode, Page, PageSecret, SecretKind, UiState};
use rvaultwiki_core::pairing::PairingPayload;
use rvaultwiki_core::secrets::{self, SecretCandidate};
use rvaultwiki_core::sync::{self, SyncClient, SyncReport};
use rvaultwiki_core::vault::{PageEdit, PageSaveOutcome, SyncConfig, VaultStats};
use rvaultwiki_core::wiki::{LinkSpan, PageRef, SearchHit};
use rvaultwiki_core::Vault;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tokio::sync::Mutex;
use uuid::Uuid;
use zeroize::Zeroizing;

/// The backend locks one minute after the UI's own idle timer as a backstop,
/// so a frozen or hidden web view can't keep the vault open.
const BACKEND_GRACE: Duration = Duration::from_secs(60);
const AUTO_LOCK_TICK: Duration = Duration::from_secs(15);
const MIN_NEW_PASSWORD_CHARS: usize = 8;
/// Default seconds before a copied secret is wiped from the clipboard.
const DEFAULT_CLIPBOARD_SECS: u64 = 30;
const MAX_CLIPBOARD_SECS: u64 = 120;
/// Error returned by `reveal_secret` / `copy_secret` until the user confirms
/// with Face ID / Touch ID / PIN / master password (`authorize_secret_access`).
const SECRET_AUTH_REQUIRED: &str = "SECRET_AUTH_REQUIRED";
/// A Face ID / Touch ID / PIN confirmation allows one Show / Copy / Edit of
/// one secret, used within this time.
const SECRET_PERMIT_TTL: Duration = Duration::from_secs(15);

pub(crate) type CmdResult<T> = Result<T, String>;

/// How secret access is confirmed on this device for the open vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum SecretAuthMode {
    /// An interactive OS prompt: Touch ID / Apple Watch on a Mac, Face ID /
    /// device passcode on iPhone. Every access is confirmed.
    Biometric,
    /// The app PIN for this vault on this device. Every access is confirmed.
    Pin,
    /// No interactive fast unlock (Windows / Linux without a PIN, a Mac
    /// without Touch ID or Watch): the master password opens a time window.
    Password,
}

impl SecretAuthMode {
    fn fast(self) -> bool {
        self != SecretAuthMode::Password
    }
}

/// Who may see secret values right now. Cleared whenever the vault locks.
#[derive(Debug, Default)]
struct SecretAuth {
    /// One-shot permit for one secret (fast unlock tier).
    permit: Option<(Uuid, Instant)>,
    /// Master-password window (password tier).
    unlocked_until: Option<Instant>,
}

impl SecretAuth {
    fn grant_permit(&mut self, id: Uuid, now: Instant) {
        self.permit = Some((id, now + SECRET_PERMIT_TTL));
    }

    fn grant_window(&mut self, now: Instant, minutes: u32) {
        let mins = u64::from(autolock::clamp_minutes(minutes));
        self.unlocked_until = Some(now + Duration::from_secs(mins * 60));
    }

    fn clear(&mut self) {
        *self = Self::default();
    }

    /// Time left in the master-password window, if it is open.
    fn remaining(&self, now: Instant) -> Option<Duration> {
        self.unlocked_until
            .and_then(|t| t.checked_duration_since(now))
            .filter(|d| !d.is_zero())
    }

    /// May secret `id` be shown / copied now? A matching, unexpired permit is
    /// used up. With fast unlock (`fast`) only a permit counts; otherwise an
    /// open master-password window does too.
    fn allow(&mut self, id: Uuid, fast: bool, now: Instant) -> bool {
        match self.permit {
            Some((_, exp)) if now >= exp => self.permit = None,
            Some((pid, _)) if pid == id => {
                self.permit = None;
                return true;
            }
            _ => {}
        }
        !fast && self.remaining(now).is_some()
    }
}

/// Local calendar date at Unix time `unix_secs`, using the operating system's
/// time-zone rules (C library `localtime`). Falls back to the UTC date if the
/// C library can't convert the time.
fn local_day_at(unix_secs: i64) -> LocalDay {
    let t = unix_secs as libc::time_t;
    // SAFETY: `tm` is plain old data (all-zero is a valid value), and both
    // pointers are valid for the duration of the call. The re-entrant
    // variants are used, so no shared static buffer is involved.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    #[cfg(unix)]
    let ok = unsafe { !libc::localtime_r(&t, &mut tm).is_null() };
    #[cfg(windows)]
    let ok = unsafe { libc::localtime_s(&mut tm, &t) == 0 };
    if !ok {
        return utc_day_at(unix_secs);
    }
    (
        tm.tm_year + 1900,
        u32::try_from(tm.tm_mon + 1).unwrap_or(1),
        u32::try_from(tm.tm_mday).unwrap_or(1),
    )
}

/// UTC calendar date at Unix time `unix_secs` (Howard Hinnant's civil_from_days).
fn utc_day_at(unix_secs: i64) -> LocalDay {
    let z = unix_secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (
        i32::try_from(y).unwrap_or(1970),
        u32::try_from(m).unwrap_or(1),
        u32::try_from(d).unwrap_or(1),
    )
}

fn unix_now_secs() -> i64 {
    rvaultwiki_core::now_ms().div_euclid(1000)
}

/// Today's local calendar date.
fn today() -> LocalDay {
    local_day_at(unix_now_secs())
}

pub(crate) struct AppState {
    pub(crate) vault: Mutex<Option<Vault>>,
    pub(crate) mounted_vaults: Mutex<HashMap<String, mounts::MountedVaultState>>,
    pub(crate) directory: Mutex<directory::DirectoryCache>,
    pub(crate) sealed_keypair: StdMutex<Option<rvaultwiki_core::sealed::SealedKeypair>>,
    last_activity: StdMutex<Instant>,
    /// Idle minutes before auto-lock (from the vault's UI state).
    auto_lock_minutes: AtomicU32,
    /// `true` = lock on a new calendar day (default); `false` = idle timeout.
    lock_daily: AtomicBool,
    /// Local date the open vault was unlocked on.
    unlocked_on: StdMutex<Option<LocalDay>>,
    /// Master-password window for secrets, in minutes (from the UI state).
    secret_unlock_minutes: AtomicU32,
    secret_auth: StdMutex<SecretAuth>,
    clipboard_secret: StdMutex<Option<Zeroizing<String>>>,
    /// The live-sync (SSE) watcher for the open vault.
    live: live_sync::LiveSync,
    /// Periodic `GET /status` check-ins for the open vault (shared vaults).
    status: shared::StatusChecks,
    /// Set once in `setup`; lets `set_vault` (re)start the live-sync watcher.
    app: OnceLock<AppHandle>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            vault: Mutex::new(None),
            mounted_vaults: Mutex::new(HashMap::new()),
            directory: Mutex::new(directory::DirectoryCache::default()),
            sealed_keypair: StdMutex::new(None),
            last_activity: StdMutex::new(Instant::now()),
            auto_lock_minutes: AtomicU32::new(10),
            lock_daily: AtomicBool::new(true),
            unlocked_on: StdMutex::new(None),
            secret_unlock_minutes: AtomicU32::new(30),
            secret_auth: StdMutex::new(SecretAuth::default()),
            clipboard_secret: StdMutex::new(None),
            live: live_sync::LiveSync::default(),
            status: shared::StatusChecks::default(),
            app: OnceLock::new(),
        }
    }
}

impl AppState {
    async fn set_vault(&self, v: Vault) {
        let ui = v.ui_state().unwrap_or_default();
        let opened = (
            v.path().to_path_buf(),
            v.vault_id().to_string(),
            v.meta().vault_name.clone(),
        );
        self.apply_lock_settings(&ui);
        self.with_secret_auth(SecretAuth::clear);
        *self.vault.lock().await = Some(v);
        self.touch();
        if let Ok(mut d) = self.unlocked_on.lock() {
            *d = Some(today());
        }
        if let Some(app) = self.app.get() {
            // Remember it as the last opened vault (the app starts on it next time).
            remember_opened(app, &opened.0, &opened.1, &opened.2);
            // Start listening for live updates if this vault syncs.
            live_sync::restart(app).await;
            shared::restart_status_checks(app).await;
            // Automatically open any mounted shared vaults stored in this primary vault.
            mounts::open_all_mounts(app).await;
            // Flush pending directory updates and refresh available vaults from this primary vault.
            directory::on_vault_unlocked(app).await;
        }
    }

    /// Lock / replace the open vault. The live-sync watcher is stopped first so
    /// no background task outlives the vault it serves.
    async fn lock_all(&self) {
        self.live.stop();
        self.status.stop();
        mounts::stop_and_clear_all(self).await;
        if let Ok(mut kp) = self.sealed_keypair.lock() {
            *kp = None;
        }
        *self.vault.lock().await = None;
        self.with_secret_auth(SecretAuth::clear);
        if let Ok(mut d) = self.unlocked_on.lock() {
            *d = None;
        }
    }

    fn set_auto_lock_minutes(&self, m: u32) {
        self.auto_lock_minutes
            .store(autolock::clamp_minutes(m), Ordering::Relaxed);
    }

    /// Lock mode, idle minutes and the secret window from the vault's UI state.
    fn apply_lock_settings(&self, ui: &UiState) {
        self.set_auto_lock_minutes(ui.auto_lock_minutes);
        self.lock_daily
            .store(ui.lock_mode == LockMode::Daily, Ordering::Relaxed);
        self.secret_unlock_minutes.store(
            autolock::clamp_minutes(ui.secret_unlock_minutes),
            Ordering::Relaxed,
        );
    }

    fn with_secret_auth<T>(&self, f: impl FnOnce(&mut SecretAuth) -> T) -> T {
        match self.secret_auth.lock() {
            Ok(mut a) => f(&mut a),
            Err(poisoned) => f(&mut poisoned.into_inner()),
        }
    }

    /// Why the open vault should lock now, if it should. `day_ago_grace` is
    /// the local date [`BACKEND_GRACE`] ago, so the web view gets a minute to
    /// save and lock cleanly after midnight before the backend steps in.
    fn lock_due(&self, day_ago_grace: LocalDay) -> Option<&'static str> {
        if self.lock_daily.load(Ordering::Relaxed) {
            let unlocked_on = self.unlocked_on.lock().ok().and_then(|d| *d)?;
            autolock::is_new_day(unlocked_on, day_ago_grace).then_some("new-day")
        } else {
            idle_expired(self.idle_for(), self.backend_limit()).then_some("idle")
        }
    }

    fn backend_limit(&self) -> Duration {
        Duration::from_secs(u64::from(self.auto_lock_minutes.load(Ordering::Relaxed)) * 60)
            + BACKEND_GRACE
    }

    pub(crate) fn touch(&self) {
        if let Ok(mut t) = self.last_activity.lock() {
            *t = Instant::now();
        }
    }

    fn idle_for(&self) -> Duration {
        self.last_activity
            .lock()
            .map(|t| t.elapsed())
            .unwrap_or(Duration::MAX)
    }

    fn remember_clipboard_secret(&self, text: &str) {
        if let Ok(mut c) = self.clipboard_secret.lock() {
            *c = Some(Zeroizing::new(text.to_string()));
        }
    }

    fn take_clipboard_secret(&self) -> Option<Zeroizing<String>> {
        self.clipboard_secret.lock().ok().and_then(|mut c| c.take())
    }
}

fn idle_expired(idle: Duration, limit: Duration) -> bool {
    idle >= limit
}

fn clipboard_clear_secs(requested: Option<u64>) -> u64 {
    match requested {
        None | Some(0) => DEFAULT_CLIPBOARD_SECS,
        Some(s) => s.min(MAX_CLIPBOARD_SECS),
    }
}

fn clear_clipboard_if_unchanged(app: &AppHandle, secret: &str) {
    if let Ok(current) = app.clipboard().read_text() {
        let current = Zeroizing::new(current);
        if current.as_str() == secret {
            let _ = app.clipboard().write_text(String::new());
        }
    }
}

async fn lock_and_wipe(app: &AppHandle, state: &AppState) {
    state.lock_all().await;
    if let Some(secret) = state.take_clipboard_secret() {
        clear_clipboard_if_unchanged(app, &secret);
    }
}

fn spawn_auto_lock(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(AUTO_LOCK_TICK).await;
            let state = app.state::<AppState>();
            let grace = i64::try_from(BACKEND_GRACE.as_secs()).unwrap_or(0);
            let Some(reason) = state.lock_due(local_day_at(unix_now_secs() - grace)) else {
                continue;
            };
            let was_open = state.vault.lock().await.is_some();
            if was_open {
                lock_and_wipe(&app, &state).await;
                let _ = app.emit("vault-locked", reason);
            }
        }
    });
}

fn check_new_password(pw: &str) -> CmdResult<()> {
    if pw.chars().count() < MIN_NEW_PASSWORD_CHARS {
        return Err("Please use at least 8 characters.".into());
    }
    Ok(())
}

pub(crate) fn friendly(e: rvaultwiki_core::Error) -> String {
    match e {
        rvaultwiki_core::Error::WrongPassword => "Wrong password — please try again.".into(),
        rvaultwiki_core::Error::AlreadyExists(_) => {
            "A file with that name already exists — choose another name.".into()
        }
        other => other.to_string(),
    }
}

fn parse_id(id: &str) -> CmdResult<Uuid> {
    Uuid::parse_str(id.trim()).map_err(|_| "Invalid id".to_string())
}

// ------------------------------------------------------------------ views

#[derive(Serialize)]
struct VaultInfo {
    path: String,
    vault_id: String,
    name: String,
    default_page_id: Option<Uuid>,
    stats: VaultStats,
    has_sync: bool,
    /// Records skipped when the vault was loaded (damaged rows).
    unreadable_records: usize,
    /// Records of a type made by a newer app version (kept, not shown).
    newer_records: usize,
    /// This device's role on the sync server: `owner`, `member`, or `None`
    /// when unknown / not a shared vault.
    sync_role: Option<&'static str>,
}

/// A secret as listed in the drawer — never includes the value.
#[derive(Serialize)]
struct SecretView {
    id: Uuid,
    page_id: Uuid,
    label: String,
    kind: SecretKind,
    kind_label: &'static str,
    masked: String,
    notes: String,
    username: Option<String>,
    url: Option<String>,
    created_at: i64,
    modified_at: i64,
}

impl From<&PageSecret> for SecretView {
    fn from(s: &PageSecret) -> Self {
        Self {
            id: s.id,
            page_id: s.page_id,
            label: s.label.clone(),
            kind: s.kind,
            kind_label: s.kind.label(),
            masked: secrets::mask_value(&s.value, s.kind),
            notes: s.notes.clone(),
            username: s.username.clone(),
            url: s.url.clone(),
            created_at: s.created_at,
            modified_at: s.modified_at,
        }
    }
}

#[derive(Serialize)]
struct SyncConfigView {
    server_url: String,
    has_token: bool,
    vault_id: String,
}

#[derive(Serialize)]
struct PageBundle {
    page: Page,
    /// [`Page::content_rev`] of `page`: sent back as `expected_rev` on save.
    rev: String,
    /// Set when `save_page` found the page changed elsewhere (or deleted)
    /// since the draft was loaded: the draft was saved as this new page
    /// instead, and `page` is the stored page, unchanged (or this copy when
    /// the original is gone).
    #[serde(skip_serializing_if = "Option::is_none")]
    conflict_copy: Option<ConflictCopyView>,
    links: Vec<LinkSpan>,
    backlinks: Vec<PageRef>,
    secrets: Vec<SecretView>,
    candidates: Vec<SecretCandidate>,
    attachments: Vec<AttachmentInfo>,
}

#[derive(Serialize)]
struct ConflictCopyView {
    id: Uuid,
    display_name: String,
    rev: String,
}

#[derive(Deserialize)]
struct PageUpdate {
    id: Uuid,
    display_name: String,
    body_md: String,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    categories: Vec<String>,
    /// `rev` of the bundle the draft was loaded from / last saved as.
    #[serde(default)]
    expected_rev: Option<String>,
}

#[derive(Serialize)]
struct ImportOutcome {
    summary: rvaultwiki_import::ImportSummary,
    vault: VaultInfo,
}

pub(crate) fn info(v: &Vault) -> VaultInfo {
    let role = v.membership().ok().and_then(|m| m.role);
    VaultInfo {
        // Canonical, so it matches the vault list entries. (Used by the UI only
        // as an opaque key; for member vaults it is never displayed.)
        path: vaults::key(v.path()),
        vault_id: v.vault_id().to_string(),
        name: v.meta().vault_name.clone(),
        default_page_id: v.default_page_id(),
        stats: v.stats(),
        has_sync: v.sync_config().ok().flatten().is_some(),
        unreadable_records: v
            .unreadable_records()
            .iter()
            .filter(|u| !u.unknown_kind)
            .count(),
        newer_records: v
            .unreadable_records()
            .iter()
            .filter(|u| u.unknown_kind)
            .count(),
        sync_role: role.map(rvaultwiki_core::membership::SyncRole::as_str),
    }
}

fn bundle(v: &Vault, id: Uuid) -> CmdResult<PageBundle> {
    let page = v.page(id).cloned().ok_or("Page not found")?;
    Ok(PageBundle {
        rev: page.content_rev(),
        conflict_copy: None,
        links: v.find_links(&page.body_md, Some(id)),
        backlinks: v.backlinks_for(id),
        secrets: v
            .secrets_for(id)
            .into_iter()
            .map(SecretView::from)
            .collect(),
        candidates: v.detect_secrets(id).map_err(friendly)?,
        attachments: v.attachments_for(id),
        page,
    })
}

// ------------------------------------------------------------------ vault files

pub(crate) fn vault_dir(app: &AppHandle) -> CmdResult<PathBuf> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("vaults");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(dir)
}

pub(crate) fn app_data(app: &AppHandle) -> CmdResult<PathBuf> {
    Ok(vault_dir(app)?
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default())
}

/// File name for a new vault: safe characters only, never overwrites.
pub(crate) fn new_vault_path(dir: &Path, name: &str) -> PathBuf {
    let mut stem: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    stem = stem.trim_matches('_').to_string();
    if stem.is_empty() {
        stem = "vault".into();
    }
    let mut p = dir.join(format!("{stem}.vault"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{stem}-{n}.vault"));
        n += 1;
    }
    p
}

/// Only allow opening vault files that live in our vault directory, or that
/// the user added with "Open Existing Vault…" (desktop).
pub(crate) fn checked_vault_path(app: &AppHandle, path: &str) -> CmdResult<PathBuf> {
    let dir = vault_dir(app)?.canonicalize().map_err(|e| e.to_string())?;
    if let Ok(p) = check_in_dir(&dir, path) {
        return Ok(p);
    }
    let p = Path::new(path)
        .canonicalize()
        .map_err(|_| "Vault file not found".to_string())?;
    let reg = {
        let _g = REGISTRY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        vaults::load(&app_data(app)?)
    };
    if vaults::allowed(&reg, &dir, &p) {
        Ok(p)
    } else {
        Err("That file is not in the rVaultWiki vault list — add it with Open Existing Vault… first.".into())
    }
}

/// Serialises reads and writes of the vault registry (`vaults.json`).
static REGISTRY_LOCK: StdMutex<()> = StdMutex::new(());

/// Load the vault registry (migrating a single-vault install on first use),
/// run `f`, and save the registry if `f` (or the migration) changed it.
pub(crate) fn update_registry<T>(
    app: &AppHandle,
    f: impl FnOnce(&mut vaults::Registry, &Path) -> T,
) -> CmdResult<T> {
    let _g = REGISTRY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = vault_dir(app)?;
    let data = app_data(app)?;
    let mut reg = vaults::load(&data);
    let before = reg.clone();
    vaults::migrate(&mut reg, &dir);
    vaults::relocate_moved_container(&mut reg, &dir);
    let out = f(&mut reg, &dir);
    if reg != before {
        vaults::save(&data, &reg).map_err(|e| format!("Could not save the vault list: {e}"))?;
    }
    Ok(out)
}

/// A vault was unlocked: remember it as the last opened one. Never fails the unlock.
fn remember_opened(app: &AppHandle, path: &Path, vault_id: &str, name: &str) {
    let key = vaults::key(path);
    if let Err(e) = update_registry(app, |r, _| {
        vaults::record_opened(r, &key, vault_id, name, vaults::now_ms())
    }) {
        eprintln!("could not remember the last opened vault: {e}");
    }
}

fn check_in_dir(dir: &Path, path: &str) -> CmdResult<PathBuf> {
    let p = Path::new(path)
        .canonicalize()
        .map_err(|_| "Vault file not found".to_string())?;
    if p.parent() != Some(dir) || p.extension().and_then(|e| e.to_str()) != Some("vault") {
        return Err("That file is not in the rVaultWiki vault folder".into());
    }
    Ok(p)
}

pub(crate) fn local_vault_with_id(dir: &Path, vault_id: &str) -> Option<PathBuf> {
    let scan = |d: &Path| {
        std::fs::read_dir(d)
            .ok()
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("vault"))
            .find(|p| Vault::peek_vault_id(p).is_ok_and(|id| id == vault_id))
    };
    scan(dir).or_else(|| scan(&vaults::member_dir(dir)))
}

pub(crate) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> CmdResult<T> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())
}

macro_rules! with_vault {
    ($state:expr, $v:ident => $body:expr) => {{
        $state.touch();
        let mut guard = $state.vault.lock().await;
        let $v = guard
            .as_mut()
            .ok_or_else(|| "Vault is locked".to_string())?;
        $body
    }};
}

macro_rules! with_target_vault {
    ($state:expr, $vault_id:expr, $v:ident => $body:expr) => {{
        $state.touch();
        let vid_opt: Option<&str> = $vault_id.as_deref();
        let is_primary = match vid_opt {
            None => true,
            Some(vid) => {
                let guard = $state.vault.lock().await;
                let primary = guard
                    .as_ref()
                    .ok_or_else(|| "Vault is locked".to_string())?;
                primary.vault_id() == vid
            }
        };
        if is_primary {
            let mut guard = $state.vault.lock().await;
            let $v = guard
                .as_mut()
                .ok_or_else(|| "Vault is locked".to_string())?;
            $body
        } else {
            let vid = vid_opt.unwrap();
            let mut map = $state.mounted_vaults.lock().await;
            let st = map
                .get_mut(vid)
                .ok_or_else(|| "Mounted vault not found".to_string())?;
            let $v = st.vault.as_mut().ok_or_else(|| {
                st.error
                    .clone()
                    .unwrap_or_else(|| "Mounted vault is not open".to_string())
            })?;
            $body
        }
    }};
}

// ------------------------------------------------------------------ vault commands

#[tauri::command]
async fn list_vaults(app: AppHandle) -> CmdResult<Vec<vaults::KnownVault>> {
    update_registry(&app, |r, dir| vaults::list(r, dir, false))
}

/// The vault list for the switcher / Manage Vaults, including vaults removed
/// from the list, plus which one to offer first.
#[derive(Serialize)]
struct KnownVaults {
    vaults: Vec<vaults::KnownVault>,
    /// The vault to select first: the last opened one.
    last_path: Option<String>,
    /// The vault open right now, if any.
    open_path: Option<String>,
    /// Where new vaults are created.
    folder: String,
}

#[tauri::command]
async fn known_vaults(app: AppHandle, state: State<'_, AppState>) -> CmdResult<KnownVaults> {
    let open_path = state
        .vault
        .lock()
        .await
        .as_ref()
        .map(|v| vaults::key(v.path()));
    update_registry(&app, |r, dir| {
        let all = vaults::list(r, dir, true);
        KnownVaults {
            last_path: open_path.clone().or_else(|| vaults::preferred(r, &all)),
            open_path,
            folder: dir.display().to_string(),
            vaults: all,
        }
    })
}

/// Desktop: add a `.vault` file from anywhere on disk to the vault list.
#[tauri::command]
async fn add_existing_vault(app: AppHandle, path: String) -> CmdResult<vaults::KnownVault> {
    if cfg!(mobile) {
        return Err("Opening vault files from elsewhere is only available on a computer.".into());
    }
    let p = Path::new(&path)
        .canonicalize()
        .map_err(|_| "Vault file not found".to_string())?;
    if p.extension().and_then(|e| e.to_str()) != Some("vault") || !p.is_file() {
        return Err("Please choose an rVaultWiki .vault file.".into());
    }
    let pp = p.clone();
    let id = blocking(move || Vault::peek_vault_id(&pp))
        .await?
        .map_err(|_| "That file is not an rVaultWiki vault.".to_string())?;
    let key = p.display().to_string();
    update_registry(&app, |r, dir| {
        if let Some(dup) = vaults::list(r, dir, true)
            .into_iter()
            .find(|v| v.path != key && v.vault_id.as_deref() == Some(id.as_str()))
        {
            return Err(format!(
                "This is the same vault as \"{}\", which is already in the list ({}).",
                dup.label, dup.path
            ));
        }
        vaults::add_existing(r, dir, &p, &id);
        vaults::list(r, dir, true)
            .into_iter()
            .find(|v| v.path == key)
            .ok_or_else(|| "Could not add the vault.".to_string())
    })?
}

/// Rename a vault in the list. The open vault is renamed inside the vault
/// (and syncs); any other vault gets a display label on this device only.
/// Returns the open vault's new info when it was the one renamed.
#[tauri::command]
async fn rename_known_vault(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
    label: String,
) -> CmdResult<Option<VaultInfo>> {
    let label = label.trim().to_string();
    let renamed_open = {
        let mut g = state.vault.lock().await;
        match g.as_mut() {
            Some(v) if vaults::key(v.path()) == path => {
                if label.is_empty() {
                    return Err("Please give the vault a name.".into());
                }
                v.set_vault_name(&label).map_err(friendly)?;
                Some(info(v))
            }
            _ => None,
        }
    };
    let renamed_vid = update_registry(&app, |r, _| {
        if renamed_open.is_some() {
            vaults::set_name(r, &path, &label);
        } else {
            vaults::set_label(r, &path, &label);
        }
        r.entries.get(&path).and_then(|e| e.vault_id.clone())
    })?;
    if let Some(ref vid) = renamed_vid {
        directory::record_rename(&app, &state, vid, &label).await;
    }
    if renamed_open.is_some() {
        directory::record_current_vault(&app, &state).await;
    }
    Ok(renamed_open)
}

/// Remove a vault from the list. Never deletes the file: an external file is
/// forgotten, a vault-folder file is hidden and can be restored.
#[tauri::command]
async fn forget_vault(app: AppHandle, state: State<'_, AppState>, path: String) -> CmdResult<()> {
    let open = state
        .vault
        .lock()
        .await
        .as_ref()
        .map(|v| vaults::key(v.path()));
    if open.as_deref() == Some(path.as_str()) {
        return Err("That vault is open — switch to another vault (or lock) first.".into());
    }
    let removed_vid = update_registry(&app, |r, dir| {
        let vid = r.entries.get(&path).and_then(|e| e.vault_id.clone());
        vaults::remove(r, dir, &path);
        vid
    })?;
    if let Some(vid) = removed_vid {
        directory::record_removed(&app, &state, &vid).await;
    }
    Ok(())
}

/// Check that `path` is a `.vault` file directly inside the app's vault folder.
/// Both the folder and the file's parent are canonicalized, so `..` or symlinks
/// can't point a deletion at anything else.
fn vault_path_in_dir(dir: &Path, path: &Path) -> bool {
    if path.extension().and_then(|e| e.to_str()) != Some("vault") {
        return false;
    }
    let Some(parent) = path.parent() else {
        return false;
    };
    match (dir.canonicalize(), parent.canonicalize()) {
        (Ok(d), Ok(p)) => p == d,
        _ => false,
    }
}

const INCORRECT_MASTER_PASSWORD: &str = "Incorrect master password.";

/// Verify the open vault's master password (step 2 of "Delete Vault from This
/// Device"). Changes nothing; `delete_vault` verifies again on the final click.
#[tauri::command]
async fn verify_vault_password(state: State<'_, AppState>, password: String) -> CmdResult<()> {
    let password = Zeroizing::new(password);
    state.touch();
    let g = state.vault.lock().await;
    let v = g.as_ref().ok_or("Vault is locked")?;
    v.verify_password(&password)
        .map_err(|_| INCORRECT_MASTER_PASSWORD.to_string())
}

/// Permanently delete the open vault **from this device only** (the sync server
/// and other devices are not contacted), guarded by the master password.
///
/// Order: verify password → check the file is in the vault folder → stop live
/// sync → clear Touch ID / Face ID key and app PIN → close the vault → delete the
/// `.vault` file and its `-wal` / `-shm` / `-journal` files → drop it from `vaults.json`.
#[tauri::command]
async fn delete_vault(
    app: AppHandle,
    state: State<'_, AppState>,
    password: String,
) -> CmdResult<()> {
    let password = Zeroizing::new(password);
    let dir = vault_dir(&app)?;
    // Hold the vault lock for the whole operation so no sync or command can
    // touch the vault while it is being removed.
    let mut g = state.vault.lock().await;
    let v = g.as_ref().ok_or("Vault is locked")?;
    v.verify_password(&password)
        .map_err(|_| INCORRECT_MASTER_PASSWORD.to_string())?;
    let vault_path = v.path().to_path_buf();
    let vault_id = v.vault_id().to_string();
    if !vault_path_in_dir(&dir, &vault_path) && !vaults::in_member_folder(&dir, &vault_path) {
        return Err("This vault file is outside the rVaultWiki vault folder, so it was not deleted. Use Remove from list instead.".into());
    }
    // Nothing has changed up to here.
    state.live.stop();
    if let Err(e) = quick_unlock::clear_all(&app_data(&app)?, &vault_id) {
        // A missing keychain item already counts as success; anything else must
        // not stop the vault from being deleted.
        eprintln!("delete_vault: could not clear Quick Unlock data: {e}");
    }
    let key = vaults::key(&vault_path);
    // Drop the handle so SQLite closes the file before it is deleted.
    drop(g.take());
    state.with_secret_auth(SecretAuth::clear);
    if let Ok(mut d) = state.unlocked_on.lock() {
        *d = None;
    }
    blocking(move || Vault::delete_closed_vault_file(&vault_path))
        .await?
        .map_err(|e| format!("The vault was closed, but its file could not be deleted: {e}"))?;
    update_registry(&app, |r, _| vaults::forget_deleted(r, &key))?;
    Ok(())
}

/// Show a vault that was removed from the list again.
#[tauri::command]
async fn restore_vault(app: AppHandle, path: String) -> CmdResult<()> {
    update_registry(&app, |r, _| vaults::restore(r, &path))
}

#[tauri::command]
async fn create_vault(
    app: AppHandle,
    state: State<'_, AppState>,
    name: String,
    password: String,
) -> CmdResult<VaultInfo> {
    let password = Zeroizing::new(password);
    check_new_password(&password)?;
    if name.trim().is_empty() {
        return Err("Please give the vault a name.".into());
    }
    let path = new_vault_path(&vault_dir(&app)?, &name);
    state.lock_all().await;
    let v = blocking(move || -> rvaultwiki_core::Result<Vault> {
        let mut v = Vault::create(&path, &name, &password)?;
        v.ensure_default_page()?;
        Ok(v)
    })
    .await?
    .map_err(friendly)?;
    let i = info(&v);
    state.set_vault(v).await;
    directory::record_current_vault(&app, &state).await;
    after_password_unlock(&app, &state).await;
    Ok(i)
}

#[tauri::command]
async fn open_vault(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
    password: String,
) -> CmdResult<VaultInfo> {
    let password = Zeroizing::new(password);
    let p = checked_vault_path(&app, &path)?;
    state.lock_all().await;
    let v = blocking(move || -> rvaultwiki_core::Result<Vault> {
        let mut v = Vault::open(&p, &password)?;
        v.ensure_default_page()?;
        Ok(v)
    })
    .await?
    .map_err(friendly)?;
    let i = info(&v);
    state.set_vault(v).await;
    after_password_unlock(&app, &state).await;
    Ok(i)
}

#[tauri::command]
async fn lock_vault(app: AppHandle, state: State<'_, AppState>) -> CmdResult<()> {
    lock_and_wipe(&app, &state).await;
    Ok(())
}

#[tauri::command]
fn touch_activity(state: State<'_, AppState>) {
    state.touch();
}

#[tauri::command]
async fn vault_info(state: State<'_, AppState>) -> CmdResult<Option<VaultInfo>> {
    Ok(state.vault.lock().await.as_ref().map(info))
}

#[tauri::command]
async fn rename_vault(
    app: AppHandle,
    state: State<'_, AppState>,
    name: String,
) -> CmdResult<VaultInfo> {
    let i = with_vault!(state, v => {
        v.set_vault_name(&name).map_err(friendly)?;
        Ok::<_, String>(info(v))
    })?;
    let key = vaults::key(Path::new(&i.path));
    let _ = update_registry(&app, |r, _| vaults::set_name(r, &key, &i.name));
    Ok(i)
}

#[tauri::command]
async fn change_password(
    app: AppHandle,
    state: State<'_, AppState>,
    old_password: String,
    new_password: String,
) -> CmdResult<()> {
    let (old, new) = (Zeroizing::new(old_password), Zeroizing::new(new_password));
    check_new_password(&new)?;
    let dir = app_data(&app)?;
    with_vault!(state, v => {
        v.change_password(&old, &new).map_err(friendly)?;
        // A new master password turns off every shortcut that skipped the old
        // one on this device (Touch ID / Face ID key and app PIN).
        quick_unlock::clear_all(&dir, v.vault_id())
    })
}

#[tauri::command]
async fn export_vault_backup(state: State<'_, AppState>, dest_path: String) -> CmdResult<()> {
    let dest = PathBuf::from(dest_path.trim());
    if dest.as_os_str().is_empty() {
        return Err("Please choose where to save the backup.".into());
    }
    with_vault!(state, v => {
        shared::ensure_not_member(v)?;
        v.backup_to(&dest).map_err(friendly)
    })
}

// ------------------------------------------------------------------ pages

#[tauri::command]
async fn list_pages(
    state: State<'_, AppState>,
    vault_id: Option<String>,
) -> CmdResult<Vec<PageRef>> {
    with_target_vault!(state, vault_id, v => Ok(v.list_pages()))
}

#[tauri::command]
async fn recent_pages(
    state: State<'_, AppState>,
    limit: Option<usize>,
    vault_id: Option<String>,
) -> CmdResult<Vec<PageRef>> {
    with_target_vault!(state, vault_id, v => Ok(v.recent_pages(limit.unwrap_or(20).min(200))))
}

#[tauri::command]
async fn get_page(
    state: State<'_, AppState>,
    id: String,
    vault_id: Option<String>,
) -> CmdResult<PageBundle> {
    let id = parse_id(&id)?;
    with_target_vault!(state, vault_id, v => bundle(v, id))
}

/// Open a page by name or alias, creating it when `create` is set
/// (clicking a `[[New Page]]` link).
#[tauri::command]
async fn open_page_by_name(
    state: State<'_, AppState>,
    name: String,
    create: bool,
    vault_id: Option<String>,
) -> CmdResult<Option<Uuid>> {
    with_target_vault!(state, vault_id, v => {
        if let Some(p) = v.page_by_name(&name) {
            return Ok(Some(p.id));
        }
        if !create {
            return Ok(None);
        }
        let p = v.create_page(&name, "").map_err(friendly)?;
        Ok(Some(p.id))
    })
}

#[tauri::command]
async fn create_page(
    state: State<'_, AppState>,
    name: String,
    body_md: Option<String>,
    vault_id: Option<String>,
) -> CmdResult<Page> {
    with_target_vault!(state, vault_id, v => v.create_page(&name, body_md.as_deref().unwrap_or("")).map_err(friendly))
}

#[tauri::command]
async fn save_page(
    state: State<'_, AppState>,
    update: PageUpdate,
    vault_id: Option<String>,
) -> CmdResult<PageBundle> {
    with_target_vault!(state, vault_id, v => {
        let edit = PageEdit {
            id: update.id,
            display_name: update.display_name,
            body_md: update.body_md,
            aliases: update.aliases,
            categories: update.categories,
        };
        match v
            .save_page_edit(edit, update.expected_rev.as_deref())
            .map_err(friendly)?
        {
            PageSaveOutcome::Saved(saved) => bundle(v, saved.id),
            PageSaveOutcome::ConflictCopy { original, copy } => {
                let mut b = bundle(v, original.map_or(copy.id, |o| o.id))?;
                b.conflict_copy = Some(ConflictCopyView {
                    id: copy.id,
                    display_name: copy.display_name.clone(),
                    rev: copy.content_rev(),
                });
                Ok(b)
            }
        }
    })
}

fn delete_page_in(v: &mut Vault, id: Uuid) -> CmdResult<VaultInfo> {
    v.delete_page(id).map_err(friendly)?;
    v.ensure_default_page().map_err(friendly)?;
    Ok(info(v))
}

#[tauri::command]
async fn delete_page(
    state: State<'_, AppState>,
    id: String,
    vault_id: Option<String>,
) -> CmdResult<VaultInfo> {
    let id = parse_id(&id)?;
    with_target_vault!(state, vault_id, v => delete_page_in(v, id))
}

#[tauri::command]
async fn set_default_page(
    state: State<'_, AppState>,
    id: String,
    vault_id: Option<String>,
) -> CmdResult<VaultInfo> {
    let id = parse_id(&id)?;
    with_target_vault!(state, vault_id, v => {
        v.set_default_page(Some(id)).map_err(friendly)?;
        Ok(info(v))
    })
}

/// Links in unsaved editor text (for live highlighting).
#[tauri::command]
async fn find_links(
    state: State<'_, AppState>,
    text: String,
    page_id: Option<String>,
) -> CmdResult<Vec<LinkSpan>> {
    let exclude = page_id.as_deref().map(parse_id).transpose()?;
    with_vault!(state, v => Ok(v.find_links(&text, exclude)))
}

/// Secret candidates in unsaved editor text (detection banner). With a
/// `page_id`, values the user dismissed as "not a secret" on that page are left out.
#[tauri::command]
async fn detect_secrets_in_text(
    state: State<'_, AppState>,
    text: String,
    page_id: Option<String>,
) -> CmdResult<Vec<SecretCandidate>> {
    let text = Zeroizing::new(text);
    let id = page_id.as_deref().map(parse_id).transpose()?;
    with_vault!(state, v => {
        let page = id.and_then(|id| v.page(id));
        let dismissed: &[String] = page.map_or(&[], |p| p.dismissed_secrets.as_slice());
        Ok(match page {
            Some(p) => secrets::detect_secrets_titled(&text, dismissed, &p.display_name),
            None => secrets::detect_secrets_filtered(&text, dismissed),
        })
    })
}

/// Pre-fill for "Move Selection to Secret…": what part of the highlighted
/// text is the secret, plus the label / username / URL around it.
#[tauri::command]
fn suggest_secret_from_selection(text: String) -> secrets::SelectionSuggestion {
    let text = Zeroizing::new(text);
    secrets::suggest_from_selection(&text)
}

/// Opt a page's title/aliases out of (or back into) automatic linking.
#[tauri::command]
async fn set_page_no_autolink(
    state: State<'_, AppState>,
    id: String,
    no_autolink: bool,
) -> CmdResult<Page> {
    let id = parse_id(&id)?;
    with_vault!(state, v => v.set_page_no_autolink(id, no_autolink).map_err(friendly))
}

/// Stop `word` auto-linking on one page (the editor's unsaved text is untouched).
#[tauri::command]
async fn unlink_word_on_page(
    state: State<'_, AppState>,
    page_id: String,
    word: String,
) -> CmdResult<Page> {
    let id = parse_id(&page_id)?;
    with_vault!(state, v => v.unlink_word_on_page(id, &word).map_err(friendly))
}

#[tauri::command]
async fn relink_word_on_page(
    state: State<'_, AppState>,
    page_id: String,
    word: String,
) -> CmdResult<Page> {
    let id = parse_id(&page_id)?;
    with_vault!(state, v => v.relink_word_on_page(id, &word).map_err(friendly))
}

/// Vault-wide auto-link preferences.
#[derive(Serialize)]
struct LinkSettings {
    autolink_camelcase: bool,
    ignored_autolink_words: Vec<String>,
}

fn link_settings(v: &rvaultwiki_core::Vault) -> LinkSettings {
    LinkSettings {
        autolink_camelcase: v.meta().autolink_camelcase,
        ignored_autolink_words: v.meta().ignored_autolink_words.clone(),
    }
}

#[tauri::command]
async fn get_link_settings(state: State<'_, AppState>) -> CmdResult<LinkSettings> {
    with_vault!(state, v => Ok(link_settings(v)))
}

/// Turn CamelCase WikiWord auto-linking on or off for the whole vault.
#[tauri::command]
async fn set_autolink_camelcase(state: State<'_, AppState>, on: bool) -> CmdResult<LinkSettings> {
    with_vault!(state, v => {
        v.set_autolink_camelcase(on).map_err(friendly)?;
        Ok(link_settings(v))
    })
}

/// Never auto-link `word` anywhere in the vault (`ignore == false` undoes it).
#[tauri::command]
async fn set_autolink_word_ignored(
    state: State<'_, AppState>,
    word: String,
    ignore: bool,
) -> CmdResult<LinkSettings> {
    with_vault!(state, v => {
        if ignore {
            v.ignore_autolink_word(&word).map_err(friendly)?;
        } else {
            v.unignore_autolink_word(&word).map_err(friendly)?;
        }
        Ok(link_settings(v))
    })
}

/// "Not a secret": stop flagging this value (by SHA-256 fingerprint) on a page.
#[tauri::command]
async fn dismiss_secret(
    state: State<'_, AppState>,
    page_id: String,
    fingerprint: String,
) -> CmdResult<Page> {
    let id = parse_id(&page_id)?;
    with_vault!(state, v => v.dismiss_secret_on_page(id, &fingerprint).map_err(friendly))
}

/// Undo "Not a secret" for one value on a page (toast Undo).
#[tauri::command]
async fn undismiss_secret(
    state: State<'_, AppState>,
    page_id: String,
    fingerprint: String,
) -> CmdResult<Page> {
    let id = parse_id(&page_id)?;
    with_vault!(state, v => v.undismiss_secret_on_page(id, &fingerprint).map_err(friendly))
}

#[tauri::command]
async fn clear_dismissed_secrets(state: State<'_, AppState>, page_id: String) -> CmdResult<Page> {
    let id = parse_id(&page_id)?;
    with_vault!(state, v => v.clear_dismissed_secrets(id).map_err(friendly))
}

#[tauri::command]
async fn search(
    state: State<'_, AppState>,
    query: String,
    limit: Option<usize>,
    vault_id: Option<String>,
) -> CmdResult<Vec<SearchHit>> {
    with_target_vault!(state, vault_id, v => Ok(v.search(&query, limit.unwrap_or(50).min(500))))
}

// ------------------------------------------------------------------ secrets

#[tauri::command]
async fn list_secrets(
    state: State<'_, AppState>,
    page_id: String,
    vault_id: Option<String>,
) -> CmdResult<Vec<SecretView>> {
    let id = parse_id(&page_id)?;
    with_target_vault!(state, vault_id, v => Ok(v.secrets_for(id).into_iter().map(SecretView::from).collect()))
}

/// Explicit **Show**: the only path that sends a secret value to the UI.
#[tauri::command]
async fn reveal_secret(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    vault_id: Option<String>,
) -> CmdResult<String> {
    let id = parse_id(&id)?;
    require_secret_access(&app, &state, id).await?;
    with_target_vault!(state, vault_id, v => v.secret(id).map(|s| s.value.to_string()).ok_or_else(|| "Secret not found".to_string()))
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
async fn add_secret(
    state: State<'_, AppState>,
    page_id: String,
    label: String,
    kind: SecretKind,
    value: String,
    notes: Option<String>,
    username: Option<String>,
    url: Option<String>,
    vault_id: Option<String>,
) -> CmdResult<SecretView> {
    let id = parse_id(&page_id)?;
    let value = Zeroizing::new(value);
    with_target_vault!(state, vault_id, v => v
        .add_secret_full(
            id,
            &label,
            kind,
            &value,
            notes.as_deref().unwrap_or(""),
            username.as_deref(),
            url.as_deref(),
        )
        .map(|s| SecretView::from(&s))
        .map_err(friendly))
}

/// Edit a secret; `value: None` keeps the current value.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
async fn update_secret(
    state: State<'_, AppState>,
    id: String,
    label: String,
    kind: SecretKind,
    value: Option<String>,
    notes: Option<String>,
    username: Option<String>,
    url: Option<String>,
    vault_id: Option<String>,
) -> CmdResult<SecretView> {
    let id = parse_id(&id)?;
    let value = value.map(Zeroizing::new);
    with_target_vault!(state, vault_id, v => {
        let mut s = v.secret(id).cloned().ok_or("Secret not found")?;
        s.label = label;
        s.kind = kind;
        if let Some(val) = value {
            s.value = val;
        }
        if let Some(n) = notes {
            s.notes = n;
        }
        // The edit form always sends both; blank clears them.
        s.username = username;
        s.url = url;
        v.update_secret(s).map(|s| SecretView::from(&s)).map_err(friendly)
    })
}

/// Secrets that no page links to (no `[[secret:…]]` in the page, or the page is gone).
#[tauri::command]
async fn list_unlinked_secrets(
    state: State<'_, AppState>,
) -> CmdResult<Vec<rvaultwiki_core::UnlinkedSecret>> {
    with_vault!(state, v => Ok(v.unlinked_secrets()))
}

#[tauri::command]
async fn delete_secret(
    state: State<'_, AppState>,
    id: String,
    vault_id: Option<String>,
) -> CmdResult<()> {
    let id = parse_id(&id)?;
    with_target_vault!(state, vault_id, v => v.delete_secret(id).map_err(friendly))
}

/// One-click "Move to Secrets" for one detected candidate.
#[tauri::command]
async fn extract_secret(
    state: State<'_, AppState>,
    page_id: String,
    candidate: SecretCandidate,
    label: Option<String>,
    meta: Option<secrets::SecretMeta>,
    vault_id: Option<String>,
) -> CmdResult<PageBundle> {
    let id = parse_id(&page_id)?;
    with_target_vault!(state, vault_id, v => {
        let label = label.unwrap_or_else(|| candidate.suggested_label.clone());
        let meta = meta.unwrap_or_default();
        v.extract_secret_with(id, &candidate, &meta, &label).map_err(friendly)?;
        bundle(v, id)
    })
}

/// "Move all to Secrets".
#[tauri::command]
async fn extract_all_secrets(
    state: State<'_, AppState>,
    page_id: String,
    vault_id: Option<String>,
) -> CmdResult<PageBundle> {
    let id = parse_id(&page_id)?;
    with_target_vault!(state, vault_id, v => {
        v.extract_all_secrets(id).map_err(friendly)?;
        bundle(v, id)
    })
}

/// Copy a secret value without it ever reaching the web view; cleared after
/// `clear_after_secs` (default 30 s) if the clipboard still holds it, and on lock.
#[tauri::command]
async fn copy_secret(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    clear_after_secs: Option<u64>,
    vault_id: Option<String>,
) -> CmdResult<()> {
    let id = parse_id(&id)?;
    require_secret_access(&app, &state, id).await?;
    let value = with_target_vault!(state, vault_id, v => v.secret(id).map(|s| s.value.clone()).ok_or_else(|| "Secret not found".to_string()))?;
    put_secret_on_clipboard(&app, &state, value, clear_after_secs)
}

/// Plain text on the system clipboard, for "Paste as Secret" when the web
/// view may not read the clipboard itself. The value is never logged.
#[tauri::command]
async fn read_clipboard_text(app: AppHandle, state: State<'_, AppState>) -> CmdResult<String> {
    state.touch();
    app.clipboard().read_text().map_err(|e| e.to_string())
}

pub(crate) fn put_secret_on_clipboard(
    app: &AppHandle,
    state: &AppState,
    text: Zeroizing<String>,
    clear_after_secs: Option<u64>,
) -> CmdResult<()> {
    app.clipboard()
        .write_text(text.to_string())
        .map_err(|e| e.to_string())?;
    state.touch();
    state.remember_clipboard_secret(&text);
    let secs = clipboard_clear_secs(clear_after_secs);
    let app2 = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(secs)).await;
        clear_clipboard_if_unchanged(&app2, &text);
    });
    Ok(())
}

// ------------------------------------------------------------------ attachments

fn mime_for(name: &str) -> &'static str {
    rvaultwiki_import::mime_for_name(name)
}

/// Finds an attachment in the primary vault or, failing that, in any open
/// mounted shared vault. Pages of mounted vaults are shown inside the primary
/// vault, so their attachments must be read from the vault that holds them.
fn find_attachment<'a>(
    primary: &'a Vault,
    mounted: impl IntoIterator<Item = &'a Vault>,
    id: Uuid,
) -> Option<&'a rvaultwiki_core::Attachment> {
    if let Some(a) = primary.attachment(id) {
        return Some(a);
    }
    mounted.into_iter().find_map(|v| v.attachment(id))
}

/// Copies an attachment out of the primary vault or an open mounted vault,
/// with whether the vault that holds it is a member copy.
async fn attachment_anywhere(
    state: &AppState,
    id: Uuid,
) -> CmdResult<(rvaultwiki_core::Attachment, bool)> {
    state.touch();
    // Look in the primary vault first, then in each open mounted vault. The
    // primary lock is released before the mounted vaults are locked.
    {
        let guard = state.vault.lock().await;
        let primary = guard
            .as_ref()
            .ok_or_else(|| "Vault is locked".to_string())?;
        if let Some(a) = find_attachment(primary, std::iter::empty(), id) {
            return Ok((a.clone(), primary.is_member_vault()));
        }
    }
    let map = state.mounted_vaults.lock().await;
    let mounted = map.values().filter_map(|st| st.vault.as_ref());
    for v in mounted {
        if let Some(a) = v.attachment(id) {
            return Ok((a.clone(), v.is_member_vault()));
        }
    }
    Err("Attachment not found".to_string())
}

#[tauri::command]
async fn attachment_data_url(state: State<'_, AppState>, id: String) -> CmdResult<String> {
    let id = parse_id(&id)?;
    let (a, _) = attachment_anywhere(&state, id).await?;
    Ok(format!(
        "data:{};base64,{}",
        a.mime_type,
        base64::engine::general_purpose::STANDARD.encode(&a.data)
    ))
}

#[tauri::command]
async fn add_attachment_file(
    state: State<'_, AppState>,
    page_id: String,
    source_path: String,
    vault_id: Option<String>,
) -> CmdResult<AttachmentInfo> {
    let id = parse_id(&page_id)?;
    let src = PathBuf::from(source_path);
    let name = src
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("attachment")
        .to_string();
    let meta = std::fs::metadata(&src).map_err(|e| e.to_string())?;
    if meta.len() as usize > rvaultwiki_core::model::MAX_ATTACHMENT_BYTES {
        return Err("That file is larger than 20 MB.".into());
    }
    let data = std::fs::read(&src).map_err(|e| e.to_string())?;
    with_target_vault!(state, vault_id, v => v.add_attachment(id, &name, mime_for(&name), data).map_err(friendly))
}

/// Largest picture read in to be shrunk before it is stored (bytes).
const MAX_IMAGE_SOURCE_BYTES: u64 = 200 * 1024 * 1024;

/// A file picked with "Attach File…" or dropped onto the window, read so the
/// web view can shrink pictures before storing them. Videos over the vault's
/// 20 MB limit are reported by size only (no data), so they can be linked instead.
#[derive(Serialize)]
struct AttachmentSource {
    filename: String,
    mime_type: String,
    size: u64,
    /// Base64 contents; `None` when the file is too big to be stored as it is
    /// and isn't a picture that could be shrunk.
    data_b64: Option<String>,
}

fn is_shrinkable_image(mime: &str) -> bool {
    mime.starts_with("image/") && mime != "image/gif" && mime != "image/svg+xml"
}

/// Reads a user-chosen file for attaching. `max_bytes` lets the caller allow a
/// larger picture (which it will shrink); anything else stays capped at 20 MB.
#[tauri::command]
async fn read_attachment_source(source_path: String) -> CmdResult<AttachmentSource> {
    let src = PathBuf::from(source_path);
    let name = src
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("attachment")
        .to_string();
    let meta = std::fs::metadata(&src).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("That isn't a file.".into());
    }
    let mime = mime_for(&name);
    let size = meta.len();
    let limit = if is_shrinkable_image(mime) {
        MAX_IMAGE_SOURCE_BYTES
    } else {
        rvaultwiki_core::model::MAX_ATTACHMENT_BYTES as u64
    };
    if size > limit {
        if mime.starts_with("video/") {
            return Ok(AttachmentSource {
                filename: name,
                mime_type: mime.into(),
                size,
                data_b64: None,
            });
        }
        return Err(if is_shrinkable_image(mime) {
            "That picture is larger than 200 MB.".into()
        } else {
            "That file is larger than 20 MB.".into()
        });
    }
    let data = std::fs::read(&src).map_err(|e| e.to_string())?;
    Ok(AttachmentSource {
        filename: name,
        mime_type: mime.into(),
        size,
        data_b64: Some(base64::engine::general_purpose::STANDARD.encode(&data)),
    })
}

/// Attachments pasted / dropped into the editor (base64 from the web view).
#[tauri::command]
async fn add_attachment_bytes(
    state: State<'_, AppState>,
    page_id: String,
    filename: String,
    data_b64: String,
    vault_id: Option<String>,
) -> CmdResult<AttachmentInfo> {
    let id = parse_id(&page_id)?;
    let data = base64::engine::general_purpose::STANDARD
        .decode(data_b64.trim())
        .map_err(|_| "Invalid attachment data".to_string())?;
    with_target_vault!(state, vault_id, v => v.add_attachment(id, &filename, mime_for(&filename), data).map_err(friendly))
}

/// "Save As…" an attachment (the user picks the destination; refuses overwrite).
#[tauri::command]
async fn export_attachment(
    state: State<'_, AppState>,
    id: String,
    dest_path: String,
) -> CmdResult<()> {
    let id = parse_id(&id)?;
    let dest = PathBuf::from(dest_path);
    let (found, member_copy) = attachment_anywhere(&state, id).await?;
    if member_copy {
        return Err(shared::MEMBER_EXPORT_BLOCKED.into());
    }
    let data = found.data;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&dest)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => {
                "A file with that name already exists — choose another name.".to_string()
            }
            _ => e.to_string(),
        })?;
    std::io::Write::write_all(&mut f, &data).map_err(|e| e.to_string())
}

#[tauri::command]
async fn delete_attachment(
    state: State<'_, AppState>,
    id: String,
    vault_id: Option<String>,
) -> CmdResult<()> {
    let id = parse_id(&id)?;
    with_target_vault!(state, vault_id, v => v.delete_attachment(id).map_err(friendly))
}

// ------------------------------------------------------------------ UI state

#[tauri::command]
async fn get_ui_state(state: State<'_, AppState>) -> CmdResult<UiState> {
    with_vault!(state, v => v.ui_state().map_err(friendly))
}

#[tauri::command]
async fn set_ui_state(state: State<'_, AppState>, ui: UiState) -> CmdResult<()> {
    state.apply_lock_settings(&ui);
    with_vault!(state, v => v.set_ui_state(&ui).map_err(friendly))
}

// ------------------------------------------------------------------ quick unlock

#[derive(Serialize)]
struct QuickUnlockStatus {
    /// This build/platform can use Quick Unlock.
    supported: bool,
    /// Device unlock (keychain / Touch ID / Face ID) turned on for this vault.
    enabled: bool,
    /// An app PIN is set for this vault on this device.
    pin_enabled: bool,
    /// What the device prompt is called on this device ("Face ID", "Touch ID",
    /// "Apple Watch", "Passcode", "Mac Password"), or None when no prompt is shown.
    biometric: Option<String>,
}

/// Name of the system prompt that guards the stored key on this device.
#[cfg(mobile)]
fn device_auth_label(app: &AppHandle) -> Option<String> {
    use tauri_plugin_biometric::{BiometricExt, BiometryType};
    match app.biometric().status() {
        Ok(s) if s.is_available => Some(
            match s.biometry_type {
                BiometryType::FaceID => "Face ID",
                BiometryType::TouchID => "Touch ID",
                BiometryType::None => "Passcode",
            }
            .to_string(),
        ),
        // No biometry enrolled: the device passcode still works.
        _ => Some("Passcode".to_string()),
    }
}

/// macOS: `Touch ID`, `Apple Watch` or `Mac Password`.
#[cfg(target_os = "macos")]
fn device_auth_label(_app: &AppHandle) -> Option<String> {
    quick_unlock::macos_biometric_label().map(str::to_string)
}

#[cfg(not(any(mobile, target_os = "macos")))]
fn device_auth_label(_app: &AppHandle) -> Option<String> {
    None
}

/// iPhone: show the Face ID prompt (falling back to the device passcode)
/// before the stored key is read. Enforced here in Rust, so the web view can't
/// skip it.
#[cfg(mobile)]
async fn device_auth(app: &AppHandle, reason: &str) -> CmdResult<()> {
    use tauri_plugin_biometric::{AuthOptions, BiometricExt};
    let app = app.clone();
    let reason = reason.to_string();
    blocking(move || {
        app.biometric()
            .authenticate(
                reason,
                AuthOptions {
                    allow_device_credential: true,
                    cancel_title: Some("Cancel".into()),
                    ..Default::default()
                },
            )
            .map_err(|e| format!("Face ID / passcode check didn't complete ({e})."))
    })
    .await?
}

/// macOS: Touch ID or a nearby Apple Watch (with "Use Password…" fallback to
/// the Mac login password), run on a worker thread so the main thread keeps
/// pumping the sheet's events.
#[cfg(target_os = "macos")]
async fn device_auth(_app: &AppHandle, reason: &str) -> CmdResult<()> {
    let reason = reason.to_string();
    blocking(move || quick_unlock::macos_authenticate(&reason)).await?
}

/// Windows / Linux: no prompt (the OS credential store is the gate).
#[cfg(not(any(mobile, target_os = "macos")))]
async fn device_auth(_app: &AppHandle, _reason: &str) -> CmdResult<()> {
    Ok(())
}

/// Quick Unlock status for a vault file (lock screen) or the open vault (path = None).
#[tauri::command]
async fn quick_unlock_status(
    app: AppHandle,
    state: State<'_, AppState>,
    path: Option<String>,
) -> CmdResult<QuickUnlockStatus> {
    let id = match path {
        Some(p) => Vault::peek_vault_id(checked_vault_path(&app, &p)?).map_err(friendly)?,
        None => state
            .vault
            .lock()
            .await
            .as_ref()
            .map(|v| v.vault_id().to_string())
            .ok_or("Vault is locked")?,
    };
    let dir = app_data(&app)?;
    let supported = quick_unlock::supported();
    let biometric = if supported {
        let a = app.clone();
        blocking(move || device_auth_label(&a)).await?
    } else {
        None
    };
    Ok(QuickUnlockStatus {
        supported,
        enabled: quick_unlock::enabled_ids(&dir).contains(&id),
        pin_enabled: quick_unlock::pin_enabled(&dir, &id),
        biometric,
    })
}

/// Turn Quick Unlock on (requires the master password, and a successful
/// Touch ID / Face ID / passcode check on macOS and iPhone) or off (deletes
/// the stored key immediately).
#[tauri::command]
async fn set_quick_unlock(
    app: AppHandle,
    state: State<'_, AppState>,
    enabled: bool,
    password: Option<String>,
) -> CmdResult<()> {
    let password = Zeroizing::new(password.unwrap_or_default());
    let dir = app_data(&app)?;
    if !enabled {
        let id = with_vault!(state, v => Ok::<_, String>(v.vault_id().to_string()))?;
        quick_unlock::set_marker(&dir, &id, false)?;
        return quick_unlock::delete(&id);
    }
    // Re-check the master password before storing anything.
    let (id, key) = with_vault!(state, v => {
        v.key_bundle().unlock(&password).map_err(friendly)?;
        Ok::<_, String>((v.vault_id().to_string(), v.export_data_key()))
    })?;
    device_auth(&app, "Turn on quick unlock for rVaultWiki").await?;
    quick_unlock::store(&id, &key)?;
    quick_unlock::set_marker(&dir, &id, true)
}

/// Unlock a vault with the key from the OS credential store (after Touch ID /
/// Apple Watch on macOS, Face ID / passcode on iPhone).
#[tauri::command]
async fn quick_unlock_vault(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
) -> CmdResult<VaultInfo> {
    let p = checked_vault_path(&app, &path)?;
    let id = Vault::peek_vault_id(&p).map_err(friendly)?;
    if !quick_unlock::enabled_ids(&app_data(&app)?).contains(&id) {
        return Err("Quick Unlock is not turned on for this vault.".into());
    }
    device_auth(&app, "Unlock your rVaultWiki vault").await?;
    state.lock_all().await;
    let v = blocking(move || -> CmdResult<Vault> {
        let key = quick_unlock::load(&id)?;
        open_with_stored_key(&p, &key)
    })
    .await??;
    let i = info(&v);
    state.set_vault(v).await;
    Ok(i)
}

fn open_with_stored_key(p: &Path, key: &[u8]) -> CmdResult<Vault> {
    let mut v = Vault::open_with_key(p, key).map_err(|e| match e {
        rvaultwiki_core::Error::WrongPassword => {
            "The saved Quick Unlock key no longer matches — please use your master password."
                .to_string()
        }
        other => friendly(other),
    })?;
    v.ensure_default_page().map_err(friendly)?;
    Ok(v)
}

/// Set (pin = Some, requires the master password) or remove (pin = None) the
/// app PIN for the open vault on this device.
#[tauri::command]
async fn set_unlock_pin(
    app: AppHandle,
    state: State<'_, AppState>,
    password: Option<String>,
    pin: Option<String>,
) -> CmdResult<()> {
    let password = Zeroizing::new(password.unwrap_or_default());
    let dir = app_data(&app)?;
    let Some(pin) = pin.map(Zeroizing::new) else {
        let id = with_vault!(state, v => Ok::<_, String>(v.vault_id().to_string()))?;
        quick_unlock::set_pin_marker(&dir, &id, false)?;
        return quick_unlock::delete_pin(&id);
    };
    quick_unlock::check_pin(&pin)?;
    let (id, key) = with_vault!(state, v => {
        v.key_bundle().unlock(&password).map_err(friendly)?;
        Ok::<_, String>((v.vault_id().to_string(), v.export_data_key()))
    })?;
    let id2 = id.clone();
    blocking(move || quick_unlock::store_pin(&id2, &pin, &key)).await??;
    quick_unlock::set_pin_marker(&dir, &id, true)
}

/// Unlock a vault with its app PIN. Too many wrong PINs delete the PIN.
#[tauri::command]
async fn pin_unlock_vault(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
    pin: String,
) -> CmdResult<VaultInfo> {
    let pin = Zeroizing::new(pin);
    let p = checked_vault_path(&app, &path)?;
    let id = Vault::peek_vault_id(&p).map_err(friendly)?;
    let dir = app_data(&app)?;
    if !quick_unlock::pin_enabled(&dir, &id) {
        return Err("PIN unlock is not turned on for this vault.".into());
    }
    let key = check_app_pin(&dir, &id, pin).await?;
    state.lock_all().await;
    let v = blocking(move || open_with_stored_key(&p, &key)).await??;
    let i = info(&v);
    state.set_vault(v).await;
    Ok(i)
}

/// Unwrap the stored PIN bundle with `pin`. Wrong PINs are counted; too many
/// delete the PIN (the master password is needed again).
async fn check_app_pin(
    dir: &Path,
    vault_id: &str,
    pin: Zeroizing<String>,
) -> CmdResult<Zeroizing<Vec<u8>>> {
    let id2 = vault_id.to_string();
    let key = blocking(move || -> CmdResult<_> {
        let bundle = quick_unlock::load_pin_bundle(&id2)?;
        quick_unlock::unwrap_with_pin(&id2, &pin, &bundle)
    })
    .await??;
    let Some(key) = key else {
        let used = quick_unlock::record_pin_failure(dir, vault_id)?;
        if used >= quick_unlock::PIN_MAX_ATTEMPTS {
            quick_unlock::set_pin_marker(dir, vault_id, false)?;
            quick_unlock::delete_pin(vault_id)?;
            return Err(
                "Too many wrong PINs — PIN unlock was turned off. Please use your master password."
                    .into(),
            );
        }
        let left = quick_unlock::PIN_MAX_ATTEMPTS - used;
        return Err(format!(
            "Wrong PIN — {left} attempt{} left before the PIN is turned off.",
            if left == 1 { "" } else { "s" }
        ));
    };
    quick_unlock::reset_pin_failures(dir, vault_id)?;
    Ok(key)
}

// ------------------------------------------------------------------ secret access

/// The Touch ID / Face ID label when this device can show an interactive
/// biometric / device-owner prompt for secrets. A Mac that can only ask for
/// its login password doesn't count, and Windows / Linux Quick Unlock never
/// prompts, so those fall back to the app PIN or the master password.
#[cfg(mobile)]
fn interactive_biometric_label(app: &AppHandle) -> Option<String> {
    device_auth_label(app)
}

#[cfg(target_os = "macos")]
fn interactive_biometric_label(app: &AppHandle) -> Option<String> {
    device_auth_label(app).filter(|l| l == "Touch ID" || l == "Apple Watch")
}

#[cfg(not(any(mobile, target_os = "macos")))]
fn interactive_biometric_label(_app: &AppHandle) -> Option<String> {
    None
}

/// How secret access is confirmed for the open vault on this device, the
/// prompt's name (biometric mode) and the vault id.
async fn secret_auth_mode(
    app: &AppHandle,
    state: &AppState,
) -> CmdResult<(SecretAuthMode, Option<String>, String)> {
    let id = state
        .vault
        .lock()
        .await
        .as_ref()
        .map(|v| v.vault_id().to_string())
        .ok_or("Vault is locked")?;
    let a = app.clone();
    if let Some(label) = blocking(move || interactive_biometric_label(&a)).await? {
        return Ok((SecretAuthMode::Biometric, Some(label), id));
    }
    let mode = if quick_unlock::pin_enabled(&app_data(app)?, &id) {
        SecretAuthMode::Pin
    } else {
        SecretAuthMode::Password
    };
    Ok((mode, None, id))
}

/// The master password was just typed to open the vault: on devices without
/// fast unlock, secrets stay available for the configured window.
pub(crate) async fn after_password_unlock(app: &AppHandle, state: &AppState) {
    if let Ok((SecretAuthMode::Password, _, _)) = secret_auth_mode(app, state).await {
        let minutes = state.secret_unlock_minutes.load(Ordering::Relaxed);
        state.with_secret_auth(|a| a.grant_window(Instant::now(), minutes));
    }
}

/// Gate for `reveal_secret` / `copy_secret`.
pub(crate) async fn require_secret_access(
    app: &AppHandle,
    state: &AppState,
    id: Uuid,
) -> CmdResult<()> {
    let (mode, _, _) = secret_auth_mode(app, state).await?;
    if state.with_secret_auth(|a| a.allow(id, mode.fast(), Instant::now())) {
        Ok(())
    } else {
        Err(SECRET_AUTH_REQUIRED.into())
    }
}

#[derive(Serialize)]
struct SecretAuthStatus {
    mode: SecretAuthMode,
    fast_unlock_available: bool,
    /// Seconds left in the master-password window (password mode only).
    unlocked_remaining_secs: Option<u64>,
    secret_unlock_minutes: u32,
    /// "Face ID", "Touch ID", "Apple Watch" or "Passcode" in biometric mode.
    label: Option<String>,
}

async fn secret_auth_status_inner(
    app: &AppHandle,
    state: &AppState,
) -> CmdResult<SecretAuthStatus> {
    let (mode, label, _) = secret_auth_mode(app, state).await?;
    let remaining = if mode.fast() {
        None
    } else {
        state
            .with_secret_auth(|a| a.remaining(Instant::now()))
            .map(|d| d.as_secs().max(1))
    };
    Ok(SecretAuthStatus {
        mode,
        fast_unlock_available: mode.fast(),
        unlocked_remaining_secs: remaining,
        secret_unlock_minutes: state.secret_unlock_minutes.load(Ordering::Relaxed),
        label,
    })
}

#[tauri::command]
async fn get_secret_auth_status(
    app: AppHandle,
    state: State<'_, AppState>,
) -> CmdResult<SecretAuthStatus> {
    secret_auth_status_inner(&app, &state).await
}

/// Confirm secret access before Show / Copy / Edit of secret `id`.
///
/// * Biometric mode, no password: shows the Touch ID / Face ID prompt.
/// * PIN mode: checks `pin` (wrong PINs count towards turning the PIN off).
/// * Any mode with `password`: checks the master password. In password mode
///   this opens the `secret_unlock_minutes` window; otherwise it allows this
///   one access (a fallback when the prompt or PIN can't be used).
///
/// Fast modes grant a one-shot permit for `id`, valid for 15 s.
#[tauri::command]
async fn authorize_secret_access(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    action: Option<String>,
    password: Option<String>,
    pin: Option<String>,
) -> CmdResult<SecretAuthStatus> {
    let secret_id = parse_id(&id)?;
    let (mode, _, vault_id) = secret_auth_mode(&app, &state).await?;
    if let Some(password) = password.filter(|p| !p.is_empty()).map(Zeroizing::new) {
        with_vault!(state, v => v.key_bundle().unlock(&password).map(|_| ()).map_err(friendly))?;
        let minutes = state.secret_unlock_minutes.load(Ordering::Relaxed);
        state.with_secret_auth(|a| {
            if mode.fast() {
                a.grant_permit(secret_id, Instant::now());
            } else {
                a.grant_window(Instant::now(), minutes);
            }
        });
    } else {
        match mode {
            SecretAuthMode::Biometric => {
                let reason = match action.as_deref() {
                    Some("copy") => "Copy a secret from rVaultWiki",
                    Some("edit") => "Edit a secret in rVaultWiki",
                    _ => "Show a secret in rVaultWiki",
                };
                device_auth(&app, reason).await?;
            }
            SecretAuthMode::Pin => {
                let pin = Zeroizing::new(pin.unwrap_or_default());
                if pin.is_empty() {
                    return Err("Please enter your PIN.".into());
                }
                check_app_pin(&app_data(&app)?, &vault_id, pin).await?;
            }
            SecretAuthMode::Password => {
                return Err("Please enter your master password.".into());
            }
        }
        state.with_secret_auth(|a| a.grant_permit(secret_id, Instant::now()));
    }
    state.touch();
    secret_auth_status_inner(&app, &state).await
}

// ------------------------------------------------------------------ import

/// Counts-only preview of a `.vpdoc` package (nothing is written).
#[tauri::command]
async fn inspect_vpdoc(source_path: String) -> CmdResult<rvaultwiki_import::InspectReport> {
    blocking(move || rvaultwiki_import::inspect(Path::new(&source_path)).map_err(|e| e.to_string()))
        .await?
}

/// Import a `.vpdoc` into a brand-new vault and unlock it.
#[tauri::command]
async fn import_vpdoc(
    app: AppHandle,
    state: State<'_, AppState>,
    source_path: String,
    name: String,
    password: String,
) -> CmdResult<ImportOutcome> {
    let password = Zeroizing::new(password);
    check_new_password(&password)?;
    let dir = vault_dir(&app)?;
    state.lock_all().await;
    let (v, summary) = blocking(
        move || -> CmdResult<(Vault, rvaultwiki_import::ImportSummary)> {
            let src = PathBuf::from(&source_path);
            if !rvaultwiki_import::vpdoc::looks_like_vpdoc(&src) {
                return Err(rvaultwiki_import::ImportError::NotVpdoc.to_string());
            }
            let name = if name.trim().is_empty() {
                src.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("VoodooPad")
                    .to_string()
            } else {
                name
            };
            let path = new_vault_path(&dir, &name);
            let mut v = Vault::create(&path, &name, &password).map_err(friendly)?;
            match rvaultwiki_import::import_into_vault(&mut v, &src) {
                Ok(s) => Ok((v, s)),
                Err(e) => {
                    drop(v);
                    let _ = std::fs::remove_file(&path);
                    Err(e.to_string())
                }
            }
        },
    )
    .await??;
    let vault = info(&v);
    state.set_vault(v).await;
    after_password_unlock(&app, &state).await;
    Ok(ImportOutcome { summary, vault })
}

/// Import a `.vpdoc` into the vault that is open now (clashing names get " (2)").
#[tauri::command]
async fn import_vpdoc_into_open(
    state: State<'_, AppState>,
    source_path: String,
) -> CmdResult<ImportOutcome> {
    with_vault!(state, v => {
        let summary = rvaultwiki_import::import_into_vault(v, Path::new(&source_path)).map_err(|e| e.to_string())?;
        if let Some(removed) = summary.removed_starter_page {
            // The untouched starter Index is gone: drop it from the saved tabs and
            // land on the imported Home page.
            let mut ui = v.ui_state().map_err(friendly)?;
            ui.open_tab_page_ids.retain(|t| *t != removed);
            if let Some(home) = v.default_page_id() {
                if !ui.open_tab_page_ids.contains(&home) {
                    ui.open_tab_page_ids.push(home);
                }
                if ui.active_tab_page_id.is_none_or(|a| a == removed || !ui.open_tab_page_ids.contains(&a)) {
                    ui.active_tab_page_id = Some(home);
                }
            }
            v.set_ui_state(&ui).map_err(friendly)?;
        }
        Ok(ImportOutcome { summary, vault: info(v) })
    })
}

// ------------------------------------------------------------------ sync

#[tauri::command]
async fn get_sync_config(state: State<'_, AppState>) -> CmdResult<Option<SyncConfigView>> {
    with_vault!(state, v => Ok(v.sync_config().map_err(friendly)?.map(|c| SyncConfigView {
        server_url: c.server_url.clone(),
        has_token: !c.token.is_empty(),
        vault_id: v.vault_id().to_string(),
    })))
}

#[tauri::command]
async fn set_sync_config(
    app: AppHandle,
    state: State<'_, AppState>,
    server_url: String,
    token: String,
) -> CmdResult<()> {
    let token = Zeroizing::new(token);
    with_vault!(state, v => {
        let token = if token.trim().is_empty() {
            v.sync_config().map_err(friendly)?.map(|c| c.token.clone()).unwrap_or_default()
        } else {
            token.trim().to_string()
        };
        if token.is_empty() {
            return Err("Please enter the sync token.".into());
        }
        let cfg = SyncConfig { server_url: server_url.trim().trim_end_matches('/').to_string(), token };
        SyncClient::from_config(&cfg).map_err(friendly)?;
        v.set_sync_config(&cfg).map_err(friendly)
    })?;
    // New server / token: point the live-sync watcher at it.
    live_sync::restart(&app).await;
    directory::record_current_vault(&app, &state).await;
    Ok(())
}

#[tauri::command]
async fn clear_sync_config(app: AppHandle, state: State<'_, AppState>) -> CmdResult<()> {
    with_vault!(state, v => v.clear_sync_config().map_err(friendly))?;
    live_sync::restart(&app).await; // sync is off now: this just stops the watcher
    directory::record_current_vault(&app, &state).await;
    Ok(())
}

#[tauri::command]
async fn sync_now(
    app: AppHandle,
    state: State<'_, AppState>,
    vault_id: Option<String>,
) -> CmdResult<SyncReport> {
    if let Some(ref vid) = vault_id {
        let is_primary = {
            let guard = state.vault.lock().await;
            guard.as_ref().map(|v| v.vault_id() == vid).unwrap_or(false)
        };
        if !is_primary {
            return mounts::sync_mounted_vault(&app, &state, vid).await;
        }
    }
    // Visible to the live-sync watcher so it doesn't start a second sync.
    let _running = state.live.begin_manual();
    let vault_id = with_vault!(state, v => Ok::<_, String>(v.vault_id().to_string()))?;
    let result = with_vault!(state, v => {
        let cfg = v.sync_config().map_err(friendly)?.ok_or("Sync is not set up for this vault yet")?;
        let client = SyncClient::from_config(&cfg).map_err(friendly)?;
        sync::sync_vault(v, &client).await
    });
    let report = match result {
        Ok(r) => r,
        Err(e) => {
            // 403 token_revoked / 410 vault_wiped: a member copy is deleted
            // (the UI hears `member-vault-wiped`); anything else is reported.
            if shared::handle_sync_error(&app, &vault_id, &e).await {
                return Err(shared::MEMBER_WIPED_MESSAGE.into());
            }
            return Err(friendly(e));
        }
    };
    // The server accepted our token: a watcher parked after a 401 may retry.
    state.live.wake();
    // Reconcile mounted shared vaults in case this sync added, changed, or removed any.
    mounts::reconcile_mounts(&app).await;
    // Refresh the synced vault directory in case this sync brought entries from other devices.
    directory::refresh_from_primary(&app, &state).await;
    Ok(report)
}

#[tauri::command]
async fn join_vault(
    app: AppHandle,
    state: State<'_, AppState>,
    server_url: String,
    token: String,
    vault_id: String,
    password: String,
    name: String,
) -> CmdResult<VaultInfo> {
    let cfg = SyncConfig {
        server_url: server_url.trim().trim_end_matches('/').to_string(),
        token: token.trim().to_string(),
    };
    join_remote(
        &app,
        &state,
        cfg,
        &vault_id,
        Zeroizing::new(password),
        &name,
    )
    .await
}

/// Pull an encrypted vault from the sync server into a new local file and
/// unlock it (shared by manual entry and the pairing QR / setup code).
async fn join_remote(
    app: &AppHandle,
    state: &AppState,
    cfg: SyncConfig,
    vault_id: &str,
    password: Zeroizing<String>,
    name: &str,
) -> CmdResult<VaultInfo> {
    let vault_id = vault_id.trim().to_string();
    if !sync::valid_vault_id(&vault_id) {
        return Err(
            "That vault ID doesn't look right — copy it again from Settings on the other device."
                .into(),
        );
    }
    let dir = vault_dir(app)?;
    if local_vault_with_id(&dir, &vault_id).is_some() {
        return Err(
            "This vault is already on this device — pick it from the vault list and unlock it."
                .into(),
        );
    }
    let name = if name.trim().is_empty() {
        "Synced Vault"
    } else {
        name
    };
    let path = new_vault_path(&dir, name);
    state.lock_all().await;
    match sync::join_vault(&path, &vault_id, &password, &cfg).await {
        Ok((mut v, _report)) => {
            v.ensure_default_page().map_err(friendly)?;
            let i = info(&v);
            state.set_vault(v).await;
            directory::record_current_vault(app, state).await;
            after_password_unlock(app, state).await;
            Ok(i)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&path);
            Err(friendly(e))
        }
    }
}

// ------------------------------------------------------------------ pairing (QR / setup code)

/// What the "Pair iPhone / Device" view on a computer that has the vault shows.
#[derive(Serialize)]
struct PairingView {
    /// `data:image/svg+xml;base64,…` QR code (rendered locally).
    qr: String,
    vault_name: String,
    server_url: String,
}

/// What a scanned / pasted setup code says — the token is deliberately not
/// included; the Rust side re-parses the code itself when it is used.
#[derive(Serialize)]
struct PairingPreview {
    /// `"setup"` for a device setup code (`rvaultwiki://pair?…`), `"invite"`
    /// for a server invite code (`rvault-invite:v1:…`).
    kind: &'static str,
    server_url: String,
    vault_id: String,
    /// Vault name from a setup code; empty for an invite (see `label`).
    vault_name: String,
    /// The invite's optional label (e.g. who it is for).
    label: Option<String>,
}

/// Pairing payload of the open vault (needs sync to be set up first). Never
/// contains the master password or the data key.
fn pairing_payload(v: &Vault) -> CmdResult<PairingPayload> {
    let cfg = v.sync_config().map_err(friendly)?.ok_or(
        "Set up the sync server address and token first (Settings → Sync), then pair a device.",
    )?;
    PairingPayload::new(
        &cfg.server_url,
        v.vault_id(),
        &v.meta().vault_name,
        &cfg.token,
    )
    .map_err(friendly)
}

#[tauri::command]
async fn pairing_info(state: State<'_, AppState>) -> CmdResult<PairingView> {
    with_vault!(state, v => {
        let p = pairing_payload(v)?;
        let uri = Zeroizing::new(p.to_uri());
        Ok(PairingView {
            qr: pairing::qr_svg_data_uri(&uri)?,
            vault_name: p.vault_name.clone(),
            server_url: p.server_url.clone(),
        })
    })
}

/// "Copy Setup Code": same clipboard auto-clear and wipe-on-lock as secrets.
#[tauri::command]
async fn copy_pairing_code(app: AppHandle, state: State<'_, AppState>) -> CmdResult<()> {
    let uri = with_vault!(state, v => pairing_payload(v).map(|p| Zeroizing::new(p.to_uri())))?;
    put_secret_on_clipboard(&app, &state, uri, Some(60))
}

#[tauri::command]
fn preview_pairing_code(code: String) -> CmdResult<PairingPreview> {
    let code = Zeroizing::new(code);
    if invite::looks_like_invite(&code) {
        let i = parse_sync_invite(&code).map_err(friendly)?;
        return Ok(PairingPreview {
            kind: "invite",
            server_url: i.server_url.clone(),
            vault_id: i.vault_id.clone(),
            vault_name: String::new(),
            label: i.label.clone(),
        });
    }
    let p = PairingPayload::parse(&code).map_err(friendly)?;
    Ok(PairingPreview {
        kind: "setup",
        server_url: p.server_url.clone(),
        vault_id: p.vault_id.clone(),
        vault_name: p.vault_name.clone(),
        label: None,
    })
}

/// New device: pull the encrypted vault named by the setup code and unlock it
/// with the master password (the only thing the user has to type).
#[tauri::command]
async fn join_vault_from_code(
    app: AppHandle,
    state: State<'_, AppState>,
    code: String,
    password: String,
    name: String,
) -> CmdResult<VaultInfo> {
    let code = Zeroizing::new(code);
    let p = PairingPayload::parse(&code).map_err(friendly)?;
    let name = if name.trim().is_empty() {
        p.vault_name.clone()
    } else {
        name
    };
    let cfg = SyncConfig {
        server_url: p.server_url.clone(),
        token: p.token.clone(),
    };
    join_remote(
        &app,
        &state,
        cfg,
        &p.vault_id,
        Zeroizing::new(password),
        &name,
    )
    .await
}

/// Existing vault: take the sync server address + token from a setup code
/// (only if the code is for this very vault).
#[tauri::command]
async fn apply_pairing_code(
    app: AppHandle,
    state: State<'_, AppState>,
    code: String,
) -> CmdResult<()> {
    let code = Zeroizing::new(code);
    let p = PairingPayload::parse(&code).map_err(friendly)?;
    with_vault!(state, v => {
        if p.vault_id != v.vault_id() {
            return Err("This setup code is for a different vault. To add that vault to this device, lock this one and use “Join a synced vault” on the lock screen.".into());
        }
        let cfg = SyncConfig {
            server_url: p.server_url.clone(),
            token: p.token.clone(),
        };
        SyncClient::from_config(&cfg).map_err(friendly)?;
        v.set_sync_config(&cfg).map_err(friendly)
    })?;
    live_sync::restart(&app).await;
    Ok(())
}

/// What an applied invite looks like to the UI (never includes the token).
#[derive(Serialize)]
struct AppliedInvite {
    server_url: String,
    vault_id: String,
    label: Option<String>,
}

#[derive(Serialize)]
struct InviteOutcome {
    invite: AppliedInvite,
    /// The vault as it is now (new `vault_id`, sync on).
    vault: VaultInfo,
    /// The first sync; `None` when it failed (see `sync_error`).
    report: Option<SyncReport>,
    /// Set when the invite was applied but the first sync could not finish —
    /// the vault is connected and will keep retrying.
    sync_error: Option<String>,
    /// Touch ID / Face ID / PIN shortcuts were filed under the old vault id,
    /// so they were turned off (turn them on again under Security).
    shortcuts_cleared: bool,
}

/// One-step setup from a `rvault-invite:v1:…` code from a sync-server admin.
///
/// The open vault adopts the invite's vault id, stores the server address +
/// token, and immediately pushes everything. The master password is needed
/// because the vault id is bound into the encryption (see
/// `Vault::adopt_sync_invite`). The invite never contains a password or key.
#[tauri::command]
async fn apply_sync_invite(
    app: AppHandle,
    state: State<'_, AppState>,
    invite_code: String,
    password: String,
) -> CmdResult<InviteOutcome> {
    let code = Zeroizing::new(invite_code);
    let password = Zeroizing::new(password);
    let invite = parse_sync_invite(&code).map_err(friendly)?;
    if password.is_empty() {
        return Err("Type your master password to connect this vault.".into());
    }
    let dir = app_data(&app)?;
    {
        // Another vault file on this device must not already hold that id.
        let vaults = vault_dir(&app)?;
        let current = with_vault!(state, v => Ok::<_, String>(v.path().to_path_buf()))?;
        if let Some(other) = local_vault_with_id(&vaults, &invite.vault_id) {
            if other != current {
                return Err("This invite's vault is already on this device — lock this one and unlock the other from the vault list.".into());
            }
        }
    }
    let old_id = {
        state.touch();
        let mut guard = state.vault.lock().await;
        let v = guard.as_mut().ok_or("Vault is locked")?;
        let old_id = v.vault_id().to_string();
        v.adopt_sync_invite(&invite, &password).map_err(friendly)?;
        old_id
    };
    // Keychain shortcuts were filed under the old vault id: turn them off so
    // nothing stale is left behind.
    let shortcuts_cleared = quick_unlock::enabled_ids(&dir).contains(&old_id)
        || quick_unlock::pin_enabled(&dir, &old_id);
    let _ = quick_unlock::clear_all(&dir, &old_id);
    // Point the live-sync watcher at the new vault id / server.
    live_sync::restart(&app).await;

    let (vault, report, sync_error) = {
        let _running = state.live.begin_manual();
        let mut guard = state.vault.lock().await;
        let v = guard.as_mut().ok_or("Vault is locked")?;
        let result = match SyncClient::from_config(&invite.sync_config()) {
            Ok(client) => sync::sync_vault(v, &client).await,
            Err(e) => Err(e),
        };
        let vault = info(v);
        match result {
            Ok(r) => {
                state.live.wake();
                (vault, Some(r), None)
            }
            Err(e) => (vault, None, Some(friendly(e))),
        }
    };
    Ok(InviteOutcome {
        invite: AppliedInvite {
            server_url: invite.server_url.clone(),
            vault_id: invite.vault_id.clone(),
            label: invite.label.clone(),
        },
        vault,
        report,
        sync_error,
        shortcuts_cleared,
    })
}

// ------------------------------------------------------------------ misc

/// Normalise a link clicked in a page; only http(s) and mailto are opened.
pub fn normalize_external_url(input: &str) -> Result<String, String> {
    let t = input.trim();
    if t.is_empty() {
        return Err("No address.".into());
    }
    let parsed = url::Url::parse(t)
        .map_err(|_| "That doesn't look like a valid web address.".to_string())?;
    match parsed.scheme() {
        "http" | "https" => {
            if parsed.host_str().is_none_or(str::is_empty) {
                return Err("That doesn't look like a valid web address.".into());
            }
        }
        "mailto" => {}
        other => {
            return Err(format!(
                "Only http://, https:// and mailto: links can be opened (got {other}:)."
            ))
        }
    }
    Ok(parsed.into())
}

#[tauri::command]
async fn open_url(app: AppHandle, url: String) -> CmdResult<()> {
    let normalized = normalize_external_url(&url)?;
    tauri_plugin_opener::OpenerExt::opener(&app)
        .open_url(&normalized, None::<&str>)
        .map_err(|e| format!("Could not open the link: {e}"))
}

/// Which kind of build this is, so the UI can hide desktop-only features
/// (auto-update, macOS menus) and switch to the phone layout.
#[derive(Serialize)]
struct PlatformInfo {
    /// `"desktop"` or `"mobile"`.
    kind: &'static str,
    /// `"macos"`, `"windows"`, `"linux"`, `"ios"`, `"android"`.
    os: &'static str,
    mobile: bool,
}

#[tauri::command]
fn platform_info() -> PlatformInfo {
    PlatformInfo {
        kind: if cfg!(mobile) { "mobile" } else { "desktop" },
        os: std::env::consts::OS,
        mobile: cfg!(mobile),
    }
}

/// Offline Tidy (smart format) for the page toolbar. Pure text in, text out.
#[tauri::command]
fn tidy_text(text: String) -> String {
    rvaultwiki_core::tidy::tidy(&text)
}

/// Menu item id for quitting (app menu, File menu and tray menu).
#[cfg(desktop)]
const QUIT_ID: &str = "quit";
#[cfg(desktop)]
const SIDEBAR_MENU_ID: &str = "toggle-sidebar";
#[cfg(desktop)]
const VIEW_MENU_ID: &str = "view-menu";

/// View menu: show or hide the sidebar. The frontend updates the item's label.
#[cfg(desktop)]
fn view_menu<R: tauri::Runtime>(h: &AppHandle<R>) -> tauri::Result<tauri::menu::Submenu<R>> {
    let (title, accelerator) = if cfg!(target_os = "macos") {
        ("View", "Ctrl+Cmd+S")
    } else {
        ("&View", "Ctrl+Alt+S")
    };
    let sidebar = tauri::menu::MenuItem::with_id(
        h,
        SIDEBAR_MENU_ID,
        "Hide Sidebar",
        true,
        Some(accelerator),
    )?;
    tauri::menu::Submenu::with_id_and_items(h, VIEW_MENU_ID, title, true, &[&sidebar])
}

/// Keep the native View menu in step with the sidebar and the current layout.
#[tauri::command]
fn update_sidebar_menu(app: AppHandle, open: bool, enabled: bool) -> CmdResult<()> {
    #[cfg(desktop)]
    {
        let item = app
            .menu()
            .and_then(|menu| menu.get(VIEW_MENU_ID))
            .and_then(|view| view.as_submenu().and_then(|v| v.get(SIDEBAR_MENU_ID)));
        if let Some(item) = item.as_ref().and_then(|i| i.as_menuitem()) {
            item.set_text(if open { "Hide Sidebar" } else { "Show Sidebar" })
                .map_err(|e| e.to_string())?;
            item.set_enabled(enabled).map_err(|e| e.to_string())?;
        }
    }
    #[cfg(mobile)]
    let _ = (app, open, enabled);
    Ok(())
}
#[cfg(all(desktop, not(target_os = "macos")))]
const TRAY_SHOW_ID: &str = "tray-show";

/// Bring the main window back (it may be hidden in the tray / Dock or minimised).
#[cfg(desktop)]
fn show_main_window<R: tauri::Runtime>(app: &AppHandle<R>) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// System tray icon (Windows / Linux; macOS keeps the app in the Dock instead and
/// has no menu-bar icon). Left-click shows the
/// window where the platform reports clicks; the right-click menu always works
/// (on Linux the tray usually only offers the menu).
#[cfg(all(desktop, not(target_os = "macos")))]
fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    use tauri::menu::{Menu, MenuItem};
    use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
    let show = MenuItem::with_id(app, TRAY_SHOW_ID, "Show rVaultWiki", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, QUIT_ID, "Quit rVaultWiki", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &quit])?;
    let mut tray = TrayIconBuilder::with_id("main")
        .menu(&menu)
        .tooltip("rVaultWiki")
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            TRAY_SHOW_ID => show_main_window(app),
            QUIT_ID => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    // The tray icon stays alive for the life of the app (it is reference-counted
    // and removed when its last handle is dropped).
    let tray = tray.build(app)?;
    app.manage(tray);
    Ok(())
}

/// macOS menu bar without the default "Close Window" item, so ⌘W is free for
/// the app to close the current wiki tab instead of the window.
#[cfg(target_os = "macos")]
fn app_menu<R: tauri::Runtime>(h: &AppHandle<R>) -> tauri::Result<tauri::menu::Menu<R>> {
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem as P, Submenu};
    let app = Submenu::with_items(
        h,
        "rVaultWiki",
        true,
        &[
            &P::about(h, None, None)?,
            &P::separator(h)?,
            &P::hide(h, None)?,
            &P::hide_others(h, None)?,
            &P::show_all(h, None)?,
            &P::separator(h)?,
            // A custom item that calls `exit(0)` instead of the predefined Quit
            // (native terminate), so ⌘Q is guaranteed to end the app even though
            // closing the window only hides it.
            &MenuItem::with_id(h, QUIT_ID, "Quit rVaultWiki", true, Some("Cmd+Q"))?,
        ],
    )?;
    let edit = Submenu::with_items(
        h,
        "Edit",
        true,
        &[
            &P::undo(h, None)?,
            &P::redo(h, None)?,
            &P::separator(h)?,
            &P::cut(h, None)?,
            &P::copy(h, None)?,
            &P::paste(h, None)?,
            &P::select_all(h, None)?,
        ],
    )?;
    let window = Submenu::with_items(h, "Window", true, &[&P::minimize(h, None)?])?;
    let view = view_menu(h)?;
    Menu::with_items(h, &[&app, &edit, &view, &window])
}

/// Windows / Linux: a small menu bar whose File → Exit really quits the app
/// (closing the window only hides it to the tray).
#[cfg(all(desktop, not(target_os = "macos")))]
fn app_menu<R: tauri::Runtime>(h: &AppHandle<R>) -> tauri::Result<tauri::menu::Menu<R>> {
    use tauri::menu::{Menu, MenuItem, Submenu};
    let exit = MenuItem::with_id(h, QUIT_ID, "E&xit", true, Some("CmdOrCtrl+Q"))?;
    let file = Submenu::with_items(h, "&File", true, &[&exit])?;
    let view = view_menu(h)?;
    Menu::with_items(h, &[&file, &view])
}

/// Linux: WebKitGTK has spell checking disabled by default and neither Tauri nor
/// wry turns it on, so misspelled words are never marked and the right-click menu
/// offers no suggestions. Turn it on for the languages the enchant dictionaries
/// can check (the user's locale first), so the editor's `spellcheck="true"` works.
#[cfg(target_os = "linux")]
fn enable_spell_checking(app: &tauri::AppHandle) {
    use tauri::Manager;
    use webkit2gtk::{WebContextExt, WebViewExt};
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let _ = window.with_webview(|webview| {
        let Some(context) = webview.inner().context() else {
            return;
        };
        let available: Vec<String> = enchant_dictionaries();
        let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .filter_map(|k| std::env::var(k).ok())
            .map(|v| v.split(['.', '@']).next().unwrap_or("").replace('-', "_"))
            .find(|v| !v.is_empty() && v != "C" && v != "POSIX");
        let mut languages: Vec<String> = Vec::new();
        if let Some(loc) = &locale {
            // Prefer the locale's own dictionary, else any dictionary for its language.
            if available.contains(loc) {
                languages.push(loc.clone());
            } else if let Some(lang) = loc.split('_').next() {
                languages.extend(
                    available
                        .iter()
                        .filter(|d| d.split('_').next() == Some(lang))
                        .cloned(),
                );
            }
        }
        if languages.is_empty() {
            languages = available;
        }
        if languages.is_empty() {
            // No dictionary found: still enable, with the locale (or en_US) as a hint.
            languages.push(locale.unwrap_or_else(|| "en_US".to_string()));
        }
        let refs: Vec<&str> = languages.iter().map(String::as_str).collect();
        context.set_spell_checking_languages(&refs);
        context.set_spell_checking_enabled(true);
    });
}

/// Dictionary names (`en_AU`, `de_DE`, …) installed for enchant, which WebKitGTK uses.
#[cfg(target_os = "linux")]
fn enchant_dictionaries() -> Vec<String> {
    let mut dirs: Vec<std::path::PathBuf> = vec![
        "/usr/share/hunspell".into(),
        "/usr/share/myspell/dicts".into(),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(std::path::Path::new(&home).join(".local/share/hunspell"));
    }
    let mut out: Vec<String> = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(dict) = name.strip_suffix(".dic") {
                if !out.iter().any(|d| d == dict) {
                    out.push(dict.to_string());
                }
            }
        }
    }
    out.sort();
    out
}

/// iPhone: WKWebView puts a form accessory bar (previous / next / done) above the
/// keyboard for text fields. In landscape that bar, together with the keyboard,
/// leaves almost no room for the editor. Replace `inputAccessoryView` on the
/// web view's content view with a method that returns nil, so the bar is not shown.
/// Only this one method on the private `WKContentView` class changes; if the class
/// or method is missing, nothing happens.
#[cfg(target_os = "ios")]
fn hide_form_accessory() {
    use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
    use objc2::sel;

    unsafe extern "C-unwind" fn no_accessory_view(
        _this: *mut AnyObject,
        _cmd: Sel,
    ) -> *mut AnyObject {
        std::ptr::null_mut()
    }

    let Some(cls) = AnyClass::get(c"WKContentView") else {
        return;
    };
    let selector = sel!(inputAccessoryView);
    unsafe {
        let method = objc2::ffi::class_getInstanceMethod(cls, selector);
        if method.is_null() {
            return;
        }
        let types = objc2::ffi::method_getTypeEncoding(method);
        let imp: Imp = std::mem::transmute(
            no_accessory_view as unsafe extern "C-unwind" fn(*mut AnyObject, Sel) -> *mut AnyObject,
        );
        objc2::ffi::class_replaceMethod(
            cls as *const AnyClass as *mut AnyClass,
            selector,
            imp,
            types,
        );
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default();
    // Single instance (desktop): must be the first plugin registered. Starting
    // the app again while it runs hidden in the tray / Dock brings the existing window
    // back instead of opening a second copy.
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
        show_main_window(app);
    }));
    #[cfg(desktop)]
    let builder = builder.menu(app_menu).on_menu_event(|app, event| {
        if event.id().as_ref() == QUIT_ID {
            app.exit(0);
        } else if event.id().as_ref() == SIDEBAR_MENU_ID {
            let _ = app.emit(SIDEBAR_MENU_ID, ());
        }
    });
    let builder = builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_opener::init());
    // Auto-update + relaunch exist on desktop only (iOS uses TestFlight/App Store).
    #[cfg(desktop)]
    let builder = builder
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init());
    // Face ID / passcode prompts on iPhone (native Swift plugin, built by Xcode).
    #[cfg(mobile)]
    let builder = builder.plugin(tauri_plugin_biometric::init());
    // Camera QR scanner for the "Scan Setup QR" pairing flow on iPhone.
    #[cfg(mobile)]
    let builder = builder.plugin(tauri_plugin_barcode_scanner::init());
    let app = builder
        .manage(AppState::default())
        .setup(|app| {
            let _ = app.state::<AppState>().app.set(app.handle().clone());
            spawn_auto_lock(app.handle().clone());
            #[cfg(target_os = "linux")]
            enable_spell_checking(app.handle());
            #[cfg(target_os = "ios")]
            hide_form_accessory();
            #[cfg(target_os = "macos")]
            drag_drop_macos::install(app.handle());
            #[cfg(all(desktop, not(target_os = "macos")))]
            setup_tray(app.handle())?;
            Ok(())
        })
        // Closing the main window only hides it; the app keeps running in the
        // tray (Windows / Linux) or the Dock (macOS). Only File → Exit, Quit (⌘Q)
        // or the tray menu's Quit ends it.
        .on_window_event(|window, event| {
            #[cfg(desktop)]
            if window.label() == "main" {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
            #[cfg(mobile)]
            let _ = (window, event);
        })
        .invoke_handler(tauri::generate_handler![
            list_vaults,
            known_vaults,
            add_existing_vault,
            rename_known_vault,
            forget_vault,
            restore_vault,
            verify_vault_password,
            delete_vault,
            create_vault,
            open_vault,
            lock_vault,
            touch_activity,
            vault_info,
            rename_vault,
            change_password,
            export_vault_backup,
            list_pages,
            recent_pages,
            get_page,
            open_page_by_name,
            create_page,
            save_page,
            delete_page,
            set_default_page,
            find_links,
            detect_secrets_in_text,
            suggest_secret_from_selection,
            set_page_no_autolink,
            unlink_word_on_page,
            relink_word_on_page,
            get_link_settings,
            set_autolink_camelcase,
            set_autolink_word_ignored,
            dismiss_secret,
            undismiss_secret,
            clear_dismissed_secrets,
            search,
            list_secrets,
            reveal_secret,
            get_secret_auth_status,
            authorize_secret_access,
            add_secret,
            update_secret,
            delete_secret,
            list_unlinked_secrets,
            extract_secret,
            extract_all_secrets,
            copy_secret,
            read_clipboard_text,
            attachment_data_url,
            add_attachment_file,
            read_attachment_source,
            add_attachment_bytes,
            export_attachment,
            delete_attachment,
            get_ui_state,
            set_ui_state,
            quick_unlock_status,
            set_quick_unlock,
            quick_unlock_vault,
            set_unlock_pin,
            pin_unlock_vault,
            inspect_vpdoc,
            import_vpdoc,
            import_vpdoc_into_open,
            tidy_text,
            get_sync_config,
            set_sync_config,
            clear_sync_config,
            sync_now,
            join_vault,
            pairing_info,
            copy_pairing_code,
            preview_pairing_code,
            join_vault_from_code,
            apply_pairing_code,
            apply_sync_invite,
            open_url,
            platform_info,
            update_sidebar_menu,
            shared::join_member_invite,
            shared::is_member_invite,
            shared::create_member_invite,
            shared::list_shared_members,
            shared::revoke_member_invite,
            shared::revoke_member_token,
            shared::check_shared_status,
            updater::app_version,
            updater::check_for_update,
            updater::install_update,
            mounts::list_mounted_vaults,
            mounts::mount_shared_vault,
            mounts::unmount_shared_vault,
            directory::available_vaults,
            directory::add_available_vault,
            directory::remove_directory_entry,
            outliner::list_outlines,
            outliner::get_outline_tree,
            outliner::add_outline_node,
            outliner::set_outline_editing,
            outliner::clear_outline_editing,
            outliner::edit_outline_node,
            outliner::add_outline_attachment_link,
            outliner::set_outline_page,
            outliner::set_outline_status,
            outliner::move_outline_node,
            outliner::delete_outline_node,
            outliner::restore_outline_node,
            outliner::archive_outline_branch,
            outliner::get_outline_timeline,
            outliner::prune_outline_revisions,
            outliner::search_outline,
            outliner::sealed_secret_key_status,
            outliner::init_sealed_secret_key,
            outliner::publish_sealed_secret_key,
            outliner::list_sealed_secrets,
            outliner::reveal_sealed_secret,
            outliner::copy_sealed_secret,
            outliner::move_sealed_secret_to_primary,
            outliner::delete_sealed_secret,
        ])
        .build(tauri::generate_context!())
        .expect("error while building rVaultWiki");
    app.run(|_app, _event| {
        // macOS: clicking the Dock icon brings the hidden window back.
        #[cfg(target_os = "macos")]
        if let tauri::RunEvent::Reopen {
            has_visible_windows,
            ..
        } = _event
        {
            if !has_visible_windows {
                show_main_window(_app);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn mounted_page_fixture(dir: &Path) -> (AppState, String, String) {
        let kdf = rvaultwiki_core::crypto::KdfParams::insecure_for_tests();
        let state = AppState::default();
        let mut primary = Vault::create_with_kdf(
            dir.join("primary.vault"),
            "Primary",
            "pw-primary",
            kdf.clone(),
        )
        .unwrap();
        let home = primary.create_page("Primary home", "").unwrap();
        primary.create_page("Shared notes", "primary copy").unwrap();
        primary.set_default_page(Some(home.id)).unwrap();
        *state.vault.lock().await = Some(primary);

        let mut ids = Vec::new();
        for name in ["first", "second"] {
            let mut mounted = Vault::create_with_kdf(
                dir.join(format!("{name}.vault")),
                name,
                "pw-mounted",
                kdf.clone(),
            )
            .unwrap();
            let home = mounted.create_page("Shared home", "").unwrap();
            mounted.create_page("Shared notes", name).unwrap();
            mounted.set_default_page(Some(home.id)).unwrap();
            let vid = mounted.vault_id().to_string();
            state.mounted_vaults.lock().await.insert(
                vid.clone(),
                mounts::MountedVaultState {
                    mount: rvaultwiki_core::model::VaultMount {
                        id: Uuid::new_v4().to_string(),
                        shared_vault_id: vid.clone(),
                        display_name: name.to_string(),
                        link_prefix: name.to_string(),
                        data_key_b64: String::new(),
                        sync_server_url: None,
                        sync_token: None,
                        created_at: 0,
                        modified_at: 0,
                        device_id: String::new(),
                    },
                    vault: Some(mounted),
                    error: None,
                    sync_error: None,
                    live: std::sync::Arc::new(live_sync::LiveSync::default()),
                },
            );
            ids.push(vid);
        }
        (state, ids[0].clone(), ids[1].clone())
    }

    async fn delete_in_target(
        state: &AppState,
        id: Uuid,
        vault_id: Option<String>,
    ) -> CmdResult<VaultInfo> {
        with_target_vault!(state, vault_id, v => delete_page_in(v, id))
    }

    #[test]
    fn deleting_a_mounted_page_removes_it_only_from_its_own_vault() {
        tauri::async_runtime::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let (state, first, second) = mounted_page_fixture(dir.path()).await;
            let target = Some(first.clone());
            let (page, home, secret, attachment) = {
                let mut map = state.mounted_vaults.lock().await;
                let v = map.get_mut(&first).unwrap().vault.as_mut().unwrap();
                let page = v.page_by_name("Shared notes").unwrap().id;
                let secret = v
                    .add_secret(page, "Demo login", SecretKind::Password, "demo-value", "")
                    .unwrap()
                    .id;
                let attachment = v
                    .add_attachment(page, "notes.txt", "text/plain", b"demo".to_vec())
                    .unwrap()
                    .id;
                v.set_default_page(Some(page)).unwrap();
                let home = v.page_by_name("Shared home").unwrap().id;
                let mut ui = v.ui_state().unwrap();
                ui.open_tab_page_ids = vec![page, home];
                ui.active_tab_page_id = Some(page);
                v.set_ui_state(&ui).unwrap();
                (page, home, secret, attachment)
            };

            let deleted = delete_in_target(&state, page, target).await.unwrap();
            assert_eq!(deleted.vault_id, first);
            assert_eq!(deleted.default_page_id, Some(home));
            {
                let map = state.mounted_vaults.lock().await;
                let st = map.get(&first).unwrap();
                let v = st.vault.as_ref().unwrap();
                assert!(v.page(page).is_none());
                assert!(v.secret(secret).is_none());
                assert!(v.attachment(attachment).is_none());
                let ui = v.ui_state().unwrap();
                assert_eq!(ui.open_tab_page_ids, vec![home]);
                assert_eq!(ui.active_tab_page_id, Some(home));
                let view = mounts::MountedVaultView::from_state(st);
                assert!(!view.pages.iter().any(|p| p.id == page));
                assert_eq!(view.default_page_id, Some(home.to_string()));
                assert!(map
                    .get(&second)
                    .unwrap()
                    .vault
                    .as_ref()
                    .unwrap()
                    .page_by_name("Shared notes")
                    .is_some());
            }
            {
                let guard = state.vault.lock().await;
                let primary = guard.as_ref().unwrap();
                assert_eq!(
                    primary.page_by_name("Shared notes").unwrap().body_md,
                    "primary copy"
                );
                assert!(primary.page_by_name("Primary home").is_some());
            }

            state.mounted_vaults.lock().await.clear();
            let reopened = Vault::open(dir.path().join("first.vault"), "pw-mounted").unwrap();
            assert!(reopened.page(page).is_none());
            assert!(reopened.page(home).is_some());
        });
    }

    #[test]
    fn deleting_primary_pages_and_failed_mounted_deletes_leave_other_vaults_alone() {
        tauri::async_runtime::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let (state, first, second) = mounted_page_fixture(dir.path()).await;
            let mounted_page = state.mounted_vaults.lock().await[&first]
                .vault
                .as_ref()
                .unwrap()
                .page_by_name("Shared notes")
                .unwrap()
                .id;
            let primary_page = state
                .vault
                .lock()
                .await
                .as_ref()
                .unwrap()
                .page_by_name("Shared notes")
                .unwrap()
                .id;

            // A mounted page sent to the primary vault, or to another mount, is not found.
            assert!(delete_in_target(&state, mounted_page, None).await.is_err());
            assert!(delete_in_target(&state, mounted_page, Some(second.clone()))
                .await
                .is_err());
            assert!(
                delete_in_target(&state, mounted_page, Some("missing-mount".into()))
                    .await
                    .is_err()
            );
            assert!(state.mounted_vaults.lock().await[&first]
                .vault
                .as_ref()
                .unwrap()
                .page(mounted_page)
                .is_some());

            let closed = {
                let mut map = state.mounted_vaults.lock().await;
                map.get_mut(&first).unwrap().vault.take()
            };
            let err = delete_in_target(&state, mounted_page, Some(first.clone()))
                .await
                .err()
                .unwrap();
            assert_eq!(err, "Mounted vault is not open");
            state
                .mounted_vaults
                .lock()
                .await
                .get_mut(&first)
                .unwrap()
                .vault = closed;

            let primary_id = state
                .vault
                .lock()
                .await
                .as_ref()
                .unwrap()
                .vault_id()
                .to_string();
            let deleted = delete_in_target(&state, primary_page, Some(primary_id.clone()))
                .await
                .unwrap();
            assert_eq!(deleted.vault_id, primary_id);
            {
                let guard = state.vault.lock().await;
                assert!(guard.as_ref().unwrap().page(primary_page).is_none());
            }
            {
                let map = state.mounted_vaults.lock().await;
                assert!(map[&first]
                    .vault
                    .as_ref()
                    .unwrap()
                    .page(mounted_page)
                    .is_some());
            }

            let primary_home = state
                .vault
                .lock()
                .await
                .as_ref()
                .unwrap()
                .default_page_id()
                .unwrap();
            // Keep the primary vault's last page: add another page to delete without a vault id.
            let extra = state
                .vault
                .lock()
                .await
                .as_mut()
                .unwrap()
                .create_page("Extra page", "")
                .unwrap()
                .id;
            delete_in_target(&state, extra, None).await.unwrap();
            assert_eq!(
                state.vault.lock().await.as_ref().unwrap().default_page_id(),
                Some(primary_home)
            );

            *state.vault.lock().await = None;
            let err = delete_in_target(&state, mounted_page, Some(first.clone()))
                .await
                .err()
                .unwrap();
            assert_eq!(err, "Vault is locked");
        });
    }

    async fn mounted_home_and_content(
        state: &AppState,
        vault_id: Option<String>,
        page: Uuid,
    ) -> CmdResult<(Uuid, Uuid)> {
        with_target_vault!(state, vault_id, v => {
            v.set_default_page(Some(page)).map_err(friendly)?;
            let mut p = v.page(page).unwrap().clone();
            p.display_name = "Renamed shared notes".into();
            v.save_page(p).map_err(friendly)?;
            let attachment = v
                .add_attachment(page, "extra.txt", "text/plain", b"extra".to_vec())
                .map_err(friendly)?;
            let secret = v
                .add_secret(page, "Demo", SecretKind::Password, "demo-value", "")
                .map_err(friendly)?;
            Ok((attachment.id, secret.id))
        })
    }

    async fn remove_mounted_content(
        state: &AppState,
        vault_id: Option<String>,
        attachment: Uuid,
        secret: Uuid,
    ) -> CmdResult<()> {
        with_target_vault!(state, vault_id, v => {
            v.delete_attachment(attachment).map_err(friendly)?;
            v.delete_secret(secret).map_err(friendly)?;
            Ok(())
        })
    }

    #[test]
    fn mounted_page_home_rename_attachments_and_secrets_use_the_mounted_vault() {
        tauri::async_runtime::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let (state, first, _second) = mounted_page_fixture(dir.path()).await;
            let page = state.mounted_vaults.lock().await[&first]
                .vault
                .as_ref()
                .unwrap()
                .page_by_name("Shared notes")
                .unwrap()
                .id;
            let primary_home = state.vault.lock().await.as_ref().unwrap().default_page_id();

            let (attachment, secret) = mounted_home_and_content(&state, Some(first.clone()), page)
                .await
                .unwrap();
            {
                let map = state.mounted_vaults.lock().await;
                let v = map[&first].vault.as_ref().unwrap();
                assert_eq!(v.default_page_id(), Some(page));
                assert_eq!(v.page(page).unwrap().display_name, "Renamed shared notes");
                assert!(v.attachment(attachment).is_some());
                assert!(v.secret(secret).is_some());
                let view = mounts::MountedVaultView::from_state(&map[&first]);
                assert_eq!(view.default_page_id, Some(page.to_string()));
            }
            assert!(remove_mounted_content(&state, None, attachment, secret)
                .await
                .is_err());
            remove_mounted_content(&state, Some(first.clone()), attachment, secret)
                .await
                .unwrap();
            {
                let map = state.mounted_vaults.lock().await;
                let v = map[&first].vault.as_ref().unwrap();
                assert!(v.attachment(attachment).is_none());
                assert!(v.secret(secret).is_none());
            }
            let guard = state.vault.lock().await;
            let primary = guard.as_ref().unwrap();
            assert_eq!(primary.default_page_id(), primary_home);
            assert!(primary.page_by_name("Shared notes").is_some());
            assert!(primary.page_by_name("Renamed shared notes").is_none());
        });
    }

    #[test]
    fn calendar_dates_without_chrono() {
        assert_eq!(utc_day_at(0), (1970, 1, 1));
        assert_eq!(utc_day_at(951_782_400), (2000, 2, 29));
        assert_eq!(utc_day_at(1_798_761_599), (2026, 12, 31));
        assert_eq!(utc_day_at(1_798_761_600), (2027, 1, 1));
        assert_eq!(utc_day_at(-1), (1969, 12, 31));
        // The local date is never more than a day away from the UTC date.
        let now = unix_now_secs();
        let local = local_day_at(now);
        assert!([
            utc_day_at(now - 86_400),
            utc_day_at(now),
            utc_day_at(now + 86_400)
        ]
        .contains(&local));
        assert_eq!(today(), local_day_at(unix_now_secs()));
    }

    #[test]
    fn vault_file_names_are_safe_and_unique() {
        let dir = tempfile::tempdir().unwrap();
        let p = new_vault_path(dir.path(), "Home Wiki/../x");
        assert_eq!(p.parent().unwrap(), dir.path());
        assert!(p
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("Home_Wiki"));
        std::fs::write(&p, b"x").unwrap();
        assert_ne!(p, new_vault_path(dir.path(), "Home Wiki/../x"));
        assert_eq!(
            new_vault_path(dir.path(), "???").file_name().unwrap(),
            "vault.vault"
        );
    }

    #[test]
    fn deleting_a_vault_needs_the_password_and_removes_files_and_registry_entry() {
        use rvaultwiki_core::crypto::KdfParams;
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().canonicalize().unwrap();
        let dir = data.join("vaults");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("Doomed.vault");
        let keep = dir.join("Keep.vault");
        for f in [&p, &keep] {
            Vault::create_with_kdf(f, "x", "correct horse", KdfParams::insecure_for_tests())
                .unwrap();
        }
        let side = |s: &str| {
            let mut o = p.as_os_str().to_os_string();
            o.push(s);
            PathBuf::from(o)
        };
        let mut reg = vaults::Registry::default();
        vaults::migrate(&mut reg, &dir);
        let key = vaults::key(&p);
        vaults::record_opened(&mut reg, &vaults::key(&keep), "idk", "Keep", 1);
        vaults::record_opened(&mut reg, &key, "idd", "Doomed", 2);
        vaults::save(&data, &reg).unwrap();

        // Wrong password: rejected, nothing is touched.
        let v = Vault::open(&p, "correct horse").unwrap();
        assert!(v.verify_password("wrong horse").is_err());
        assert!(vault_path_in_dir(&dir, &p));
        assert!(p.exists());

        // Right password: close the vault, delete file + side files, forget the entry.
        std::fs::write(side("-wal"), b"w").unwrap();
        std::fs::write(side("-shm"), b"s").unwrap();
        std::fs::write(side("-journal"), b"j").unwrap();
        v.verify_password("correct horse").unwrap();
        drop(v);
        Vault::delete_closed_vault_file(&p).unwrap();
        vaults::forget_deleted(&mut reg, &key);
        vaults::save(&data, &reg).unwrap();
        for f in [p.clone(), side("-wal"), side("-shm"), side("-journal")] {
            assert!(!f.exists(), "{} should be gone", f.display());
        }
        assert!(keep.exists(), "other vaults are untouched");
        let reg = vaults::load(&data);
        assert!(!reg.entries.contains_key(&key));
        assert_eq!(reg.last_path, Some(vaults::key(&keep)));
        // Idempotent, and refuses non-vault files / paths outside the folder.
        Vault::delete_closed_vault_file(&p).unwrap();
        let txt = dir.join("notes.txt");
        std::fs::write(&txt, b"x").unwrap();
        assert!(Vault::delete_closed_vault_file(&txt).is_err());
        assert!(!vault_path_in_dir(&dir, &txt));
        assert!(!vault_path_in_dir(&dir, &data.join("Keep.vault")));
    }

    #[test]
    fn only_vaults_in_the_vault_folder_can_be_opened() {
        let dir = tempfile::tempdir().unwrap();
        let canon = dir.path().canonicalize().unwrap();
        let good = canon.join("a.vault");
        std::fs::write(&good, b"x").unwrap();
        assert!(check_in_dir(&canon, good.to_str().unwrap()).is_ok());
        let other = canon.join("a.txt");
        std::fs::write(&other, b"x").unwrap();
        assert!(check_in_dir(&canon, other.to_str().unwrap()).is_err());
        let sub = canon.join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("b.vault"), b"x").unwrap();
        let sneaky = format!("{}/sub/../sub/b.vault", canon.display());
        assert!(check_in_dir(&canon, &sneaky).is_err());
        assert!(check_in_dir(&canon, "/nonexistent/x.vault").is_err());
    }

    #[test]
    fn auto_lock_follows_ui_minutes_with_grace() {
        let s = AppState::default();
        assert_eq!(s.backend_limit(), Duration::from_secs(11 * 60));
        s.set_auto_lock_minutes(0);
        assert_eq!(s.backend_limit(), Duration::from_secs(2 * 60));
        s.set_auto_lock_minutes(10_000);
        assert_eq!(s.backend_limit(), Duration::from_secs(241 * 60));
        assert!(!idle_expired(Duration::from_secs(60), s.backend_limit()));
        assert!(idle_expired(Duration::MAX, s.backend_limit()));
    }

    #[test]
    fn daily_mode_locks_on_a_new_day_not_when_idle() {
        let s = AppState::default();
        assert!(s.lock_daily.load(Ordering::Relaxed), "daily is the default");
        assert_eq!(s.lock_due((2026, 12, 12)), None, "nothing unlocked yet");
        *s.unlocked_on.lock().unwrap() = Some((2026, 12, 12));
        *s.last_activity.lock().unwrap() = Instant::now() - Duration::from_secs(5 * 3600);
        assert_eq!(
            s.lock_due((2026, 12, 12)),
            None,
            "same day: idle never locks"
        );
        assert_eq!(s.lock_due((2026, 12, 13)), Some("new-day"));
        // Idle mode uses the timer instead.
        let ui = UiState {
            lock_mode: LockMode::Idle,
            auto_lock_minutes: 5,
            secret_unlock_minutes: 0,
            ..Default::default()
        };
        s.apply_lock_settings(&ui);
        assert_eq!(s.lock_due((2026, 12, 12)), Some("idle"));
        assert_eq!(
            s.secret_unlock_minutes.load(Ordering::Relaxed),
            1,
            "clamped"
        );
        s.touch();
        assert_eq!(s.lock_due((2026, 12, 13)), None);
    }

    #[test]
    fn fast_unlock_permit_is_single_use_and_per_secret() {
        let mut a = SecretAuth::default();
        let (x, y) = (Uuid::new_v4(), Uuid::new_v4());
        let now = Instant::now();
        assert!(!a.allow(x, true, now), "nothing granted");
        a.grant_permit(x, now);
        assert!(!a.allow(y, true, now), "permit is for one secret only");
        assert!(a.allow(x, true, now));
        assert!(!a.allow(x, true, now), "used up");
        a.grant_permit(x, now);
        assert!(!a.allow(x, true, now + SECRET_PERMIT_TTL), "expired");
        // A master-password window never counts while fast unlock exists.
        a.grant_window(now, 30);
        assert!(!a.allow(x, true, now));
    }

    #[test]
    fn master_password_window_grants_and_expires() {
        let mut a = SecretAuth::default();
        let id = Uuid::new_v4();
        let now = Instant::now();
        assert!(!a.allow(id, false, now));
        a.grant_window(now, 30);
        assert!(a.allow(id, false, now));
        assert!(
            a.allow(id, false, now + Duration::from_secs(29 * 60)),
            "reusable"
        );
        assert!(
            !a.allow(id, false, now + Duration::from_secs(30 * 60)),
            "expired"
        );
        assert_eq!(a.remaining(now + Duration::from_secs(31 * 60)), None);
        assert_eq!(
            a.remaining(now + Duration::from_secs(60)),
            Some(Duration::from_secs(29 * 60))
        );
        a.grant_window(now, 10_000);
        assert!(
            a.allow(id, false, now + Duration::from_secs(239 * 60)),
            "clamped to 240"
        );
        assert!(!a.allow(id, false, now + Duration::from_secs(240 * 60)));
    }

    #[test]
    fn locking_clears_secret_access_and_unlock_day() {
        let s = AppState::default();
        let id = Uuid::new_v4();
        s.with_secret_auth(|a| {
            a.grant_window(Instant::now(), 30);
            a.grant_permit(id, Instant::now());
        });
        *s.unlocked_on.lock().unwrap() = Some(today());
        tauri::async_runtime::block_on(s.lock_all());
        assert!(!s.with_secret_auth(|a| a.allow(id, false, Instant::now())));
        assert!(s.unlocked_on.lock().unwrap().is_none());
    }

    #[test]
    fn clipboard_secret_is_remembered_once() {
        let s = AppState::default();
        s.remember_clipboard_secret("hunter2");
        assert_eq!(
            s.take_clipboard_secret().as_deref().map(String::as_str),
            Some("hunter2")
        );
        assert!(s.take_clipboard_secret().is_none());
    }

    #[test]
    fn clipboard_delay_defaults_to_30s_and_is_capped() {
        assert_eq!(clipboard_clear_secs(None), 30);
        assert_eq!(clipboard_clear_secs(Some(0)), 30);
        assert_eq!(clipboard_clear_secs(Some(10)), 10);
        assert_eq!(clipboard_clear_secs(Some(u64::MAX)), MAX_CLIPBOARD_SECS);
    }

    #[test]
    fn new_passwords_need_eight_chars() {
        assert!(check_new_password("1234567").is_err());
        assert!(check_new_password("12345678").is_ok());
    }

    #[test]
    fn secret_view_never_contains_the_value() {
        let s = PageSecret::new(
            Uuid::new_v4(),
            "Prod DB",
            SecretKind::Password,
            "correct-horse-battery",
        );
        let j = serde_json::to_string(&SecretView::from(&s)).unwrap();
        assert!(!j.contains("correct-horse"), "{j}");
        assert!(j.contains("Prod DB"));
    }

    #[test]
    fn external_urls_are_restricted() {
        assert_eq!(
            normalize_external_url("https://Example.com").unwrap(),
            "https://example.com/"
        );
        assert!(normalize_external_url("mailto:a@example.com").is_ok());
        for bad in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,hi",
            "smb://x/y",
            "https://",
            "",
            "vbscript:x",
        ] {
            assert!(normalize_external_url(bad).is_err(), "{bad}");
        }
    }

    /// A JPEG the way the CLI stores one: encoded by the `image` crate.
    fn cli_style_jpeg(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| {
            image::Rgb([
                (x * 7 % 256) as u8,
                (y * 5 % 256) as u8,
                ((x + y) * 3 % 256) as u8,
            ])
        });
        let mut out = Vec::new();
        let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85);
        image::DynamicImage::ImageRgb8(img)
            .write_with_encoder(enc)
            .unwrap();
        out
    }

    fn data_url(a: &rvaultwiki_core::Attachment) -> String {
        format!(
            "data:{};base64,{}",
            a.mime_type,
            base64::engine::general_purpose::STANDARD.encode(&a.data)
        )
    }

    #[test]
    fn attachments_on_mounted_vault_pages_are_found_and_decode_like_primary_ones() {
        let dir = tempfile::tempdir().unwrap();
        let kdf = rvaultwiki_core::crypto::KdfParams::insecure_for_tests();
        let mut primary = Vault::create_with_kdf(
            dir.path().join("primary.vault"),
            "Primary",
            "pw-primary",
            kdf.clone(),
        )
        .unwrap();
        let mut mounted = Vault::create_with_kdf(
            dir.path().join("mounted.vault"),
            "Mounted",
            "pw-mounted",
            kdf,
        )
        .unwrap();

        let jpeg = cli_style_jpeg(64, 48);

        // Same bytes stored the way the app stores an attachment, in the primary vault.
        let pp = primary.create_page("Primary page", "").unwrap();
        let app_att = primary
            .add_attachment(pp.id, "photo.jpg", "image/jpeg", jpeg.clone())
            .unwrap();

        // Stored the way `rvaultwiki-cli page attach` stores it, in a mounted shared vault.
        let mp = mounted.create_page("Parts - Box 1", "").unwrap();
        let cli_att = mounted
            .add_attachment(mp.id, "photo.jpg", "image/jpeg", jpeg.clone())
            .unwrap();

        // Primary lookup alone (the old preview behaviour) misses the mounted one.
        assert!(primary.attachment(cli_att.id).is_none());

        let found_cli =
            find_attachment(&primary, [&mounted], cli_att.id).expect("mounted attachment found");
        let found_app =
            find_attachment(&primary, [&mounted], app_att.id).expect("primary attachment found");
        assert_eq!(found_cli.data, jpeg);

        let cli_url = data_url(found_cli);
        let app_url = data_url(found_app);
        assert!(
            cli_url.starts_with("data:image/jpeg;base64,"),
            "{cli_url:.40}"
        );
        assert_eq!(cli_url, app_url);

        // The preview only shows URLs that start with data:image/. Decode it back.
        let b64 = cli_url.strip_prefix("data:image/jpeg;base64,").unwrap();
        let bytes =
            base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b64).unwrap();
        let decoded =
            image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (64, 48));

        assert!(find_attachment(&primary, [&mounted], Uuid::new_v4()).is_none());
    }
}
