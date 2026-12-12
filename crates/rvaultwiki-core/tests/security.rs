//! Security properties: nothing readable on disk, tamper detection,
//! permissions, authenticated tombstones.

use rvaultwiki_core::crypto::KdfParams;
use rvaultwiki_core::model::SecretKind;
use rvaultwiki_core::sync::Envelope;
use rvaultwiki_core::Vault;

const PW: &str = "pw for security tests";

#[test]
fn nothing_human_readable_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s.vault");
    let mut v =
        Vault::create_with_kdf(&path, "Personal Brain", PW, KdfParams::insecure_for_tests())
            .unwrap();
    let p = v
        .create_page(
            "Zebrafish Project",
            "notes about quokka habitats\npassword: Wombat#99",
        )
        .unwrap();
    let mut p2 = p.clone();
    p2.aliases = vec!["PlatypusAlias".into()];
    p2.categories = vec!["EchidnaCategory".into()];
    v.save_page(p2).unwrap();
    v.extract_all_secrets(p.id).unwrap();
    v.add_secret(
        p.id,
        "Kookaburra label",
        SecretKind::ApiKey,
        "sk-numbat-value-123",
        "dingo notes",
    )
    .unwrap();
    v.add_attachment(
        p.id,
        "bilby.txt",
        "text/plain",
        b"wallaby attachment".to_vec(),
    )
    .unwrap();
    v.set_ui_state(&Default::default()).unwrap();
    v.set_sync_config(&rvaultwiki_core::vault::SyncConfig {
        server_url: "https://cassowary.example".into(),
        token: "emu-token-value".into(),
    })
    .unwrap();
    drop(v);
    let bytes = std::fs::read(&path).unwrap();
    let hay = String::from_utf8_lossy(&bytes).to_lowercase();
    for needle in [
        "personal brain",
        "zebrafish",
        "quokka",
        "wombat",
        "platypus",
        "echidna",
        "kookaburra",
        "numbat",
        "dingo",
        "bilby",
        "wallaby",
        "cassowary",
        "emu-token",
    ] {
        assert!(!hay.contains(needle), "plaintext '{needle}' found on disk");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        drop(Vault::open(&path, PW).unwrap());
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600,
            "tightened on open"
        );
    }
}

#[test]
fn tampered_records_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.vault");
    let mut v = Vault::create_with_kdf(&path, "T", PW, KdfParams::insecure_for_tests()).unwrap();
    let a = v.create_page("A", "aaa").unwrap();
    let b = v.create_page("B", "bbb").unwrap();
    drop(v);
    // Swap ciphertexts between two records: AAD binding must catch it.
    let conn = rusqlite_conn(&path);
    let ct_a: Vec<u8> = conn
        .query_row(
            "SELECT ciphertext FROM records WHERE record_id = ?1",
            [a.id.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    conn.execute(
        "UPDATE records SET ciphertext = ?1 WHERE record_id = ?2",
        rusqlite_params(&ct_a, &b.id.to_string()),
    )
    .unwrap();
    drop(conn);
    // The swapped record fails authentication: it is skipped (listed as
    // unreadable), never loaded, while the rest of the vault still opens.
    let v = Vault::open(&path, PW).unwrap();
    assert!(v.page(b.id).is_none());
    assert_eq!(v.page(a.id).unwrap().body_md, "aaa");
    let bad = v.unreadable_records();
    assert_eq!(bad.len(), 1);
    assert_eq!(bad[0].record_id, b.id.to_string());
    assert!(!bad[0].unknown_kind);
}

#[test]
fn forged_tombstones_and_foreign_records_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = Vault::create_with_kdf(
        dir.path().join("f.vault"),
        "F",
        PW,
        KdfParams::insecure_for_tests(),
    )
    .unwrap();
    let p = v.create_page("Keep Me", "important").unwrap();
    let mut other = Vault::create_with_kdf(
        dir.path().join("o.vault"),
        "O",
        PW,
        KdfParams::insecure_for_tests(),
    )
    .unwrap();
    let foreign = other.create_page("Foreign", "x").unwrap();
    let foreign_env = other
        .pending_envelopes()
        .unwrap()
        .into_iter()
        .find(|e| e.record_id == foreign.id.to_string())
        .unwrap();
    let forged = Envelope {
        record_id: p.id.to_string(),
        device_id: "evil".into(),
        updated_at: i64::MAX / 2,
        deleted: true,
        ciphertext: String::new(),
    };
    let garbage = Envelope {
        record_id: uuid::Uuid::new_v4().to_string(),
        device_id: "evil".into(),
        updated_at: 1,
        deleted: false,
        ciphertext: "not base64!!".into(),
    };
    let rep = v.apply_remote(&[forged, foreign_env, garbage]).unwrap();
    assert_eq!(rep.rejected, 3);
    assert_eq!(v.page(p.id).unwrap().body_md, "important");
    assert!(v.page(foreign.id).is_none());
}

#[test]
fn kdf_parameters_are_production_strength() {
    let k = KdfParams::recommended();
    assert_eq!((k.m_cost, k.t_cost, k.p_cost), (64 * 1024, 3, 1));
    assert_eq!(rvaultwiki_core::crypto::unb64(&k.salt).unwrap().len(), 16);
}

// Minimal helpers so the test can poke the SQLite file directly.
fn rusqlite_conn(path: &std::path::Path) -> rusqlite::Connection {
    rusqlite::Connection::open(path).unwrap()
}

fn rusqlite_params<'a>(ct: &'a [u8], id: &'a str) -> (&'a [u8], &'a str) {
    (ct, id)
}
