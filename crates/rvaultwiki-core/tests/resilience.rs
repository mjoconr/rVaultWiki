//! Data-loss resilience: one damaged or unknown record never locks the user out
//! of the vault, and saving an open draft never overwrites an edit made
//! elsewhere in the meantime.

use rvaultwiki_core::crypto::{self, KdfParams, SecretKey};
use rvaultwiki_core::sync::Envelope;
use rvaultwiki_core::vault::{PageEdit, PageSaveOutcome};
use rvaultwiki_core::{Error, Vault};

const PW: &str = "pw for resilience tests";

fn new_vault(dir: &tempfile::TempDir, name: &str) -> (std::path::PathBuf, Vault) {
    let path = dir.path().join(format!("{name}.vault"));
    let v = Vault::create_with_kdf(&path, name, PW, KdfParams::insecure_for_tests()).unwrap();
    (path, v)
}

fn insert_row(path: &std::path::Path, id: &str, ct: &[u8], dirty: bool) {
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.execute(
        "INSERT INTO records (record_id, updated_at, device_id, deleted, ciphertext, base, dirty)
         VALUES (?1, 1, 'other-device', 0, ?2, NULL, ?3)",
        rusqlite::params![id, ct, i64::from(dirty)],
    )
    .unwrap();
}

/// A record of a kind this version does not know, sealed with the vault key.
fn future_record(v: &Vault, id: &str) -> Vec<u8> {
    let key = SecretKey::from_bytes(&v.export_data_key()).unwrap();
    let json = br#"{"kind":"calendar_event","data":{"title":"x","at":1}}"#;
    crypto::encrypt(&key, json, &crypto::record_aad(v.vault_id(), id)).unwrap()
}

#[test]
fn a_damaged_record_is_skipped_not_fatal_and_never_pushed() {
    let dir = tempfile::tempdir().unwrap();
    let (path, mut v) = new_vault(&dir, "damaged");
    let keep = v.create_page("Keep", "still here").unwrap();
    drop(v);
    let bad_id = uuid::Uuid::new_v4().to_string();
    insert_row(&path, &bad_id, &[42u8; 80], true);

    let v = Vault::open(&path, PW).expect("one bad row must not block opening");
    assert_eq!(v.page(keep.id).unwrap().body_md, "still here");
    let bad = v.unreadable_records();
    assert_eq!(bad.len(), 1);
    assert_eq!(bad[0].record_id, bad_id);
    assert!(!bad[0].unknown_kind);
    // A locally damaged row must not be pushed to (and poison) other devices.
    assert!(v
        .pending_envelopes()
        .unwrap()
        .iter()
        .all(|e| e.record_id != bad_id));
}

#[test]
fn a_record_from_a_newer_app_version_is_kept_but_does_not_break_opening() {
    let dir = tempfile::tempdir().unwrap();
    let (path, mut v) = new_vault(&dir, "future");
    let keep = v.create_page("Keep", "body").unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    let ct = future_record(&v, &id);
    drop(v);
    insert_row(&path, &id, &ct, false);
    let v = Vault::open(&path, PW).unwrap();
    assert!(v.page(keep.id).is_some());
    let u = v.unreadable_records();
    assert_eq!(u.len(), 1);
    assert!(u[0].unknown_kind);
    assert!(u[0].reason.contains("calendar_event"));
}

#[test]
fn sync_stores_newer_record_kinds_instead_of_rejecting_them() {
    let dir = tempfile::tempdir().unwrap();
    let (path, mut v) = new_vault(&dir, "future-sync");
    let id = uuid::Uuid::new_v4().to_string();
    let env = Envelope {
        record_id: id.clone(),
        device_id: "newer-device".into(),
        updated_at: 5,
        deleted: false,
        ciphertext: crypto::b64(&future_record(&v, &id)),
    };
    let rep = v.apply_remote(&[env]).unwrap();
    assert_eq!(
        (rep.applied, rep.rejected, rep.first_rejected),
        (1, 0, None)
    );
    assert!(v
        .unreadable_records()
        .iter()
        .any(|u| u.record_id == id && u.unknown_kind));
    drop(v);
    let v = Vault::open(&path, PW).unwrap();
    assert!(v.unreadable_records().iter().any(|u| u.record_id == id));
}

#[test]
fn first_rejected_points_at_the_first_bad_envelope() {
    let dir = tempfile::tempdir().unwrap();
    let (_, mut v) = new_vault(&dir, "first-rejected");
    let garbage = |n: u8| Envelope {
        record_id: uuid::Uuid::new_v4().to_string(),
        device_id: "x".into(),
        updated_at: 1,
        deleted: false,
        ciphertext: crypto::b64(&[n; 64]),
    };
    let id = uuid::Uuid::new_v4().to_string();
    let good = Envelope {
        record_id: id.clone(),
        device_id: "newer-device".into(),
        updated_at: 5,
        deleted: false,
        ciphertext: crypto::b64(&future_record(&v, &id)),
    };
    let rep = v.apply_remote(&[good, garbage(1), garbage(2)]).unwrap();
    assert_eq!((rep.rejected, rep.first_rejected), (2, Some(1)));
}

#[test]
fn a_wrong_quick_unlock_key_never_opens_the_vault_empty() {
    let dir = tempfile::tempdir().unwrap();
    let (path, mut v) = new_vault(&dir, "wrong-key");
    v.create_page("Secret Plans", "x").unwrap();
    drop(v);
    let err = Vault::open_with_key(&path, &[7u8; 32]).unwrap_err();
    assert!(matches!(err, Error::WrongPassword), "{err:?}");
}

fn edit(id: uuid::Uuid, title: &str, body: &str) -> PageEdit {
    PageEdit {
        id,
        display_name: title.into(),
        body_md: body.into(),
        aliases: vec![],
        categories: vec![],
    }
}

#[test]
fn saving_a_draft_with_the_current_revision_saves_it() {
    let dir = tempfile::tempdir().unwrap();
    let (_, mut v) = new_vault(&dir, "rev-ok");
    let p = v.create_page("Notes", "v1").unwrap();
    let rev = p.content_rev();
    match v
        .save_page_edit(edit(p.id, "Notes", "v2"), Some(&rev))
        .unwrap()
    {
        PageSaveOutcome::Saved(saved) => {
            assert_eq!(saved.body_md, "v2");
            assert_ne!(saved.content_rev(), rev);
        }
        other => panic!("expected Saved, got {other:?}"),
    }
    // Link preferences etc. don't change the content revision.
    let before = v.page(p.id).unwrap().content_rev();
    v.set_page_no_autolink(p.id, true).unwrap();
    assert_eq!(v.page(p.id).unwrap().content_rev(), before);
}

#[test]
fn a_draft_never_overwrites_an_edit_made_elsewhere() {
    let dir = tempfile::tempdir().unwrap();
    let (_, mut v) = new_vault(&dir, "rev-conflict");
    let p = v.create_page("Notes", "v1").unwrap();
    let loaded_rev = p.content_rev();
    // Meanwhile another device's edit arrives (e.g. via live sync).
    v.update_page_body(p.id, "remote edit").unwrap();
    let pages_before = v.page_count();
    match v
        .save_page_edit(edit(p.id, "Notes", "my draft"), Some(&loaded_rev))
        .unwrap()
    {
        PageSaveOutcome::ConflictCopy { original, copy } => {
            assert_eq!(original.unwrap().body_md, "remote edit");
            assert_eq!(copy.body_md, "my draft");
            assert_eq!(copy.conflict_of, Some(p.id));
            assert!(copy.display_name.starts_with("Notes (Conflict "));
        }
        other => panic!("expected ConflictCopy, got {other:?}"),
    }
    assert_eq!(v.page(p.id).unwrap().body_md, "remote edit");
    assert_eq!(v.page_count(), pages_before + 1);

    // A second stale save gets its own, uniquely named copy.
    match v
        .save_page_edit(edit(p.id, "Notes", "another draft"), Some(&loaded_rev))
        .unwrap()
    {
        PageSaveOutcome::ConflictCopy { copy, .. } => assert_ne!(copy.body_md, "my draft"),
        other => panic!("expected ConflictCopy, got {other:?}"),
    }
}

#[test]
fn a_stale_draft_that_already_matches_is_not_copied() {
    let dir = tempfile::tempdir().unwrap();
    let (_, mut v) = new_vault(&dir, "rev-same");
    let p = v.create_page("Notes", "v1").unwrap();
    let rev = p.content_rev();
    v.update_page_body(p.id, "same text").unwrap();
    let n = v.page_count();
    assert!(matches!(
        v.save_page_edit(edit(p.id, " Notes ", "same text"), Some(&rev))
            .unwrap(),
        PageSaveOutcome::Saved(_)
    ));
    assert_eq!(v.page_count(), n);
}

#[test]
fn a_draft_of_a_page_deleted_elsewhere_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let (_, mut v) = new_vault(&dir, "rev-deleted");
    let p = v.create_page("Gone", "v1").unwrap();
    let rev = p.content_rev();
    v.delete_page(p.id).unwrap();
    match v
        .save_page_edit(edit(p.id, "Gone", "draft text"), Some(&rev))
        .unwrap()
    {
        PageSaveOutcome::ConflictCopy { original, copy } => {
            assert!(original.is_none());
            assert_eq!(copy.body_md, "draft text");
            assert!(v.page(copy.id).is_some());
        }
        other => panic!("expected ConflictCopy, got {other:?}"),
    }
    // Without an expected revision a missing page is still an error.
    assert!(v.save_page_edit(edit(p.id, "Gone", "x"), None).is_err());
}

#[test]
fn an_invalid_title_fails_without_touching_the_stored_page() {
    let dir = tempfile::tempdir().unwrap();
    let (_, mut v) = new_vault(&dir, "rev-title");
    v.create_page("Taken", "").unwrap();
    let p = v.create_page("Mine", "v1").unwrap();
    let rev = p.content_rev();
    assert!(v
        .save_page_edit(edit(p.id, "Taken", "v2"), Some(&rev))
        .is_err());
    assert_eq!(v.page(p.id).unwrap().body_md, "v1");
}
