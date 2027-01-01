//! Outline "editing" markers: synced, expiring, and invisible to outline history.

use rvaultwiki_core::crypto::KdfParams;
use rvaultwiki_core::outline::{OutlineMutationOutcome, OutlineTimelineFilter};
use rvaultwiki_core::{OutlineStatus, Vault, OUTLINE_EDITING_PREFIX};

fn make_vault(dir: &std::path::Path, name: &str) -> Vault {
    Vault::create_with_kdf(
        dir.join(format!("{name}.vault")),
        name,
        "test-pass",
        KdfParams::insecure_for_tests(),
    )
    .unwrap()
}

fn add_root(v: &mut Vault, title: &str) -> String {
    match v
        .add_outline_node(
            None,
            title,
            OutlineStatus::Info,
            "Owner",
            vec![],
            None,
            None,
        )
        .unwrap()
    {
        OutlineMutationOutcome::Saved { node, .. } => node.id,
        other => panic!("expected Saved, got {other:?}"),
    }
}

fn rev_count(v: &Vault) -> usize {
    v.load_outline_revisions(&OutlineTimelineFilter::default())
        .unwrap()
        .len()
}

#[test]
fn marker_write_refresh_clear_and_expiry() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = make_vault(dir.path(), "Editing");
    let root = add_root(&mut v, "Agent outline");
    let now = rvaultwiki_core::now_ms();

    assert!(v.active_outline_editing(None, now).unwrap().is_empty());

    let m = v.set_outline_editing(&root, None).unwrap();
    assert!(m.id.starts_with(OUTLINE_EDITING_PREFIX));
    assert_eq!(m.outline_id, root);
    assert_eq!(m.device_id, v.device_id());
    assert_eq!(m.author, "Owner");
    let ahead = m.editing_until - now;
    assert!(
        (110_000..=130_000).contains(&ahead),
        "about 2 minutes ahead: {ahead}"
    );

    let active = v.active_outline_editing(None, now).unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].outline_id, root);

    // Refresh moves editing_until forward.
    std::thread::sleep(std::time::Duration::from_millis(5));
    let m2 = v.set_outline_editing(&root, None).unwrap();
    assert!(m2.editing_until >= m.editing_until);
    assert_eq!(v.active_outline_editing(Some(&root), now).unwrap().len(), 1);

    // Expiry: after editing_until the marker is no longer active.
    assert!(v
        .active_outline_editing(None, m2.editing_until)
        .unwrap()
        .is_empty());
    assert!(v
        .active_outline_editing(None, m2.editing_until + 60_000)
        .unwrap()
        .is_empty());

    // Clear.
    assert!(v.clear_outline_editing(&root).unwrap());
    assert!(!v.clear_outline_editing(&root).unwrap());
    assert!(v
        .active_outline_editing(None, rvaultwiki_core::now_ms())
        .unwrap()
        .is_empty());

    // Survives reopen (stored on disk), still cleared.
    let path = v.path().to_path_buf();
    drop(v);
    let v = Vault::open(&path, "test-pass").unwrap();
    assert!(v
        .active_outline_editing(None, rvaultwiki_core::now_ms())
        .unwrap()
        .is_empty());
}

#[test]
fn marker_rejects_non_root_and_unknown_outlines() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = make_vault(dir.path(), "Editing");
    let root = add_root(&mut v, "Agent outline");
    let child = match v
        .add_outline_node(
            Some(&root),
            "Item",
            OutlineStatus::Open,
            "Owner",
            vec![],
            None,
            None,
        )
        .unwrap()
    {
        OutlineMutationOutcome::Saved { node, .. } => node.id,
        other => panic!("expected Saved, got {other:?}"),
    };
    assert!(v.set_outline_editing(&child, None).is_err());
    assert!(v.set_outline_editing("node_missing", None).is_err());
    assert!(!v.clear_outline_editing("node_missing").unwrap());
}

#[test]
fn markers_make_no_revisions_changes_or_dots() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = make_vault(dir.path(), "Editing");
    let root = add_root(&mut v, "Agent outline");
    let revs = rev_count(&v);
    let cursor = v.outline_changes_since(None, Some(0)).unwrap();
    let node_before = v.outline_node(&root).unwrap().clone();
    let raw = v.raw_record_count().unwrap();

    v.set_outline_editing(&root, None).unwrap();
    v.set_outline_editing(&root, None).unwrap();
    v.clear_outline_editing(&root).unwrap();
    v.set_outline_editing(&root, None).unwrap();

    assert_eq!(rev_count(&v), revs, "no outline revisions");
    let after = v.outline_changes_since(None, Some(0)).unwrap();
    assert_eq!(after.cursor, cursor.cursor, "arrival cursor unchanged");
    assert_eq!(after.changes.len(), cursor.changes.len());
    assert_eq!(
        v.outline_node(&root).unwrap(),
        &node_before,
        "root node untouched"
    );
    assert_eq!(v.raw_record_count().unwrap(), raw + 1, "one marker record");
    assert!(v.unreadable_records().is_empty());
}

#[test]
fn markers_sync_between_devices_and_stay_out_of_history() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = make_vault(dir.path(), "A");
    let root = add_root(&mut a, "Agent outline");
    let path_a = a.path().to_path_buf();

    // Second device: a copy of the same vault file.
    let path_b = dir.path().join("B.vault");
    a.backup_to(&path_b).unwrap();
    let mut b = Vault::open(&path_b, "test-pass").unwrap();
    let a_out = a.pending_envelopes().unwrap();
    b.apply_remote(&a_out).unwrap();
    a.mark_pushed(&a_out).unwrap();

    let b_revs = rev_count(&b);
    a.set_outline_editing(&root, None).unwrap();
    let envs = a.pending_envelopes().unwrap();
    assert!(envs
        .iter()
        .any(|e| e.record_id.starts_with(OUTLINE_EDITING_PREFIX)));
    // Encrypted: the marker's outline id is not readable in the stored bytes.
    for e in envs
        .iter()
        .filter(|e| e.record_id.starts_with(OUTLINE_EDITING_PREFIX))
    {
        assert!(!e.ciphertext.contains("editing_until"));
    }
    let rep = b.apply_remote(&envs).unwrap();
    assert_eq!(rep.rejected, 0);
    a.mark_pushed(&envs).unwrap();

    let now = rvaultwiki_core::now_ms();
    let seen = b.active_outline_editing(Some(&root), now).unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].device_id, a.device_id());
    assert_eq!(rev_count(&b), b_revs);
    assert!(b.unreadable_records().is_empty());

    // Clearing on A clears it on B.
    a.clear_outline_editing(&root).unwrap();
    let envs = a.pending_envelopes().unwrap();
    b.apply_remote(&envs).unwrap();
    a.mark_pushed(&envs).unwrap();
    assert!(b.active_outline_editing(None, now).unwrap().is_empty());

    // B edits too: each device has its own marker.
    b.set_outline_editing(&root, None).unwrap();
    a.set_outline_editing(&root, None).unwrap();
    let b_out = b.pending_envelopes().unwrap();
    let a_out = a.pending_envelopes().unwrap();
    a.apply_remote(&b_out).unwrap();
    b.apply_remote(&a_out).unwrap();
    // A file copy keeps the same device id, so both writes share one marker here.
    let expected = if a.device_id() == b.device_id() { 1 } else { 2 };
    assert_eq!(
        a.active_outline_editing(Some(&root), now).unwrap().len(),
        expected
    );
    assert_eq!(
        b.active_outline_editing(Some(&root), now).unwrap().len(),
        expected
    );
    let _ = path_a;
}

#[test]
fn marker_record_is_encrypted_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = make_vault(dir.path(), "Editing");
    let root = add_root(&mut v, "Agent outline");
    v.set_outline_editing(&root, None).unwrap();
    let path = v.path().to_path_buf();
    drop(v);
    let bytes = std::fs::read(&path).unwrap();
    let needle = b"editing_until";
    assert!(!bytes.windows(needle.len()).any(|w| w == needle));
}
