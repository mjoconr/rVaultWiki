//! Known vaults on this device.
//!
//! Like rContact, every vault file lives in the app's vault folder
//! (`<app data>/vaults/*.vault`; inside the app container on iPhone) and the
//! vault list is a scan of that folder. On top of that, a small registry
//! (`<app data>/vaults.json`, no secrets in it) remembers:
//!
//! * which vault was opened last, so the app starts on it;
//! * a display label per vault (the vault's own name, cached at unlock, or a
//!   label set on this device);
//! * vault files opened from elsewhere on a computer ("Open Existing Vault…");
//! * vaults removed from the list (the file itself is never deleted).
//!
//! Upgrading from a single-vault build needs no migration step: the existing
//! vault is found by the folder scan, and with no registry yet the most
//! recently modified vault file is treated as the last-opened one. Quick
//! Unlock (Touch ID / Face ID / PIN) and sync settings were already keyed by
//! vault id / stored inside each vault, so they keep working unchanged.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// File name of the registry inside the app data folder.
pub const REGISTRY_FILE: &str = "vaults.json";
const CURRENT_VERSION: u32 = 1;

/// Non-secret summary of a vault discovered from another device's synced
/// primary vault directory (cached for cold-start Lock Screen display; never
/// contains sync tokens or keys).
#[derive(Serialize, Deserialize, Default, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct DiscoveredVault {
    pub vault_id: String,
    pub name: String,
    pub role: String,
    pub synced: bool,
    pub mounted: bool,
    pub local_only_label: Option<String>,
    pub source_primary_name: String,
    pub updated_at: i64,
}

/// What this device remembers about its vaults. Keys are canonical file paths.
#[derive(Serialize, Deserialize, Default, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Registry {
    pub version: u32,
    /// The vault opened most recently (canonical path).
    pub last_path: Option<String>,
    pub entries: BTreeMap<String, Entry>,
    /// Non-secret display cache of vaults discovered from synced primary directories.
    pub discovered: Vec<DiscoveredVault>,
}

#[derive(Serialize, Deserialize, Default, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Entry {
    pub vault_id: Option<String>,
    /// The vault's own name, cached the last time it was unlocked here.
    pub name: Option<String>,
    /// Display label set on this device (wins over `name`).
    pub label: Option<String>,
    /// Unix time in milliseconds of the last unlock on this device.
    pub last_opened: Option<i64>,
    /// Lives outside the vault folder (added with "Open Existing Vault…").
    pub external: bool,
    /// Removed from the list (vault-folder files only; the file stays).
    pub hidden: bool,
    /// A shared vault this device joined as a *member* (kept in the private
    /// member-vault folder). Only a hint for the locked vault list; the
    /// authoritative role is stored encrypted inside the vault.
    pub member: bool,
}

/// One row of the vault list.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct KnownVault {
    pub path: String,
    pub file_name: String,
    pub label: String,
    pub vault_id: Option<String>,
    pub last_opened: Option<i64>,
    pub external: bool,
    pub hidden: bool,
    /// Shared vault joined as a member: stored privately, path not shown.
    pub member: bool,
}

/// Folder (next to the vault folder, inside app data) holding shared vaults
/// this device joined as a member.
pub const MEMBER_DIR: &str = "member-vaults";

pub fn member_dir(vault_dir: &Path) -> PathBuf {
    vault_dir
        .parent()
        .map(|p| p.join(MEMBER_DIR))
        .unwrap_or_else(|| vault_dir.join(MEMBER_DIR))
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn is_vault_file(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()) == Some("vault") && p.is_file()
}

/// Canonical form of a path as a registry key (falls back to the path as given).
pub fn key(p: &Path) -> String {
    p.canonicalize()
        .unwrap_or_else(|_| p.to_path_buf())
        .display()
        .to_string()
}

fn stem_label(p: &Path) -> String {
    p.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .replace('_', " ")
}

/// Read the registry; a missing or unreadable file gives an empty one.
pub fn load(app_data: &Path) -> Registry {
    std::fs::read(app_data.join(REGISTRY_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Write the registry atomically (temp file + rename), readable by this user only.
pub fn save(app_data: &Path, reg: &Registry) -> std::io::Result<()> {
    std::fs::create_dir_all(app_data)?;
    let tmp = app_data.join(format!("{REGISTRY_FILE}.tmp"));
    let json = serde_json::to_vec_pretty(reg).map_err(std::io::Error::other)?;
    std::fs::write(&tmp, json)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, app_data.join(REGISTRY_FILE))
}

/// Vault files directly inside the vault folder (canonical paths).
fn folder_vaults(vault_dir: &Path) -> Vec<PathBuf> {
    dir_vaults(vault_dir)
}

fn dir_vaults(vault_dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(vault_dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| is_vault_file(p))
                .map(|p| p.canonicalize().unwrap_or(p))
                .collect()
        })
        .unwrap_or_default()
}

/// First run after upgrading from a single-vault build (no registry yet):
/// adopt the vault that was used most recently (newest file) as the last
/// opened one, so the app keeps starting on the same vault. Returns `true`
/// when the registry changed and should be saved.
pub fn migrate(reg: &mut Registry, vault_dir: &Path) -> bool {
    if reg.version >= CURRENT_VERSION {
        return false;
    }
    reg.version = CURRENT_VERSION;
    if reg.last_path.is_none() {
        reg.last_path = folder_vaults(vault_dir)
            .into_iter()
            .max_by_key(|p| {
                std::fs::metadata(p)
                    .and_then(|m| m.modified())
                    .unwrap_or(UNIX_EPOCH)
            })
            .map(|p| p.display().to_string());
    }
    true
}

/// Return the container id and the path inside an iOS app data container.
fn ios_container(path: &str) -> Option<(&str, &str)> {
    const MARKER: &str = "/Containers/Data/Application/";
    let start = path.find(MARKER)? + MARKER.len();
    let (id, rest) = path[start..].split_once('/')?;
    uuid::Uuid::parse_str(id).ok()?;
    Some((id, rest))
}

fn replaced_by_different_vault(path: &str, entry: &Entry) -> bool {
    match &entry.vault_id {
        Some(expected) if Path::new(path).is_file() => {
            rvaultwiki_core::Vault::peek_vault_id(path).is_ok_and(|actual| &actual != expected)
        }
        _ => false,
    }
}

/// Keep what was recorded later and recover details lost when the container moved.
fn merge_relocated(current: &mut Entry, old: Entry) {
    let opened_after = match (current.last_opened, old.last_opened) {
        (Some(c), Some(o)) => c >= o,
        (Some(_), None) => true,
        _ => false,
    };
    if !opened_after {
        current.hidden |= old.hidden;
        current.member |= old.member;
    }
    if current.vault_id.is_none() {
        current.vault_id = old.vault_id;
    }
    let same_name = current.name.is_none() || current.name == old.name;
    if current.label.is_none() && (!opened_after || same_name) {
        current.label = old.label;
    }
    if current.name.is_none() {
        current.name = old.name;
    }
    current.last_opened = current.last_opened.max(old.last_opened);
}

/// iOS can change the app container path during an update while keeping its
/// files. Move saved records to the same files in the current container,
/// including records left behind by earlier updates on already-used installs.
pub fn relocate_moved_container(reg: &mut Registry, vault_dir: &Path) -> bool {
    const MARKER: &str = "/Containers/Data/Application/";
    if !reg
        .last_path
        .iter()
        .chain(reg.entries.keys())
        .any(|p| p.contains(MARKER))
    {
        return false;
    }
    let dir = vault_dir
        .canonicalize()
        .unwrap_or_else(|_| vault_dir.to_path_buf());
    let members = member_dir(&dir);
    let members = members.canonicalize().unwrap_or(members);
    let dirs = [dir, members];
    let relocated = |stored: &str| -> Option<String> {
        let (old_id, old_rest) = ios_container(stored)?;
        let (parent, file) = old_rest.rsplit_once('/')?;
        let file_path = Path::new(file);
        if file_path.file_name().and_then(|f| f.to_str()) != Some(file)
            || file_path.extension().and_then(|e| e.to_str()) != Some("vault")
        {
            return None;
        }
        dirs.iter().find_map(|d| {
            let (id, rest) = ios_container(d.to_str()?)?;
            (id != old_id && parent == rest).then(|| d.join(file).display().to_string())
        })
    };

    let mut moved: Vec<(String, String, Entry)> = Vec::new();
    for (stored, entry) in &reg.entries {
        if entry.external {
            continue;
        }
        if let Some(new) = relocated(stored) {
            moved.push((stored.clone(), new, entry.clone()));
        }
    }
    let mut changed = !moved.is_empty();
    let mut rejected = std::collections::BTreeSet::new();
    for (stored, new, entry) in &moved {
        reg.entries.remove(stored);
        if replaced_by_different_vault(new, entry) {
            rejected.insert(stored.clone());
        }
    }
    moved.sort_by(|a, b| b.2.last_opened.cmp(&a.2.last_opened));

    let mut recovered: BTreeMap<String, Entry> = BTreeMap::new();
    for (stored, new, entry) in moved {
        if rejected.contains(&stored) {
            continue;
        }
        match recovered.get_mut(&new) {
            Some(newer) => {
                if newer.vault_id.is_none()
                    || entry.vault_id.is_none()
                    || newer.vault_id == entry.vault_id
                {
                    merge_relocated(newer, entry);
                }
            }
            None => {
                recovered.insert(new, entry);
            }
        }
    }
    let mut conflicting = Vec::new();
    for (new, old) in recovered {
        match reg.entries.get_mut(&new) {
            Some(current) => {
                if current.external {
                    continue;
                }
                if current.vault_id.is_some()
                    && old.vault_id.is_some()
                    && current.vault_id != old.vault_id
                {
                    conflicting.push(new.clone());
                    continue;
                }
                merge_relocated(current, old);
            }
            None => {
                reg.entries.insert(new, old);
            }
        }
    }

    if let Some(last) = reg.last_path.clone() {
        if !reg.entries.get(&last).is_some_and(|e| e.external) {
            if let Some(new) = relocated(&last) {
                changed = true;
                if rejected.contains(&last) || conflicting.contains(&new) {
                    reg.last_path = None;
                } else {
                    reg.last_path = Some(new);
                }
            }
        }
    }
    changed
}

/// Every known vault: the vault folder plus external files that still exist.
/// Hidden ones are included only when `include_hidden`. Sorted by label.
pub fn list(reg: &Registry, vault_dir: &Path, include_hidden: bool) -> Vec<KnownVault> {
    let mut paths: Vec<(PathBuf, bool, bool)> = folder_vaults(vault_dir)
        .into_iter()
        .map(|p| (p, false, false))
        .collect();
    paths.extend(
        dir_vaults(&member_dir(vault_dir))
            .into_iter()
            .map(|p| (p, false, true)),
    );
    for (k, e) in &reg.entries {
        let p = PathBuf::from(k);
        if e.external && is_vault_file(&p) && !paths.iter().any(|(q, _, _)| q == &p) {
            paths.push((p, true, false));
        }
    }
    let mut out: Vec<KnownVault> = paths
        .into_iter()
        .filter_map(|(p, external, member)| {
            let k = p.display().to_string();
            let e = reg.entries.get(&k).cloned().unwrap_or_default();
            if e.hidden && !include_hidden {
                return None;
            }
            let label = e
                .label
                .clone()
                .or(e.name.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| stem_label(&p));
            Some(KnownVault {
                file_name: p
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default()
                    .to_string(),
                path: k,
                label,
                vault_id: e.vault_id,
                last_opened: e.last_opened,
                external,
                hidden: e.hidden,
                member: member || e.member,
            })
        })
        .collect();
    out.sort_by(|a, b| {
        a.label
            .to_lowercase()
            .cmp(&b.label.to_lowercase())
            .then_with(|| a.path.cmp(&b.path))
    });
    out
}

/// Which vault to offer first: the last opened one if it is still listed,
/// else the most recently opened, else the first.
pub fn preferred(reg: &Registry, vaults: &[KnownVault]) -> Option<String> {
    let visible: Vec<&KnownVault> = vaults.iter().filter(|v| !v.hidden).collect();
    if let Some(last) = &reg.last_path {
        if visible.iter().any(|v| &v.path == last) {
            return Some(last.clone());
        }
    }
    visible
        .iter()
        .filter(|v| v.last_opened.is_some())
        .max_by_key(|v| v.last_opened)
        .or(visible.first())
        .map(|v| v.path.clone())
}

/// A vault was unlocked: remember it as the last one and cache its id and name.
pub fn record_opened(reg: &mut Registry, path: &str, vault_id: &str, name: &str, at: i64) {
    let e = reg.entries.entry(path.to_string()).or_default();
    e.vault_id = Some(vault_id.to_string());
    e.name = Some(name.to_string());
    e.last_opened = Some(at);
    e.hidden = false;
    reg.last_path = Some(path.to_string());
}

/// Is `path` (canonical) inside the vault folder?
pub fn in_folder(vault_dir: &Path, path: &Path) -> bool {
    let dir = vault_dir
        .canonicalize()
        .unwrap_or_else(|_| vault_dir.to_path_buf());
    path.parent() == Some(dir.as_path())
}

/// Is `path` (canonical) a member vault in the private member-vault folder?
pub fn in_member_folder(vault_dir: &Path, path: &Path) -> bool {
    in_folder(&member_dir(vault_dir), path)
}

/// Remember that the vault at `path` is (or is no longer) held as a member.
pub fn set_member(reg: &mut Registry, path: &str, member: bool) {
    let e = reg.entries.entry(path.to_string()).or_default();
    e.member = member;
}

/// May the app open `path` (canonical)? Vault-folder files, or files the user
/// added with "Open Existing Vault…".
pub fn allowed(reg: &Registry, vault_dir: &Path, path: &Path) -> bool {
    if path.extension().and_then(|e| e.to_str()) != Some("vault") {
        return false;
    }
    in_folder(vault_dir, path)
        || in_member_folder(vault_dir, path)
        || reg
            .entries
            .get(&path.display().to_string())
            .is_some_and(|e| e.external)
}

/// Add a vault file chosen by the user (canonical path). A file inside the
/// vault folder is simply shown again.
pub fn add_existing(reg: &mut Registry, vault_dir: &Path, path: &Path, vault_id: &str) {
    let external = !in_folder(vault_dir, path);
    let e = reg.entries.entry(path.display().to_string()).or_default();
    e.hidden = false;
    e.external = external;
    e.vault_id = Some(vault_id.to_string());
}

/// Set (or with an empty label, clear) the label shown on this device.
pub fn set_label(reg: &mut Registry, path: &str, label: &str) {
    let e = reg.entries.entry(path.to_string()).or_default();
    let t = label.trim();
    e.label = (!t.is_empty()).then(|| t.to_string());
}

/// The open vault was renamed inside the vault: cache it and drop any local label.
pub fn set_name(reg: &mut Registry, path: &str, name: &str) {
    let e = reg.entries.entry(path.to_string()).or_default();
    e.name = Some(name.to_string());
    e.label = None;
}

/// Remove a vault from the list. The file is never touched: an external file
/// is forgotten, a vault-folder file is hidden (and can be shown again).
pub fn remove(reg: &mut Registry, vault_dir: &Path, path: &str) {
    if in_folder(vault_dir, Path::new(path)) || in_member_folder(vault_dir, Path::new(path)) {
        reg.entries.entry(path.to_string()).or_default().hidden = true;
    } else {
        reg.entries.remove(path);
    }
    if reg.last_path.as_deref() == Some(path) {
        reg.last_path = None;
    }
}

/// A vault file was deleted from this device: forget it completely and, if it was
/// the last opened one, fall back to the most recently opened remaining vault.
pub fn forget_deleted(reg: &mut Registry, path: &str) {
    reg.entries.remove(path);
    if reg.last_path.as_deref() == Some(path) {
        reg.last_path = reg
            .entries
            .iter()
            .filter(|(k, e)| !e.hidden && Path::new(k.as_str()).is_file())
            .filter_map(|(k, e)| e.last_opened.map(|t| (t, k.clone())))
            .max()
            .map(|(_, k)| k);
    }
}

/// Show a hidden vault-folder vault again.
pub fn restore(reg: &mut Registry, path: &str) {
    if let Some(e) = reg.entries.get_mut(path) {
        e.hidden = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        _tmp: tempfile::TempDir,
        data: PathBuf,
        dir: PathBuf,
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().canonicalize().unwrap();
        let dir = data.join("vaults");
        std::fs::create_dir_all(&dir).unwrap();
        Fixture {
            _tmp: tmp,
            data,
            dir,
        }
    }

    fn touch(p: &Path) -> String {
        std::fs::write(p, b"x").unwrap();
        p.canonicalize().unwrap().display().to_string()
    }

    #[test]
    fn missing_or_corrupt_registry_is_empty() {
        let f = fixture();
        assert_eq!(load(&f.data), Registry::default());
        std::fs::write(f.data.join(REGISTRY_FILE), b"{not json").unwrap();
        assert_eq!(load(&f.data), Registry::default());
    }

    #[test]
    fn registry_round_trips() {
        let f = fixture();
        let mut r = Registry::default();
        record_opened(&mut r, "/a/b.vault", "id1", "Home", 5);
        save(&f.data, &r).unwrap();
        assert_eq!(load(&f.data), r);
        assert!(!f.data.join(format!("{REGISTRY_FILE}.tmp")).exists());
    }

    #[test]
    fn legacy_single_vault_is_listed_and_preferred_after_upgrade() {
        let f = fixture();
        let only = touch(&f.dir.join("My_Wiki.vault"));
        let mut r = load(&f.data);
        assert!(migrate(&mut r, &f.dir));
        assert_eq!(r.last_path.as_deref(), Some(only.as_str()));
        let l = list(&r, &f.dir, false);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].label, "My Wiki");
        assert!(!l[0].external);
        assert_eq!(preferred(&r, &l), Some(only));
        // Second launch: nothing more to migrate.
        assert!(!migrate(&mut r, &f.dir));
    }

    #[test]
    fn migration_picks_the_most_recently_used_vault() {
        let f = fixture();
        touch(&f.dir.join("Alpha.vault"));
        std::thread::sleep(std::time::Duration::from_millis(30));
        let newest = touch(&f.dir.join("Zulu.vault"));
        let mut r = Registry::default();
        migrate(&mut r, &f.dir);
        assert_eq!(r.last_path, Some(newest.clone()));
        assert_eq!(preferred(&r, &list(&r, &f.dir, false)), Some(newest));
    }

    #[test]
    fn migration_with_no_vaults_leaves_nothing_selected() {
        let f = fixture();
        let mut r = Registry::default();
        assert!(migrate(&mut r, &f.dir));
        assert_eq!(r.last_path, None);
        assert_eq!(preferred(&r, &list(&r, &f.dir, false)), None);
    }

    #[test]
    fn last_opened_vault_is_preferred() {
        let f = fixture();
        let a = touch(&f.dir.join("a.vault"));
        let b = touch(&f.dir.join("b.vault"));
        let mut r = Registry::default();
        migrate(&mut r, &f.dir);
        record_opened(&mut r, &a, "ida", "Work", 10);
        record_opened(&mut r, &b, "idb", "Home", 20);
        let l = list(&r, &f.dir, false);
        assert_eq!(preferred(&r, &l), Some(b.clone()));
        record_opened(&mut r, &a, "ida", "Work", 30);
        assert_eq!(preferred(&r, &list(&r, &f.dir, false)), Some(a.clone()));
        // Last one gone from disk → most recently opened of the rest.
        r.last_path = Some("/gone.vault".into());
        assert_eq!(preferred(&r, &list(&r, &f.dir, false)), Some(a));
    }

    #[test]
    fn labels_use_cached_name_then_local_label() {
        let f = fixture();
        let a = touch(&f.dir.join("x.vault"));
        let mut r = Registry::default();
        assert_eq!(list(&r, &f.dir, false)[0].label, "x");
        record_opened(&mut r, &a, "id", "Family Wiki", 1);
        assert_eq!(list(&r, &f.dir, false)[0].label, "Family Wiki");
        set_label(&mut r, &a, "  Fam  ");
        assert_eq!(list(&r, &f.dir, false)[0].label, "Fam");
        set_label(&mut r, &a, " ");
        assert_eq!(list(&r, &f.dir, false)[0].label, "Family Wiki");
        set_label(&mut r, &a, "Local");
        set_name(&mut r, &a, "Renamed");
        assert_eq!(list(&r, &f.dir, false)[0].label, "Renamed");
    }

    #[test]
    fn list_is_sorted_and_ignores_other_files() {
        let f = fixture();
        touch(&f.dir.join("b.vault"));
        touch(&f.dir.join("A.vault"));
        touch(&f.dir.join("notes.txt"));
        touch(&f.dir.join("b.vault-wal"));
        std::fs::create_dir(f.dir.join("dir.vault")).unwrap();
        let l: Vec<String> = list(&Registry::default(), &f.dir, false)
            .into_iter()
            .map(|v| v.file_name)
            .collect();
        assert_eq!(l, vec!["A.vault", "b.vault"]);
    }

    #[test]
    fn external_vaults_are_added_listed_allowed_and_forgotten() {
        let f = fixture();
        let elsewhere = f.data.join("Documents");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let ext = touch(&elsewhere.join("Shared.vault"));
        let mut r = Registry::default();
        assert!(!allowed(&r, &f.dir, Path::new(&ext)));
        add_existing(&mut r, &f.dir, Path::new(&ext), "idx");
        assert!(allowed(&r, &f.dir, Path::new(&ext)));
        let l = list(&r, &f.dir, false);
        assert_eq!(l.len(), 1);
        assert!(l[0].external);
        assert_eq!(l[0].vault_id.as_deref(), Some("idx"));
        record_opened(&mut r, &ext, "idx", "Shared", 1);
        remove(&mut r, &f.dir, &ext);
        assert!(list(&r, &f.dir, true).is_empty());
        assert!(!allowed(&r, &f.dir, Path::new(&ext)));
        assert_eq!(r.last_path, None);
        assert!(Path::new(&ext).exists(), "the file itself is never deleted");
    }

    #[test]
    fn missing_external_file_drops_out_of_the_list() {
        let f = fixture();
        let ext = touch(&f.data.join("Gone.vault"));
        let mut r = Registry::default();
        add_existing(&mut r, &f.dir, Path::new(&ext), "id");
        std::fs::remove_file(&ext).unwrap();
        assert!(list(&r, &f.dir, true).is_empty());
    }

    #[test]
    fn folder_vaults_are_hidden_and_restored_not_deleted() {
        let f = fixture();
        let a = touch(&f.dir.join("a.vault"));
        let b = touch(&f.dir.join("b.vault"));
        let mut r = Registry::default();
        record_opened(&mut r, &a, "ida", "A", 1);
        remove(&mut r, &f.dir, &a);
        assert!(Path::new(&a).exists());
        let visible = list(&r, &f.dir, false);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].path, b);
        assert_eq!(preferred(&r, &visible), Some(b.clone()));
        let all = list(&r, &f.dir, true);
        assert_eq!(all.len(), 2);
        assert!(all.iter().any(|v| v.path == a && v.hidden));
        // Folder files stay openable; adding one again just shows it.
        assert!(allowed(&r, &f.dir, Path::new(&a)));
        restore(&mut r, &a);
        assert_eq!(list(&r, &f.dir, false).len(), 2);
        remove(&mut r, &f.dir, &a);
        add_existing(&mut r, &f.dir, Path::new(&a), "ida");
        let again = list(&r, &f.dir, false);
        assert_eq!(again.len(), 2);
        assert!(again.iter().all(|v| !v.external));
        // Unlocking a hidden vault shows it again too.
        remove(&mut r, &f.dir, &b);
        record_opened(&mut r, &b, "idb", "B", 2);
        assert!(!list(&r, &f.dir, true).iter().any(|v| v.hidden));
    }

    #[test]
    fn deleting_a_vault_forgets_it_and_falls_back_to_the_previous_one() {
        let f = fixture();
        let a = touch(&f.dir.join("a.vault"));
        let b = touch(&f.dir.join("b.vault"));
        let mut r = Registry::default();
        record_opened(&mut r, &a, "ida", "A", 10);
        record_opened(&mut r, &b, "idb", "B", 20);
        assert_eq!(r.last_path.as_deref(), Some(b.as_str()));
        std::fs::remove_file(&b).unwrap();
        forget_deleted(&mut r, &b);
        assert!(!r.entries.contains_key(&b));
        assert_eq!(r.last_path.as_deref(), Some(a.as_str()));
        std::fs::remove_file(&a).unwrap();
        forget_deleted(&mut r, &a);
        assert_eq!(r.last_path, None);
        assert!(list(&r, &f.dir, true).is_empty());
    }

    #[test]
    fn only_vault_files_are_allowed() {
        let f = fixture();
        let txt = touch(&f.dir.join("a.txt"));
        let mut r = Registry::default();
        assert!(!allowed(&r, &f.dir, Path::new(&txt)));
        r.entries.insert(
            txt.clone(),
            Entry {
                external: true,
                ..Default::default()
            },
        );
        assert!(!allowed(&r, &f.dir, Path::new(&txt)));
        let sub = f.dir.join("sub");
        std::fs::create_dir(&sub).unwrap();
        let nested = touch(&sub.join("n.vault"));
        assert!(!allowed(&Registry::default(), &f.dir, Path::new(&nested)));
    }
    #[cfg(unix)]
    #[test]
    fn ios_update_restores_last_vault_and_labels_from_previous_container() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp
            .path()
            .canonicalize()
            .unwrap()
            .join("Containers/Data/Application");
        let old = base.join("11111111-1111-4111-8111-111111111111");
        let new = base.join("22222222-2222-4222-8222-222222222222");
        let suffix = Path::new("Library/Application Support/io.github.mjoconr.rvaultwiki");
        let data = old.join(suffix);
        let dir = data.join("vaults");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(data.join(MEMBER_DIR)).unwrap();
        let a = touch(&dir.join("Alpha.vault"));
        let z = touch(&dir.join("Zulu.vault"));
        let h = touch(&dir.join("Hidden.vault"));
        let m = touch(&data.join(MEMBER_DIR).join("Shared.vault"));

        let mut r = Registry::default();
        migrate(&mut r, &dir);
        record_opened(&mut r, &a, "ida", "Alpha", 10);
        record_opened(&mut r, &h, "idh", "Hidden", 15);
        remove(&mut r, &dir, &h);
        record_opened(&mut r, &m, "idm", "Shared", 20);
        set_member(&mut r, &m, true);
        record_opened(&mut r, &z, "idz", "Zulu", 30);
        set_label(&mut r, &z, "My favourite");
        save(&data, &r).unwrap();

        std::fs::rename(&old, &new).unwrap();
        let data = new.join(suffix);
        let dir = data.join("vaults");
        let z = key(&dir.join("Zulu.vault"));
        let m = key(&data.join(MEMBER_DIR).join("Shared.vault"));
        let mut r = load(&data);
        assert!(!migrate(&mut r, &dir));
        assert!(relocate_moved_container(&mut r, &dir));
        save(&data, &r).unwrap();

        let mut r = load(&data);
        let all = list(&r, &dir, true);
        assert_eq!(preferred(&r, &all), Some(z.clone()));
        assert_eq!(r.entries[&z].label.as_deref(), Some("My favourite"));
        assert!(all
            .iter()
            .any(|v| v.file_name == "Hidden.vault" && v.hidden));
        assert!(r.entries[&m].member);
        assert_eq!(r.entries[&m].last_opened, Some(20));
        assert!(r.entries.keys().all(|k| Path::new(k).starts_with(&new)));
        assert!(!relocate_moved_container(&mut r, &dir));

        let legacy_last = old.join(suffix).join(MEMBER_DIR).join("Shared.vault");
        r.last_path = Some(legacy_last.display().to_string());
        assert!(relocate_moved_container(&mut r, &dir));
        assert_eq!(preferred(&r, &list(&r, &dir, false)), Some(m));
    }

    #[cfg(unix)]
    #[test]
    fn ios_relocation_keeps_changes_made_after_an_earlier_update() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp
            .path()
            .canonicalize()
            .unwrap()
            .join("Containers/Data/Application");
        let old = base.join("11111111-1111-4111-8111-111111111111");
        let new = base.join("22222222-2222-4222-8222-222222222222");
        let dir = new.join("vaults");
        std::fs::create_dir_all(&dir).unwrap();
        let a = touch(&dir.join("Alpha.vault"));
        let z = touch(&dir.join("Zulu.vault"));
        let old_a = old.join("vaults/Alpha.vault").display().to_string();
        let old_z = old.join("vaults/Zulu.vault").display().to_string();

        let mut r = Registry::default();
        record_opened(&mut r, &old_a, "ida", "Alpha", 10);
        record_opened(&mut r, &old_z, "idz", "Zulu", 20);
        set_label(&mut r, &old_z, "Favourite");
        record_opened(&mut r, &z, "idz", "Zulu", 30);
        record_opened(&mut r, &a, "ida", "Alpha", 40);
        remove(&mut r, &dir, &z);

        assert!(relocate_moved_container(&mut r, &dir));
        assert_eq!(r.entries.len(), 2);
        assert_eq!(preferred(&r, &list(&r, &dir, true)), Some(a.clone()));
        assert!(r.entries[&z].hidden);
        assert_eq!(r.entries[&z].label.as_deref(), Some("Favourite"));

        let mut stale = Registry::default();
        record_opened(&mut stale, &old_z, "idz", "Zulu", 20);
        record_opened(&mut stale, &z, "different", "Another vault", 50);
        stale.last_path = Some(old_z);
        assert!(relocate_moved_container(&mut stale, &dir));
        assert_eq!(stale.last_path, None);
        assert_eq!(stale.entries[&z].vault_id.as_deref(), Some("different"));
        assert!(!stale.entries.contains_key(&a));
        let expected_z = new.join("vaults/Zulu.vault").display().to_string();
        assert_eq!(stale.entries.keys().collect::<Vec<_>>(), vec![&expected_z]);
    }

    #[cfg(unix)]
    #[test]
    fn relocation_leaves_desktop_and_external_vaults_unchanged() {
        let f = fixture();
        let a = touch(&f.dir.join("Alpha.vault"));
        let old = "/private/var/mobile/Containers/Data/Application/11111111-1111-4111-8111-111111111111/Library/Application Support/io.github.mjoconr.rvaultwiki/vaults/Alpha.vault";
        let mut r = Registry::default();
        record_opened(&mut r, old, "ida", "Alpha", 10);
        let before = r.clone();
        assert!(!relocate_moved_container(&mut r, &f.dir));
        assert_eq!(r, before);

        let new = f
            .dir
            .join("Containers/Data/Application/22222222-2222-4222-8222-222222222222");
        let dir = new.join("Library/Application Support/io.github.mjoconr.rvaultwiki/vaults");
        std::fs::create_dir_all(&dir).unwrap();
        touch(&dir.join("Alpha.vault"));
        r.entries.get_mut(old).unwrap().external = true;
        let other = old.replace("/vaults/", "/Documents/");
        r.entries.insert(other, Entry::default());
        r.entries.insert(a, Entry::default());
        let before = r.clone();
        assert!(!relocate_moved_container(&mut r, &dir));
        assert_eq!(r, before);
    }
}
