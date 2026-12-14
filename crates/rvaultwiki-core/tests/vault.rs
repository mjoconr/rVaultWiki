//! Vault behaviour: pages, secrets, attachments, tabs, backups, passwords.

use rvaultwiki_core::crypto::KdfParams;
use rvaultwiki_core::model::*;
use rvaultwiki_core::{Error, Vault};

const PW: &str = "correct horse battery";

fn new_vault(dir: &std::path::Path, name: &str) -> Vault {
    Vault::create_with_kdf(
        dir.join(format!("{name}.vault")),
        name,
        PW,
        KdfParams::insecure_for_tests(),
    )
    .unwrap()
}

#[test]
fn deleting_the_home_page_falls_back_to_an_existing_page() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = new_vault(dir.path(), "Home Fallback");
    let a = v.create_page("Alpha", "a").unwrap();
    let b = v.create_page("Beta", "b").unwrap();
    v.set_default_page(Some(a.id)).unwrap();
    v.delete_page(a.id).unwrap();
    // what the app does after every delete: must not invent a new page
    let home = v.ensure_default_page().unwrap();
    assert_eq!(home, b.id);
    assert_eq!(v.page_count(), 1);
    assert_eq!(v.default_page_id(), Some(b.id));
}

#[test]
fn create_open_and_default_page() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = new_vault(dir.path(), "Work Notes");
    assert_eq!(v.meta().vault_name, "Work Notes");
    assert_eq!(v.default_page_id(), None);
    let idx = v.ensure_default_page().unwrap();
    assert_eq!(v.page(idx).unwrap().display_name, "Index");
    assert_eq!(v.ensure_default_page().unwrap(), idx, "idempotent");
    let path = v.path().to_path_buf();
    let vid = v.vault_id().to_string();
    v.lock();

    assert!(matches!(
        Vault::open(&path, "nope"),
        Err(Error::WrongPassword)
    ));
    let v = Vault::open(&path, PW).unwrap();
    assert_eq!(v.vault_id(), vid);
    assert_eq!(v.default_page_id(), Some(idx));
    assert_eq!(v.meta().default_page_id, Some(idx));
    assert_eq!(Vault::peek_vault_id(&path).unwrap(), vid);
    assert!(
        Vault::create_with_kdf(&path, "x", PW, KdfParams::insecure_for_tests()).is_err(),
        "never overwrites"
    );
    assert!(Vault::create_with_kdf(
        dir.path().join("y.vault"),
        "y",
        "abc",
        KdfParams::insecure_for_tests()
    )
    .is_err());
}

#[test]
fn pages_crud_unique_names_and_lookup() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = new_vault(dir.path(), "w");
    let a = v.create_page("Home Server", "runs Proxmox").unwrap();
    assert_eq!(a.key, "home server");
    assert!(matches!(
        v.create_page("home   SERVER", ""),
        Err(Error::AlreadyExists(_))
    ));
    assert!(v.create_page("  ", "").is_err());
    assert!(v.create_page("secret:abc", "").is_err());
    let mut b = v.create_page("Proxmox", "hypervisor").unwrap();
    b.aliases = vec!["PVE".into(), " ".into()];
    b.categories = vec!["infra".into()];
    let b = v.save_page(b).unwrap();
    assert_eq!(b.aliases, vec!["PVE"]);
    assert_eq!(v.page_by_name("pve").unwrap().id, b.id);
    assert_eq!(v.page_by_name("PROXMOX").unwrap().id, b.id);
    assert!(v.page_by_name("nothing").is_none());

    // rename to a clashing name is refused
    let mut clash = b.clone();
    clash.display_name = "Home Server".into();
    assert!(v.save_page(clash).is_err());

    let before = v.page(a.id).unwrap().modified_at;
    std::thread::sleep(std::time::Duration::from_millis(3));
    let a2 = v.update_page_body(a.id, "runs Proxmox VE").unwrap();
    assert!(a2.modified_at > before);
    assert_eq!(a2.created_at, a.created_at);

    let names: Vec<String> = v.list_pages().into_iter().map(|p| p.display_name).collect();
    assert_eq!(names, vec!["Home Server", "Proxmox"]);
    assert_eq!(v.recent_pages(1)[0].id, a.id);

    // links + backlinks
    let links = v.find_links("Home Server uses pve", None);
    assert_eq!(links.len(), 2);
    assert_eq!(v.backlinks_for(b.id).len(), 1);

    // search never sees deleted pages
    assert_eq!(v.search("proxmox", 10).len(), 2);
    v.delete_page(a.id).unwrap();
    assert_eq!(v.search("proxmox", 10).len(), 1);
    assert!(v.delete_page(a.id).is_err());
    let path = v.path().to_path_buf();
    drop(v);
    let v = Vault::open(&path, PW).unwrap();
    assert_eq!(v.page_count(), 1);
    assert_eq!(v.page(b.id).unwrap().aliases, vec!["PVE"]);
}

#[test]
fn secrets_drawer_and_extraction() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = new_vault(dir.path(), "s");
    let p = v
        .create_page(
            "API Keys",
            "OpenAI: sk-proj-abcdefghijklmnopqrstuvwx1234\nDB_PASSWORD=Tr0ub4dor&3\n",
        )
        .unwrap();
    let cands = v.detect_secrets(p.id).unwrap();
    assert_eq!(cands.len(), 2);
    let s = v
        .extract_secret_from_page(p.id, &cands[0], "OpenAI key")
        .unwrap();
    assert_eq!(s.value.as_str(), "sk-proj-abcdefghijklmnopqrstuvwx1234");
    let body = v.page(p.id).unwrap().body_md.clone();
    assert!(body.contains(&format!("[[secret:{}|OpenAI key]]", s.id)));
    assert!(!body.contains("sk-proj"));
    // second candidate offsets moved: stale candidate refused, fresh scan works
    assert!(v.extract_secret_from_page(p.id, &cands[1], "db").is_err());
    let all = v.extract_all_secrets(p.id).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].kind, SecretKind::Password);
    assert!(v.detect_secrets(p.id).unwrap().is_empty());
    assert_eq!(v.secrets_for(p.id).len(), 2);

    // search never returns secret values
    assert!(v.search("Tr0ub4dor", 10).is_empty());
    assert!(v.search("abcdefghijklmnop", 10).is_empty());
    assert_eq!(v.search("OpenAI", 10).len(), 1);

    // manual add / edit / delete
    let m = v
        .add_secret(
            p.id,
            "Wi-Fi",
            SecretKind::Password,
            "hunter2-wifi",
            "guest network",
        )
        .unwrap();
    let mut m2 = m.clone();
    m2.value = zeroize::Zeroizing::new("new-wifi-pass".into());
    m2.label = "Wi-Fi [home]".into();
    let m2 = v.update_secret(m2).unwrap();
    assert_eq!(m2.label, "Wi-Fi home");
    assert_eq!(v.secret(m.id).unwrap().value.as_str(), "new-wifi-pass");
    v.delete_secret(m.id).unwrap();
    assert!(v.secret(m.id).is_none());
    assert!(v
        .add_secret(uuid::Uuid::new_v4(), "x", SecretKind::ApiKey, "y", "")
        .is_err());

    // deleting a page deletes its secrets
    let path = v.path().to_path_buf();
    drop(v);
    let mut v = Vault::open(&path, PW).unwrap();
    assert_eq!(v.secret_count(), 2);
    v.delete_page(p.id).unwrap();
    assert_eq!(v.secret_count(), 0);
}

#[test]
fn attachments_round_trip_and_limits() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = new_vault(dir.path(), "a");
    let p = v.create_page("Docs", "").unwrap();
    let info = v
        .add_attachment(
            p.id,
            "manual.pdf",
            "application/pdf",
            b"%PDF-1.4 fake".to_vec(),
        )
        .unwrap();
    assert_eq!(info.size, 13);
    assert!(v
        .add_attachment(
            p.id,
            "big.bin",
            "application/octet-stream",
            vec![0; MAX_ATTACHMENT_BYTES + 1]
        )
        .is_err());
    let path = v.path().to_path_buf();
    drop(v);
    let mut v = Vault::open(&path, PW).unwrap();
    assert_eq!(v.attachments_for(p.id).len(), 1);
    assert_eq!(v.attachment(info.id).unwrap().data, b"%PDF-1.4 fake");
    v.delete_attachment(info.id).unwrap();
    assert!(v.attachments_for(p.id).is_empty());
}

#[test]
fn open_tabs_are_remembered_per_vault() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = new_vault(dir.path(), "t");
    let a = v.create_page("A", "").unwrap();
    let b = v.create_page("B", "").unwrap();
    let c = v.create_page("C", "").unwrap();
    assert_eq!(v.ui_state().unwrap(), UiState::default());
    v.set_ui_state(&UiState {
        open_tab_page_ids: vec![a.id, b.id, c.id, b.id, uuid::Uuid::new_v4()],
        active_tab_page_id: Some(b.id),
        auto_lock_minutes: 0,
        auto_sync: true,
        ..Default::default()
    })
    .unwrap();
    let path = v.path().to_path_buf();
    drop(v);
    let mut v = Vault::open(&path, PW).unwrap();
    let ui = v.ui_state().unwrap();
    assert_eq!(
        ui.open_tab_page_ids,
        vec![a.id, b.id, c.id],
        "deduped, unknown ids dropped"
    );
    assert_eq!(ui.active_tab_page_id, Some(b.id));
    assert_eq!(ui.auto_lock_minutes, 1, "clamped");
    assert!(ui.auto_sync);
    v.delete_page(b.id).unwrap();
    let ui = v.ui_state().unwrap();
    assert_eq!(ui.open_tab_page_ids, vec![a.id, c.id]);
    assert_eq!(ui.active_tab_page_id, Some(a.id));
}

#[test]
fn import_batch_renames_clashes_and_keeps_dates() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = new_vault(dir.path(), "i");
    v.create_page("Index", "").unwrap();
    let mut p1 = Page::new("Index", "imported index");
    p1.created_at = 1_000;
    p1.modified_at = 2_000;
    let p2 = Page::new("Index", "another");
    let att = Attachment::new(p2.id, "x.png", "image/png", vec![1, 2, 3]);
    let sec = PageSecret::new(p1.id, "k", SecretKind::ApiKey, "v");
    assert_eq!(
        v.import_batch(vec![p1.clone(), p2.clone()], vec![sec], vec![att])
            .unwrap(),
        2
    );
    assert_eq!(v.page(p1.id).unwrap().display_name, "Index (2)");
    assert_eq!(v.page(p2.id).unwrap().display_name, "Index (3)");
    assert_eq!(v.page(p1.id).unwrap().modified_at, 2_000);
    assert_eq!(v.page(p1.id).unwrap().created_at, 1_000);
    let st = v.stats();
    assert_eq!((st.pages, st.secrets, st.attachments), (3, 1, 1));
}

#[test]
fn change_password_and_backup() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = new_vault(dir.path(), "b");
    v.create_page("Note", "hello").unwrap();
    assert!(matches!(
        v.change_password("wrong", "new password 1"),
        Err(Error::WrongPassword)
    ));
    v.change_password(PW, "new password 1").unwrap();
    let backup = dir.path().join("backup.vault");
    v.backup_to(&backup).unwrap();
    assert!(v.backup_to(&backup).is_err(), "never overwrites");
    let path = v.path().to_path_buf();
    drop(v);
    assert!(Vault::open(&path, PW).is_err());
    assert_eq!(
        Vault::open(&path, "new password 1").unwrap().page_count(),
        1
    );
    let b = Vault::open(&backup, "new password 1").unwrap();
    assert_eq!(b.page_by_name("note").unwrap().body_md, "hello");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&backup).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}

#[test]
fn quick_unlock_key_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = new_vault(dir.path(), "q");
    v.create_page("P", "x").unwrap();
    let key = v.export_data_key();
    let path = v.path().to_path_buf();
    drop(v);
    assert_eq!(Vault::open_with_key(&path, &key).unwrap().page_count(), 1);
    assert!(matches!(
        Vault::open_with_key(&path, &[7u8; 32]),
        Err(Error::WrongPassword)
    ));
    assert!(Vault::open_with_key(&path, &[7u8; 5]).is_err());
}

#[test]
fn autolink_opt_outs_persist_and_drive_the_matcher() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("al.vault");
    let (write_id, notes_id) = {
        let mut v = new_vault(dir.path(), "al");
        let write = v.create_page("Write", "").unwrap();
        let notes = v
            .create_page("Notes", "Write the notes. Also [[Write]].")
            .unwrap();
        // Default: bare words auto-link.
        let links = v.find_links(&notes.body_md, Some(notes.id));
        assert_eq!(links.iter().filter(|l| !l.explicit).count(), 1);
        let text = "Please write it down";
        assert_eq!(v.find_links(text, None).len(), 1);

        // Per-page unlink: only that page stops auto-linking the word.
        v.unlink_word_on_page(notes.id, "  WRITE ").unwrap();
        v.unlink_word_on_page(notes.id, "write").unwrap();
        assert_eq!(v.page(notes.id).unwrap().unlinked_words, vec!["write"]);
        assert!(v.find_links(text, Some(notes.id)).is_empty());
        assert_eq!(v.find_links(text, None).len(), 1);
        assert!(v.unlink_word_on_page(notes.id, "   ").is_err());

        // Per-target opt-out: nothing auto-links to it, explicit links still resolve.
        v.set_page_no_autolink(write.id, true).unwrap();
        assert!(v.find_links(text, None).is_empty());
        let explicit = v.find_links("see [[write]]", None);
        assert_eq!(explicit.len(), 1);
        assert_eq!(explicit[0].page_id, Some(write.id));
        assert!(v
            .list_pages()
            .iter()
            .any(|p| p.id == write.id && p.no_autolink));
        assert!(v.backlinks_for(write.id).iter().any(|p| p.id == notes.id));
        (write.id, notes.id)
    };
    // Survives a reopen.
    let mut v = Vault::open(&path, PW).unwrap();
    assert!(v.page(write_id).unwrap().no_autolink);
    assert_eq!(v.page(notes_id).unwrap().unlinked_words, vec!["write"]);
    v.relink_word_on_page(notes_id, "WRITE").unwrap();
    v.set_page_no_autolink(write_id, false).unwrap();
    assert_eq!(v.find_links("write", Some(notes_id)).len(), 1);
}

#[test]
fn dismissed_secrets_store_only_fingerprints() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = new_vault(dir.path(), "dismiss");
    let p = v
        .create_page(
            "Lab",
            "Example Lab\nlab@example.com\npassword: fake-pass-1234\ntoken=abcd9876zz",
        )
        .unwrap();
    let cands = v.detect_secrets(p.id).unwrap();
    assert_eq!(cands.len(), 2);
    assert_eq!(v.stats().pages_with_detected_secrets, 1);
    assert!(v.dismiss_secret_on_page(p.id, "not-a-hash").is_err());
    let page = v
        .dismiss_secret_on_page(p.id, &cands[0].fingerprint)
        .unwrap();
    v.dismiss_secret_on_page(p.id, &cands[0].fingerprint)
        .unwrap();
    assert_eq!(page.dismissed_secrets, vec![cands[0].fingerprint.clone()]);
    assert!(!page.dismissed_secrets[0].contains("fake-pass"));
    let left = v.detect_secrets(p.id).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].fingerprint, cands[1].fingerprint);
    v.dismiss_secret_on_page(p.id, &cands[1].fingerprint)
        .unwrap();
    assert_eq!(v.stats().pages_with_detected_secrets, 0);
    // Undoing one dismissal brings back only that value.
    let back = v
        .undismiss_secret_on_page(p.id, &cands[0].fingerprint)
        .unwrap();
    assert_eq!(back.dismissed_secrets, vec![cands[1].fingerprint.clone()]);
    let left = v.detect_secrets(p.id).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].fingerprint, cands[0].fingerprint);
    assert!(v.undismiss_secret_on_page(p.id, "not-a-hash").is_err());
    v.dismiss_secret_on_page(p.id, &cands[0].fingerprint)
        .unwrap();
    v.clear_dismissed_secrets(p.id).unwrap();
    assert_eq!(v.detect_secrets(p.id).unwrap().len(), 2);
}

#[test]
fn context_aware_extraction_keeps_surrounding_note_text() {
    use rvaultwiki_core::secrets::SecretMeta;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ctx.vault");
    let (pid, sid) = {
        let mut v = new_vault(dir.path(), "ctx");
        let p = v
            .create_page(
                "Accounts",
                "Example Billing\nbilling@example.com\npassword: fake-pass-1234\n\nSyncTool: admin/fake-pass-9999\n",
            )
            .unwrap();
        let cands = v.detect_secrets(p.id).unwrap();
        assert_eq!(cands.len(), 2);
        assert_eq!(cands[1].suggested_label, "SyncTool");
        assert_eq!(cands[1].suggested_username.as_deref(), Some("admin"));
        // Hand-edited metadata for the first one.
        let meta = SecretMeta {
            label: Some("Example Billing".into()),
            url: Some("https://billing.example.com".into()),
            notes: Some("synthetic".into()),
            ..Default::default()
        };
        // Back-to-front so the first candidate's offsets stay valid.
        let all = {
            let s2 = v.extract_secret_from_page(p.id, &cands[1], "").unwrap();
            assert_eq!(s2.label, "SyncTool");
            assert_eq!(s2.username.as_deref(), Some("admin"));
            s2
        };
        assert_eq!(all.value.as_str(), "fake-pass-9999");
        let s = v.extract_secret_with(p.id, &cands[0], &meta, "").unwrap();
        assert_eq!(s.username.as_deref(), Some("billing@example.com"));
        let body = v.page(p.id).unwrap().body_md.clone();
        assert!(body.starts_with("Example Billing\nbilling@example.com\npassword: [[secret:"));
        assert!(body.contains("SyncTool: admin/[[secret:"));
        assert!(!body.contains("fake-pass"));
        (p.id, s.id)
    };
    let v = Vault::open(&path, PW).unwrap();
    let s = v.secret(sid).unwrap();
    assert_eq!(s.page_id, pid);
    assert_eq!(s.label, "Example Billing");
    assert_eq!(s.username.as_deref(), Some("billing@example.com"));
    assert_eq!(s.url.as_deref(), Some("https://billing.example.com"));
    assert_eq!(s.notes, "synthetic");
    // Metadata is never searchable together with the value.
    assert!(v.search("fake-pass-1234", 10).is_empty());
}

#[test]
fn extract_all_uses_context_suggestions_and_manual_secrets_take_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = new_vault(dir.path(), "all");
    let p = v
        .create_page(
            "Mail",
            "Example Mail\nuser: mail-user\nhttps://mail.example.com\npassword: fake-pass-1234",
        )
        .unwrap();
    let all = v.extract_all_secrets(p.id).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].label, "Example Mail");
    assert_eq!(all[0].username.as_deref(), Some("mail-user"));
    assert_eq!(all[0].url.as_deref(), Some("https://mail.example.com"));
    let m = v
        .add_secret_full(
            p.id,
            "Manual",
            SecretKind::ApiKey,
            "fake-key-0001",
            "n",
            Some(" me@example.com "),
            Some(" "),
        )
        .unwrap();
    assert_eq!(m.username.as_deref(), Some("me@example.com"));
    assert_eq!(m.url, None);
    let mut edited = m.clone();
    edited.username = None;
    edited.url = Some("https://x.example.com".into());
    let e = v.update_secret(edited).unwrap();
    assert_eq!(
        (e.username, e.url.as_deref()),
        (None, Some("https://x.example.com"))
    );
}

#[test]
fn camel_case_settings_persist_and_drive_links_and_backlinks() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cc.vault");
    let target_id;
    {
        let mut v = new_vault(dir.path(), "cc");
        assert!(v.meta().autolink_camelcase, "on by default");
        let links = v.find_links("todo MyNewPage and VivaldiFix", None);
        assert_eq!(links.len(), 2);
        assert!(links.iter().all(|l| l.camel_case && l.page_id.is_none()));

        // Creating the page turns the pending link into a real one (with backlinks).
        let src = v.create_page("Source", "see TargetWikiWord").unwrap();
        let target = v.create_page("TargetWikiWord", "").unwrap();
        target_id = target.id;
        let links = v.find_links("see TargetWikiWord", Some(src.id));
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].page_id, Some(target.id));
        assert!(v.backlinks_for(target.id).iter().any(|p| p.id == src.id));

        // Vault-wide ignore: nowhere auto-linked, explicit [[…]] still works,
        // and backlinks follow.
        v.ignore_autolink_word("targetWikiWord").unwrap();
        v.ignore_autolink_word("MyNewPage").unwrap();
        assert!(v
            .find_links("see TargetWikiWord MyNewPage", None)
            .is_empty());
        assert_eq!(v.find_links("[[TargetWikiWord]]", None).len(), 1);
        assert!(!v.backlinks_for(target.id).iter().any(|p| p.id == src.id));

        // Turning CamelCase linking off.
        v.set_autolink_camelcase(false).unwrap();
        assert!(v.find_links("OtherNewPage", None).is_empty());
        // …but existing page titles still auto-link normally.
        v.unignore_autolink_word("TargetWikiWord").unwrap();
        assert_eq!(v.find_links("TargetWikiWord", None).len(), 1);
        let _ = path;
    }
    let mut v = Vault::open(dir.path().join("cc.vault"), PW).unwrap();
    assert!(!v.meta().autolink_camelcase);
    assert_eq!(v.meta().ignored_autolink_words, vec!["mynewpage"]);
    assert!(v.find_links("OtherNewPage", None).is_empty());
    assert!(v.find_links("MyNewPage", None).is_empty());
    v.set_autolink_camelcase(true).unwrap();
    v.unignore_autolink_word("MYNEWPAGE").unwrap();
    assert_eq!(v.find_links("MyNewPage OtherNewPage", None).len(), 2);
    assert!(v.backlinks_for(target_id).len() == 1);
}

// ---------------------------------------------------------------- invite adoption

mod invite {
    use rvaultwiki_core::invite::{parse_sync_invite, SyncInvite};

    pub const INVITE_VAULT: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";

    pub fn invite(label: &str) -> SyncInvite {
        use base64::Engine as _;
        let json = format!(
            r#"{{"v":1,"url":"https://sync.example.com","vault_id":"{INVITE_VAULT}","token":"invite-token-0123456789","app":"rVaultWiki","label":"{label}"}}"#
        );
        let code = format!(
            "rvault-invite:v1:{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json)
        );
        parse_sync_invite(&code).unwrap()
    }
}

#[test]
fn adopting_an_invite_rehomes_the_whole_vault_and_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = new_vault(dir.path(), "Adopt Me");
    let home = v.ensure_default_page().unwrap();
    let keep = v.create_page("Keep", "kept body").unwrap();
    let gone = v.create_page("Gone", "to delete").unwrap();
    v.add_secret(
        keep.id,
        "Router",
        SecretKind::Password,
        "hunter2-synthetic",
        "",
    )
    .unwrap();
    v.delete_page(gone.id).unwrap();
    let ui = UiState {
        open_tab_page_ids: vec![home, keep.id],
        active_tab_page_id: Some(keep.id),
        auto_lock_minutes: 7,
        auto_sync: true,
        ..Default::default()
    };
    v.set_ui_state(&ui).unwrap();
    let old_id = v.vault_id().to_string();
    let path = v.path().to_path_buf();
    let inv = invite::invite("Brother");

    v.adopt_sync_invite(&inv, PW).unwrap();
    assert_eq!(v.vault_id(), invite::INVITE_VAULT);
    assert_ne!(old_id, invite::INVITE_VAULT);
    let cfg = v.sync_config().unwrap().unwrap();
    assert_eq!(cfg.server_url, "https://sync.example.com");
    assert_eq!(cfg.token, "invite-token-0123456789");
    assert_eq!(v.last_seq().unwrap(), 0);
    // key bundle + every record (live and tombstone) queued for the first push
    let pending = v.pending_envelopes().unwrap();
    assert!(pending.iter().any(|e| e.record_id == KEYRING_RECORD_ID));
    assert!(pending
        .iter()
        .any(|e| e.record_id == gone.id.to_string() && e.deleted));
    assert!(pending
        .iter()
        .any(|e| e.record_id == keep.id.to_string() && !e.deleted));
    assert_eq!(v.ui_state().unwrap(), ui, "ui state re-sealed, not lost");

    // …and the file on disk opens under the new id with the same password.
    v.lock();
    assert_eq!(Vault::peek_vault_id(&path).unwrap(), invite::INVITE_VAULT);
    let v = Vault::open(&path, PW).unwrap();
    assert_eq!(v.vault_id(), invite::INVITE_VAULT);
    assert_eq!(v.page(keep.id).unwrap().body_md, "kept body");
    assert!(v.page(gone.id).is_none());
    assert_eq!(v.page_count(), 2);
    assert_eq!(v.ui_state().unwrap(), ui);
    assert_eq!(v.sync_config().unwrap().unwrap(), cfg);
    let secrets: Vec<_> = v.secrets_for(keep.id);
    assert_eq!(secrets.len(), 1);
    assert_eq!(secrets[0].value.as_str(), "hunter2-synthetic");
}

#[test]
fn adoption_needs_the_right_password_and_changes_nothing_on_failure() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = new_vault(dir.path(), "Wrong Pw");
    let p = v.create_page("Page", "body").unwrap();
    let old_id = v.vault_id().to_string();
    let r = v.adopt_sync_invite(&invite::invite(""), "not the password");
    assert!(matches!(r, Err(Error::WrongPassword)), "{r:?}");
    assert_eq!(v.vault_id(), old_id);
    assert!(v.sync_config().unwrap().is_none());
    let path = v.path().to_path_buf();
    v.lock();
    let v = Vault::open(&path, PW).unwrap();
    assert_eq!(v.vault_id(), old_id);
    assert_eq!(v.page(p.id).unwrap().body_md, "body");
}

#[test]
fn a_connected_vault_is_not_silently_rehomed() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = new_vault(dir.path(), "Already Synced");
    v.set_sync_config(&rvaultwiki_core::vault::SyncConfig {
        server_url: "https://other.example.com".into(),
        token: "other-token-0123456789".into(),
    })
    .unwrap();
    let old_id = v.vault_id().to_string();
    let e = v
        .adopt_sync_invite(&invite::invite(""), PW)
        .unwrap_err()
        .to_string();
    assert!(e.contains("already connected"), "{e}");
    assert_eq!(v.vault_id(), old_id);
    // after turning sync off, the invite can be used
    v.clear_sync_config().unwrap();
    v.adopt_sync_invite(&invite::invite(""), PW).unwrap();
    assert_eq!(v.vault_id(), invite::INVITE_VAULT);
}

#[test]
fn unlinked_secrets_are_those_without_a_reference_in_their_page() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = new_vault(dir.path(), "Unlinked");
    let page = v.create_page("Wallet", "notes").unwrap();
    let phrase = "apple river candle frost meadow piano tiger velvet orbit lantern summit willow";
    let s = v
        .add_secret(page.id, "Recovery phrase", SecretKind::Password, phrase, "")
        .unwrap();
    // Stored but not referenced yet: listed (without its value).
    let list = v.unlinked_secrets();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, s.id);
    assert_eq!(list[0].page_id, page.id);
    assert_eq!(list[0].page_title.as_deref(), Some("Wallet"));
    assert!(!format!("{list:?}").contains("apple"));
    // Linking it from the page text removes it from the list.
    let body = format!(
        "notes {}",
        rvaultwiki_core::secrets::placeholder(s.id, "Recovery phrase")
    );
    v.update_page_body(page.id, &body).unwrap();
    assert!(v.unlinked_secrets().is_empty());
    // A reference to a different secret does not count.
    let other = v
        .add_secret(page.id, "Other", SecretKind::Password, "o", "")
        .unwrap();
    let list = v.unlinked_secrets();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, other.id);
    // Removing the chip from the text makes the secret unlinked again.
    v.update_page_body(page.id, "notes").unwrap();
    assert_eq!(v.unlinked_secrets().len(), 2);
}
