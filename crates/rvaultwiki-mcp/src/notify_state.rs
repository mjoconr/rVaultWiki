//! Persisted per-outline notification hold state.
//!
//! The MCP server scans outline revisions incrementally with a persisted
//! arrival cursor. Revisions are accumulated per root outline id and a single
//! combined notice is sent once the outline has had no edits for the quiet
//! window (90 s by default), no synced editing lease is active for it, or the
//! maximum hold (10 min) expires. State lives beside the notification cursor so
//! a restart neither loses nor duplicates a pending notice.

use std::collections::{BTreeMap, HashSet};
use std::io::Write as _;
use std::path::Path;

use rvaultwiki_core::OutlineRev;
use serde::{Deserialize, Serialize};

pub const NOTIFY_RETRY_MS: i64 = 30_000;
pub const MAX_CHANGE_COUNT: u32 = 100_000;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotifyState {
    /// Highest arrival-log cursor processed. `None` means not initialised yet
    /// (do not replay old history on first start).
    pub cursor: Option<u64>,
    /// Root outline id -> accumulated changes not yet dispatched.
    pub pending: BTreeMap<String, PendingNotice>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingNotice {
    pub count: u32,
    pub last_editor: String,
    /// True when every revision in this window was authored by `last_editor`.
    pub single_editor: bool,
    pub first_change_ms: i64,
    pub last_change_ms: i64,
    #[serde(default)]
    pub last_attempt_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DueNotice {
    pub outline: String,
    pub count: u32,
    pub last_editor: String,
    pub single_editor: bool,
}

/// Make an author label safe to carry as bounded metadata: no control
/// characters, trimmed, at most 100 characters, visible placeholder if empty.
pub fn sanitize_editor(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return "unknown".into();
    }
    let mut out: String = trimmed.chars().take(100).collect();
    out = out.trim_end().to_string();
    if out.is_empty() {
        "unknown".into()
    } else {
        out
    }
}

impl NotifyState {
    pub fn observe(&mut self, changes: &[OutlineRev], now_ms: i64) {
        for rev in changes {
            let editor = sanitize_editor(&rev.author);
            let entry = self
                .pending
                .entry(rev.outline_id.clone())
                .or_insert_with(|| PendingNotice {
                    count: 0,
                    last_editor: editor.clone(),
                    single_editor: true,
                    first_change_ms: now_ms,
                    last_change_ms: now_ms,
                    last_attempt_ms: 0,
                });
            if entry.count == 0 {
                entry.first_change_ms = now_ms;
                entry.single_editor = true;
            } else if entry.last_editor != editor {
                entry.single_editor = false;
            }
            entry.last_editor = editor;
            entry.last_change_ms = now_ms;
            entry.count = entry.count.saturating_add(1).min(MAX_CHANGE_COUNT);
        }
    }

    /// Mark and return notices due for dispatch. `last_attempt_ms` is set so a
    /// failed delivery is retried after `NOTIFY_RETRY_MS`, not on every tick.
    pub fn take_due(
        &mut self,
        now_ms: i64,
        quiet_ms: i64,
        max_hold_ms: i64,
        active_leases: &HashSet<String>,
    ) -> Vec<DueNotice> {
        let mut due = Vec::new();
        for (outline, entry) in self.pending.iter_mut() {
            let quiet_elapsed = now_ms.saturating_sub(entry.last_change_ms) >= quiet_ms;
            let max_hold_elapsed = now_ms.saturating_sub(entry.first_change_ms) >= max_hold_ms;
            let lease_active = active_leases.contains(outline);
            let retry_ok = now_ms.saturating_sub(entry.last_attempt_ms) >= NOTIFY_RETRY_MS;
            if retry_ok && (max_hold_elapsed || (quiet_elapsed && !lease_active)) {
                entry.last_attempt_ms = now_ms;
                due.push(DueNotice {
                    outline: outline.clone(),
                    count: entry.count,
                    last_editor: entry.last_editor.clone(),
                    single_editor: entry.single_editor,
                });
            }
        }
        due
    }

    pub fn complete(&mut self, outline: &str) {
        self.pending.remove(outline);
    }
}

/// Read the persisted state. Supports the old plain-integer cursor file.
pub fn read_state(path: &Path) -> NotifyState {
    let Ok(text) = std::fs::read_to_string(path) else {
        return NotifyState::default();
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return NotifyState::default();
    }
    if let Ok(cursor) = trimmed.parse::<u64>() {
        return NotifyState {
            cursor: Some(cursor),
            pending: BTreeMap::new(),
        };
    }
    serde_json::from_str(trimmed).unwrap_or_default()
}

/// Persist state atomically with mode 0600.
pub fn write_state(path: &Path, state: &NotifyState) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
    }
    let body =
        serde_json::to_vec(state).map_err(|e| format!("cannot serialize notify state: {e}"))?;
    let tmp = path.with_file_name(format!(
        ".{}.tmp-{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("notify"),
        std::process::id()
    ));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(&tmp)
        .map_err(|e| format!("cannot open {}: {e}", tmp.display()))?;
    file.write_all(&body)
        .and_then(|_| file.write_all(b"\n"))
        .and_then(|_| file.sync_all())
        .map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    drop(file);
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot replace {}: {e}", path.display())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rvaultwiki_core::OutlineOp;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_REV: AtomicU64 = AtomicU64::new(1);

    fn rev(outline: &str, author: &str) -> OutlineRev {
        OutlineRev {
            id: format!("rev_{}", NEXT_REV.fetch_add(1, Ordering::Relaxed)),
            node_id: format!("node_{}", outline),
            outline_id: outline.to_string(),
            timestamp: 1_000,
            author: author.to_string(),
            op: OutlineOp::Edit,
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
            secret_id: None,
            secret_label: None,
            prev_links: None,
            new_links: None,
        }
    }

    #[test]
    fn accumulates_and_tracks_single_editor() {
        let mut s = NotifyState::default();
        let o = "node_00000000-0000-0000-0000-000000000001";
        s.observe(&[rev(o, "Owner"), rev(o, "Owner")], 1_000);
        let p = &s.pending[o];
        assert_eq!(p.count, 2);
        assert_eq!(p.last_editor, "Owner");
        assert!(p.single_editor);
        s.observe(&[rev(o, "agent-comms")], 5_000);
        let p = &s.pending[o];
        assert_eq!(p.count, 3);
        assert_eq!(p.last_editor, "agent-comms");
        assert!(!p.single_editor);
        assert_eq!(p.last_change_ms, 5_000);
    }

    #[test]
    fn quiet_window_lease_and_max_hold() {
        let mut s = NotifyState::default();
        let o = "node_00000000-0000-0000-0000-000000000002";
        s.observe(&[rev(o, "Owner")], 0);
        let no_lease = HashSet::new();
        assert!(s.take_due(89_999, 90_000, 600_000, &no_lease).is_empty());
        let due = s.take_due(90_000, 90_000, 600_000, &no_lease);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].count, 1);
        assert_eq!(due[0].last_editor, "Owner");
        s.complete(o);
        assert!(s.pending.is_empty());

        // Active editing lease holds past the quiet window.
        let o2 = "node_00000000-0000-0000-0000-000000000003";
        s.observe(&[rev(o2, "Owner")], 0);
        let mut leases = HashSet::new();
        leases.insert(o2.to_string());
        assert!(s.take_due(90_000, 90_000, 600_000, &leases).is_empty());
        // Max hold overrides an active lease.
        let due = s.take_due(600_000, 90_000, 600_000, &leases);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].outline, o2);
    }

    #[test]
    fn sanitize_editor_bounds_untrusted_author() {
        assert_eq!(sanitize_editor(""), "unknown");
        assert_eq!(sanitize_editor("  Mike\nO'Connor  "), "Mike O'Connor");
        assert_eq!(sanitize_editor(&"x".repeat(150)).chars().count(), 100);
    }

    #[test]
    fn reads_old_integer_cursor_and_round_trips_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notify-cursor");
        std::fs::write(&path, "2801\n").unwrap();
        let s = read_state(&path);
        assert_eq!(s.cursor, Some(2801));
        assert!(s.pending.is_empty());

        let mut s = s;
        let o = "node_00000000-0000-0000-0000-000000000004";
        s.observe(&[rev(o, "Owner")], 1_000);
        write_state(&path, &s).unwrap();
        assert_eq!(read_state(&path), s);
    }
}
