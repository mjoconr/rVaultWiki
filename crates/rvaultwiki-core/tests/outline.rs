use rvaultwiki_core::crypto::KdfParams;
use rvaultwiki_core::membership::{Membership, SyncRole};
use rvaultwiki_core::outline::{build_outline_tree, OutlineMutationOutcome, OutlineTimelineFilter};
use rvaultwiki_core::sync::Envelope;
use rvaultwiki_core::{
    OutlineLink, OutlineNode, OutlineOp, OutlineStatus, RecordPayload, Vault, META_RECORD_ID,
    OUTLINE_FORMAT_VERSION,
};
use tempfile::tempdir;

fn make_vault(dir: &std::path::Path, name: &str) -> Vault {
    Vault::create_with_kdf(
        dir.join(format!("{name}.vault")),
        name,
        "test-pass",
        KdfParams::insecure_for_tests(),
    )
    .unwrap()
}

/// Simulate a round-trip sync between two vaults by exchanging pending envelopes.
fn sync_pair(
    a: &mut Vault,
    b: &mut Vault,
) -> (
    rvaultwiki_core::vault::ApplyReport,
    rvaultwiki_core::vault::ApplyReport,
) {
    let a_out = a.pending_envelopes().unwrap();
    let b_out = b.pending_envelopes().unwrap();
    let rep_b = b.apply_remote(&a_out).unwrap();
    let rep_a = a.apply_remote(&b_out).unwrap();
    a.mark_pushed(&a_out).unwrap();
    b.mark_pushed(&b_out).unwrap();
    (rep_a, rep_b)
}

#[test]
fn crud_expect_rev_noop_and_cycle_rejection() {
    let dir = tempdir().unwrap();
    let mut v = make_vault(dir.path(), "Work");

    // Root outline page
    let OutlineMutationOutcome::Saved {
        node: root,
        rev: root_rev,
        ..
    } = v
        .add_outline_node(
            None,
            "Project Plan",
            OutlineStatus::Info,
            "Owner",
            vec![],
            None,
            None,
        )
        .unwrap()
    else {
        panic!("expected Saved");
    };
    assert!(root.is_root());
    assert_eq!(root.outline_id, root.id);
    assert_eq!(root.head_rev, root_rev.id);
    assert_eq!(v.meta().outline_version, Some(OUTLINE_FORMAT_VERSION));

    // Add child and grandchild
    let OutlineMutationOutcome::Saved { node: child, .. } = v
        .add_outline_node(
            Some(&root.id),
            "Verify backup checksums",
            OutlineStatus::Open,
            "Agent A",
            vec![OutlineLink {
                label: "Doc".into(),
                target: "https://example.com".into(),
            }],
            None,
            None,
        )
        .unwrap()
    else {
        panic!("expected Saved");
    };
    let OutlineMutationOutcome::Saved { node: grand, .. } = v
        .add_outline_node(
            Some(&child.id),
            "Check weekly logs",
            OutlineStatus::Open,
            "Agent A",
            vec![],
            None,
            None,
        )
        .unwrap()
    else {
        panic!("expected Saved");
    };

    // No-op edit writes nothing
    let raw_before = v.raw_record_count().unwrap();
    let noop = v
        .edit_outline_node(
            &child.id,
            "Verify backup checksums",
            "Agent A",
            Some(&child.head_rev),
        )
        .unwrap();
    assert!(matches!(noop, OutlineMutationOutcome::NoOp { .. }));
    assert_eq!(v.raw_record_count().unwrap(), raw_before);

    // Valid edit updates head_rev
    let OutlineMutationOutcome::Saved {
        node: edited,
        rev: edit_rev,
        ..
    } = v
        .edit_outline_node(
            &child.id,
            "Verify backup checksums daily",
            "Agent B",
            Some(&child.head_rev),
        )
        .unwrap()
    else {
        panic!("expected Saved");
    };
    assert_eq!(edited.head_rev, edit_rev.id);

    // Stale expect_rev produces Conflict rev and leaves active node intact
    let conflict = v
        .edit_outline_node(&child.id, "Stale edit", "Agent A", Some(&child.head_rev))
        .unwrap();
    match conflict {
        OutlineMutationOutcome::Conflict {
            current,
            conflict_rev,
        } => {
            assert_eq!(current.text, "Verify backup checksums daily");
            assert_eq!(conflict_rev.op, OutlineOp::Conflict);
            assert_eq!(
                conflict_rev.conflict_of.as_deref(),
                Some(edited.head_rev.as_str())
            );
            assert_eq!(conflict_rev.new_text.as_deref(), Some("Stale edit"));
        }
        other => panic!("expected Conflict, got {other:?}"),
    }
    assert_eq!(
        v.outline_node(&child.id).unwrap().text,
        "Verify backup checksums daily"
    );

    // Cycle rejection: cannot move child under itself or its descendant
    assert!(v
        .move_outline_node(&child.id, &child.id, None, None, "Owner", None)
        .is_err());
    assert!(v
        .move_outline_node(&child.id, &grand.id, None, None, "Owner", None)
        .is_err());
    // Cannot move root outline page under another node
    assert!(v
        .move_outline_node(&root.id, &child.id, None, None, "Owner", None)
        .is_err());

    // Status change, delete, restore
    let OutlineMutationOutcome::Saved {
        node: done_node, ..
    } = v
        .set_outline_status(
            &child.id,
            OutlineStatus::Done,
            "Owner",
            Some(&edited.head_rev),
        )
        .unwrap()
    else {
        panic!("expected Saved");
    };
    assert_eq!(done_node.status, OutlineStatus::Done);

    let OutlineMutationOutcome::Saved { node: del_node, .. } =
        v.delete_outline_node(&grand.id, "Owner").unwrap()
    else {
        panic!("expected Saved");
    };
    assert!(del_node.deleted);
    assert!(v.search_outline("weekly logs", 10).is_empty());

    let OutlineMutationOutcome::Saved { node: res_node, .. } =
        v.restore_outline_node(&grand.id, "Owner").unwrap()
    else {
        panic!("expected Saved");
    };
    assert!(!res_node.deleted);
    assert_eq!(v.search_outline("weekly logs", 10).len(), 1);
}

#[test]
fn offline_sync_merges_distinct_nodes_and_records_deterministic_conflicts() {
    let dir = tempdir().unwrap();
    let mut a = make_vault(dir.path(), "Alpha");
    let bundle = a.key_bundle().clone();
    let mut b =
        Vault::create_from_bundle(dir.path().join("Beta.vault"), bundle, "test-pass").unwrap();

    // Initial outline created on A and synced to B
    let OutlineMutationOutcome::Saved { node: root, .. } = a
        .add_outline_node(
            None,
            "Shared Plan",
            OutlineStatus::Info,
            "Owner",
            vec![],
            None,
            None,
        )
        .unwrap()
    else {
        panic!();
    };
    let OutlineMutationOutcome::Saved {
        node: shared_node, ..
    } = a
        .add_outline_node(
            Some(&root.id),
            "Initial task",
            OutlineStatus::Open,
            "Owner",
            vec![],
            None,
            None,
        )
        .unwrap()
    else {
        panic!();
    };
    sync_pair(&mut a, &mut b);
    assert_eq!(
        b.outline_node(&shared_node.id).unwrap().text,
        "Initial task"
    );

    // Offline edits on different nodes merge cleanly with zero conflicts
    let OutlineMutationOutcome::Saved { node: node_a, .. } = a
        .add_outline_node(
            Some(&root.id),
            "Added by Agent A",
            OutlineStatus::Open,
            "Agent A",
            vec![],
            None,
            None,
        )
        .unwrap()
    else {
        panic!();
    };
    let OutlineMutationOutcome::Saved { node: node_b, .. } = b
        .add_outline_node(
            Some(&root.id),
            "Added by Agent B",
            OutlineStatus::Open,
            "Agent B",
            vec![],
            None,
            None,
        )
        .unwrap()
    else {
        panic!();
    };
    let (rep_a, rep_b) = sync_pair(&mut a, &mut b);
    assert_eq!(rep_a.conflicts, 0);
    assert_eq!(rep_b.conflicts, 0);
    assert!(a.outline_node(&node_b.id).is_some());
    assert!(b.outline_node(&node_a.id).is_some());

    // Concurrent edits to the SAME node: LWW winner kept, loser preserved as deterministic conflict rev, no (Conflict ...) page
    let _ = a
        .edit_outline_node(&shared_node.id, "Edited by Agent A", "Agent A", None)
        .unwrap();
    let _ = b
        .edit_outline_node(&shared_node.id, "Edited by Agent B", "Agent B", None)
        .unwrap();
    let a_envs = a.pending_envelopes().unwrap();
    let b_envs = b.pending_envelopes().unwrap();
    let rep_a = a.apply_remote(&b_envs).unwrap();
    let rep_b = b.apply_remote(&a_envs).unwrap();
    assert_eq!(rep_a.conflicts, 1);
    assert_eq!(rep_a.conflict_copies, 1);
    assert_eq!(rep_b.conflicts, 1);
    assert_eq!(rep_b.conflict_copies, 1);
    // No (Conflict ...) page created
    assert!(a.pages().all(|p| !p.display_name.contains("Conflict")));
    assert!(b.pages().all(|p| !p.display_name.contains("Conflict")));
    // Both sides converged to the same winner and same deterministic conflict rev ID
    assert_eq!(
        a.outline_node(&shared_node.id).unwrap().text,
        b.outline_node(&shared_node.id).unwrap().text
    );
    let cf_a = a
        .outline_timeline(&OutlineTimelineFilter {
            conflicts_only: true,
            ..Default::default()
        })
        .unwrap();
    let cf_b = b
        .outline_timeline(&OutlineTimelineFilter {
            conflicts_only: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(cf_a.len(), 1);
    assert_eq!(cf_b.len(), 1);
    assert_eq!(cf_a[0].id, cf_b[0].id);
    assert!(cf_a[0].id.starts_with("rev_cf_"));

    // Re-syncing never duplicates the conflict revision
    a.mark_pushed(&a_envs).unwrap();
    b.mark_pushed(&b_envs).unwrap();
    sync_pair(&mut a, &mut b);
    let cf_after = a
        .outline_timeline(&OutlineTimelineFilter {
            conflicts_only: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(cf_after.len(), 1);

    // Delete-vs-edit preserves the edited node and records conflict in history
    let _ = a.delete_outline_node(&node_a.id, "Agent A").unwrap();
    let _ = b
        .edit_outline_node(&node_a.id, "Important update on A", "Agent B", None)
        .unwrap();
    sync_pair(&mut a, &mut b);
    sync_pair(&mut a, &mut b);
    assert!(!a.outline_node(&node_a.id).unwrap().deleted);
    assert_eq!(
        a.outline_node(&node_a.id).unwrap().text,
        "Important update on A"
    );
    assert!(!b.outline_node(&node_a.id).unwrap().deleted);
    let node_a_conflicts = a
        .outline_timeline(&OutlineTimelineFilter {
            node_id: Some(node_a.id.clone()),
            conflicts_only: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(node_a_conflicts.len(), 1);
}

#[test]
fn lazy_reload_skips_revs_and_excludes_revs_from_search() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("Lazy.vault");
    let mut v = Vault::create_with_kdf(&path, "Lazy", "test-pass", KdfParams::insecure_for_tests())
        .unwrap();

    let OutlineMutationOutcome::Saved { node: root, .. } = v
        .add_outline_node(
            None,
            "Ops Guide",
            OutlineStatus::Info,
            "Owner",
            vec![],
            None,
            None,
        )
        .unwrap()
    else {
        panic!();
    };
    let OutlineMutationOutcome::Saved { node: n, .. } = v
        .add_outline_node(
            Some(&root.id),
            "AlphaUniqueToken",
            OutlineStatus::Open,
            "Agent A",
            vec![],
            None,
            None,
        )
        .unwrap()
    else {
        panic!();
    };
    let _ = v
        .edit_outline_node(&n.id, "BetaCurrentToken", "Agent A", None)
        .unwrap();

    // Search indexes current node text, NEVER old revision text
    assert_eq!(v.search_outline("BetaCurrentToken", 10).len(), 1);
    assert!(v.search_outline("AlphaUniqueToken", 10).is_empty());

    // Corrupt a rev_ row directly in SQLite; reopening the vault MUST succeed with 0 unreadable records because reload skips rev_*!
    v.lock();
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute(
            "INSERT INTO records (record_id, updated_at, device_id, deleted, ciphertext, base, dirty) VALUES ('rev_corrupt_test', 1, 'd', 0, X'DEADBEEF', NULL, 0)",
            [],
        ).unwrap();
    }
    let v2 = Vault::open(&path, "test-pass").unwrap();
    assert!(
        v2.unreadable_records().is_empty(),
        "reload must skip rev_ records"
    );
    assert_eq!(v2.search_outline("BetaCurrentToken", 10).len(), 1);
    assert!(v2.search_outline("AlphaUniqueToken", 10).is_empty());

    // Timeline loads valid revisions lazily on demand
    let revs = v2
        .outline_timeline(&OutlineTimelineFilter {
            node_id: Some(n.id.clone()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(revs.len(), 2);
    assert_eq!(revs[0].op, OutlineOp::Edit);
    assert_eq!(revs[1].op, OutlineOp::Create);
}

#[test]
fn manual_pruning_protects_dirty_head_and_conflicts_and_blocks_members() {
    let dir = tempdir().unwrap();
    let mut v = make_vault(dir.path(), "Prune");

    let OutlineMutationOutcome::Saved { node: root, .. } = v
        .add_outline_node(
            None,
            "Root",
            OutlineStatus::Info,
            "Owner",
            vec![],
            None,
            None,
        )
        .unwrap()
    else {
        panic!();
    };
    let OutlineMutationOutcome::Saved {
        node: n, rev: r1, ..
    } = v
        .add_outline_node(
            Some(&root.id),
            "v1",
            OutlineStatus::Open,
            "Owner",
            vec![],
            None,
            None,
        )
        .unwrap()
    else {
        panic!();
    };
    let _ = v.edit_outline_node(&n.id, "v2", "Owner", None).unwrap();
    let _ = v.edit_outline_node(&n.id, "v3", "Owner", None).unwrap();
    // Create a conflict rev too
    let _ = v
        .edit_outline_node(&n.id, "stale", "Agent A", Some(&r1.id))
        .unwrap();

    // All revs are dirty right now -> 0 candidates, all protected
    let dry_dirty = v.prune_outline_revisions(None, Some(1), false).unwrap();
    assert_eq!(dry_dirty.candidate_count, 0);
    assert!(dry_dirty.protected_count >= 4);

    // Mark everything pushed (clean)
    let envs = v.pending_envelopes().unwrap();
    v.mark_pushed(&envs).unwrap();

    // Member role is rejected
    v.set_membership(&Membership {
        role: Some(SyncRole::Member),
        token_id: None,
        joined_by_invite: true,
    })
    .unwrap();
    assert!(v.prune_outline_revisions(None, Some(1), false).is_err());

    // Owner role allowed
    v.set_membership(&Membership {
        role: Some(SyncRole::Owner),
        token_id: None,
        joined_by_invite: false,
    })
    .unwrap();
    let dry = v.prune_outline_revisions(None, Some(1), false).unwrap();
    assert!(!dry.applied);
    assert_eq!(
        dry.candidate_count, 2,
        "v1 and v2 should be prunable; v3 (head_rev) and conflict protected"
    );

    let applied = v.prune_outline_revisions(None, Some(1), true).unwrap();
    assert!(applied.applied);
    assert_eq!(applied.candidate_count, 2);

    // Remaining revisions for n: head_rev (v3) + conflict rev
    let rem = v
        .outline_timeline(&OutlineTimelineFilter {
            node_id: Some(n.id.clone()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(rem.len(), 2);
    assert!(rem.iter().any(|r| r.op == OutlineOp::Conflict));
    assert!(rem
        .iter()
        .any(|r| r.id == v.outline_node(&n.id).unwrap().head_rev));
}

#[test]
fn changes_since_cursor_catches_late_arriving_offline_edits() {
    let dir = tempdir().unwrap();
    let mut a = make_vault(dir.path(), "Hub");
    let bundle = a.key_bundle().clone();
    let mut b =
        Vault::create_from_bundle(dir.path().join("Offline.vault"), bundle, "test-pass").unwrap();

    let OutlineMutationOutcome::Saved { node: root, .. } = a
        .add_outline_node(
            None,
            "Log",
            OutlineStatus::Info,
            "Owner",
            vec![],
            None,
            None,
        )
        .unwrap()
    else {
        panic!();
    };
    sync_pair(&mut a, &mut b);

    // Agent B makes an edit offline with an earlier timestamp
    let _ = b
        .add_outline_node(
            Some(&root.id),
            "Offline note",
            OutlineStatus::Open,
            "Agent B",
            vec![],
            None,
            None,
        )
        .unwrap();
    let b_envs = b.pending_envelopes().unwrap();

    // Meanwhile A makes a newer edit and polls changes-since, saving the cursor
    std::thread::sleep(std::time::Duration::from_millis(5));
    let _ = a
        .add_outline_node(
            Some(&root.id),
            "Online note",
            OutlineStatus::Open,
            "Agent A",
            vec![],
            None,
            None,
        )
        .unwrap();
    let poll1 = a.outline_changes_since(None, None).unwrap();
    assert_eq!(poll1.changes.len(), 2);
    let saved_cursor = poll1.cursor;

    // Now B's earlier offline edit arrives at A
    a.apply_remote(&b_envs).unwrap();
    let poll2 = a.outline_changes_since(None, Some(saved_cursor)).unwrap();
    assert_eq!(poll2.changes.len(), 1);
    assert_eq!(poll2.changes[0].new_text.as_deref(), Some("Offline note"));
    assert!(poll2.cursor > saved_cursor);
}

#[test]
fn orphan_and_cycle_safe_tree_and_archive_branch() {
    let dir = tempdir().unwrap();
    let mut v = make_vault(dir.path(), "Archive");

    let OutlineMutationOutcome::Saved { node: root, .. } = v
        .add_outline_node(
            None,
            "Release Checklist",
            OutlineStatus::Info,
            "Owner",
            vec![],
            None,
            None,
        )
        .unwrap()
    else {
        panic!();
    };
    let OutlineMutationOutcome::Saved { node: c1, .. } = v
        .add_outline_node(
            Some(&root.id),
            "Run unit tests",
            OutlineStatus::Done,
            "Agent A",
            vec![],
            None,
            None,
        )
        .unwrap()
    else {
        panic!();
    };
    let _ = v
        .add_outline_node(
            Some(&c1.id),
            "Check clippy",
            OutlineStatus::Done,
            "Agent A",
            vec![],
            None,
            None,
        )
        .unwrap();

    // Archive the branch
    let arch = v
        .archive_outline_branch(&root.id, Some("Release Archive"), "Owner")
        .unwrap();
    assert_eq!(arch.page.display_name, "Release Archive");
    assert!(arch.page.body_md.contains("# Release Checklist"));
    assert!(arch.page.body_md.contains("- [done] Run unit tests"));
    assert!(arch.page.body_md.contains("  - [done] Check clippy"));
    assert_eq!(arch.archived_node_ids.len(), 3);
    assert_eq!(arch.rev.op, OutlineOp::Archive);
    for id in &arch.archived_node_ids {
        assert!(v.outline_node(id).unwrap().deleted);
    }
    assert!(v.page_by_name("Release Archive").is_some());

    // Orphan + cycle safety in build_outline_tree
    let n1 = OutlineNode {
        id: "node_1".into(),
        outline_id: "node_root".into(),
        parent_id: Some("node_missing".into()),
        order_key: "V".into(),
        text: "Orphan".into(),
        status: OutlineStatus::Open,
        author: "A".into(),
        modified_by: "A".into(),
        created_at: 1,
        modified_at: 1,
        deleted: false,
        head_rev: "rev_1".into(),
        links: vec![],
        device_id: "d".into(),
    };
    let cyc_a = OutlineNode {
        id: "node_a".into(),
        outline_id: "node_root".into(),
        parent_id: Some("node_b".into()),
        order_key: "W".into(),
        text: "Cycle A".into(),
        ..n1.clone()
    };
    let cyc_b = OutlineNode {
        id: "node_b".into(),
        outline_id: "node_root".into(),
        parent_id: Some("node_a".into()),
        order_key: "X".into(),
        text: "Cycle B".into(),
        ..n1.clone()
    };
    let tree = build_outline_tree(&[&n1, &cyc_a, &cyc_b], None, false);
    assert!(tree.roots.is_empty());
    // Orphan and cycle members are all surfaced in recovered without dropping data
    fn count_tree(nodes: &[rvaultwiki_core::outline::OutlineTreeNode]) -> usize {
        nodes.iter().map(|n| 1 + count_tree(&n.children)).sum()
    }
    assert_eq!(count_tree(&tree.recovered), 3);
}

#[test]
fn newer_outline_version_blocks_writes() {
    let dir = tempdir().unwrap();
    let mut v = make_vault(dir.path(), "Future");
    let mut future_meta = v.meta().clone();
    future_meta.outline_version = Some(OUTLINE_FORMAT_VERSION + 1);
    future_meta.updated_at = rvaultwiki_core::now_ms() + 10;
    // Apply as a remote meta envelope so we test the exact upgrade-required path.
    let key = v.export_data_key();
    let sk = rvaultwiki_core::crypto::SecretKey::from_bytes(&key).unwrap();
    let plain = serde_json::to_vec(&RecordPayload::Meta(future_meta)).unwrap();
    let ct = rvaultwiki_core::crypto::encrypt(
        &sk,
        &plain,
        &rvaultwiki_core::crypto::record_aad(v.vault_id(), META_RECORD_ID),
    )
    .unwrap();
    let env = Envelope {
        record_id: META_RECORD_ID.into(),
        device_id: "future-device".into(),
        updated_at: rvaultwiki_core::now_ms() + 100,
        deleted: false,
        ciphertext: rvaultwiki_core::crypto::b64(&ct),
    };
    v.apply_remote(&[env]).unwrap();
    let err = v
        .add_outline_node(
            None,
            "Blocked",
            OutlineStatus::Open,
            "Owner",
            vec![],
            None,
            None,
        )
        .unwrap_err();
    assert!(err.to_string().contains("upgrade"), "got: {err}");
}

fn saved_node(out: OutlineMutationOutcome) -> OutlineNode {
    match out {
        OutlineMutationOutcome::Saved { node, .. } => node,
        other => panic!("expected Saved, got {other:?}"),
    }
}

fn child_texts(v: &Vault, parent: &str) -> Vec<String> {
    let mut kids: Vec<&OutlineNode> = v
        .outline_nodes()
        .filter(|n| !n.deleted && n.parent_id.as_deref() == Some(parent))
        .collect();
    kids.sort_by(|a, b| rvaultwiki_core::outline::cmp_outline_siblings(a, b));
    kids.into_iter().map(|n| n.text.clone()).collect()
}

#[test]
fn outdent_places_item_right_after_its_old_parent() {
    let dir = tempdir().unwrap();
    let mut v = make_vault(dir.path(), "Outdent");
    let root = saved_node(
        v.add_outline_node(
            None,
            "Outline",
            OutlineStatus::Info,
            "Owner",
            vec![],
            None,
            None,
        )
        .unwrap(),
    );
    let mut sections = Vec::new();
    for name in ["Today", "Todo", "Issues", "Commands"] {
        sections.push(saved_node(
            v.add_outline_node(
                Some(&root.id),
                name,
                OutlineStatus::Info,
                "Owner",
                vec![],
                None,
                None,
            )
            .unwrap(),
        ));
    }
    let todo = sections[1].clone();
    let mut items = Vec::new();
    for name in ["A", "B", "Parent", "D"] {
        items.push(saved_node(
            v.add_outline_node(
                Some(&todo.id),
                name,
                OutlineStatus::Open,
                "Owner",
                vec![],
                None,
                None,
            )
            .unwrap(),
        ));
    }
    let parent = items[2].clone();
    let nested = saved_node(
        v.add_outline_node(
            Some(&parent.id),
            "Nested",
            OutlineStatus::Open,
            "Owner",
            vec![],
            None,
            None,
        )
        .unwrap(),
    );
    // Outdent: new parent is the grandparent, placed right after the old parent.
    let moved = saved_node(
        v.move_outline_node(
            &nested.id,
            &todo.id,
            None,
            Some(&parent.id),
            "Owner",
            Some(&nested.head_rev),
        )
        .unwrap(),
    );
    assert_eq!(moved.parent_id.as_deref(), Some(todo.id.as_str()));
    assert_eq!(
        child_texts(&v, &todo.id),
        vec!["A", "B", "Parent", "Nested", "D"]
    );
    assert_eq!(
        child_texts(&v, &root.id),
        vec!["Today", "Todo", "Issues", "Commands"]
    );
}

#[test]
fn drop_before_after_and_child_land_where_indicated() {
    let dir = tempdir().unwrap();
    let mut v = make_vault(dir.path(), "Drop");
    let root = saved_node(
        v.add_outline_node(
            None,
            "Outline",
            OutlineStatus::Info,
            "Owner",
            vec![],
            None,
            None,
        )
        .unwrap(),
    );
    let todo = saved_node(
        v.add_outline_node(
            Some(&root.id),
            "Todo",
            OutlineStatus::Info,
            "Owner",
            vec![],
            None,
            None,
        )
        .unwrap(),
    );
    let commands = saved_node(
        v.add_outline_node(
            Some(&root.id),
            "Commands",
            OutlineStatus::Info,
            "Owner",
            vec![],
            None,
            None,
        )
        .unwrap(),
    );
    let a = saved_node(
        v.add_outline_node(
            Some(&todo.id),
            "A",
            OutlineStatus::Open,
            "Owner",
            vec![],
            None,
            None,
        )
        .unwrap(),
    );
    let b = saved_node(
        v.add_outline_node(
            Some(&todo.id),
            "B",
            OutlineStatus::Open,
            "Owner",
            vec![],
            None,
            None,
        )
        .unwrap(),
    );
    let c = saved_node(
        v.add_outline_node(
            Some(&commands.id),
            "C",
            OutlineStatus::Open,
            "Owner",
            vec![],
            None,
            None,
        )
        .unwrap(),
    );
    // Drop C before A (across sections).
    let c = saved_node(
        v.move_outline_node(
            &c.id,
            &todo.id,
            Some(&a.id),
            None,
            "Owner",
            Some(&c.head_rev),
        )
        .unwrap(),
    );
    assert_eq!(c.parent_id.as_deref(), Some(todo.id.as_str()));
    assert_eq!(child_texts(&v, &todo.id), vec!["C", "A", "B"]);
    // Drop C after B.
    let c = saved_node(
        v.move_outline_node(
            &c.id,
            &todo.id,
            None,
            Some(&b.id),
            "Owner",
            Some(&c.head_rev),
        )
        .unwrap(),
    );
    assert_eq!(child_texts(&v, &todo.id), vec!["A", "B", "C"]);
    // Drop C as a child of A.
    let c = saved_node(
        v.move_outline_node(&c.id, &a.id, None, None, "Owner", Some(&c.head_rev))
            .unwrap(),
    );
    assert_eq!(c.parent_id.as_deref(), Some(a.id.as_str()));
    assert_eq!(child_texts(&v, &todo.id), vec!["A", "B"]);
    assert_eq!(child_texts(&v, &a.id), vec!["C"]);
    // A node cannot be dropped into its own subtree.
    assert!(v
        .move_outline_node(&a.id, &c.id, None, None, "Owner", None)
        .is_err());
}

#[test]
fn set_links_records_revision_and_checks_expect_rev() {
    let dir = tempdir().unwrap();
    let mut v = make_vault(dir.path(), "Links");
    let root = saved_node(
        v.add_outline_node(
            None,
            "Outline",
            OutlineStatus::Info,
            "Owner",
            vec![],
            None,
            None,
        )
        .unwrap(),
    );
    let item = saved_node(
        v.add_outline_node(
            Some(&root.id),
            "Item",
            OutlineStatus::Open,
            "Owner",
            vec![],
            None,
            None,
        )
        .unwrap(),
    );
    let links = vec![OutlineLink {
        label: "Docs".into(),
        target: "https://example.com".into(),
    }];
    let saved = saved_node(
        v.set_outline_links(
            &item.id,
            None,
            links.clone(),
            "Agent A",
            Some(&item.head_rev),
        )
        .unwrap(),
    );
    assert_eq!(saved.links, links);
    assert_eq!(saved.text, "Item");
    let stale = v
        .set_outline_links(&item.id, None, vec![], "Agent A", Some(&item.head_rev))
        .unwrap();
    assert!(matches!(stale, OutlineMutationOutcome::Conflict { .. }));
    let revs = v
        .outline_timeline(&OutlineTimelineFilter {
            node_id: Some(item.id.clone()),
            ..Default::default()
        })
        .unwrap();
    assert!(revs.iter().any(|r| r.op == OutlineOp::Edit
        && r.new_links.as_ref() == Some(&links)
        && r.prev_links.as_ref() == Some(&vec![])));
}
