use rvaultwiki_core::crypto::KdfParams;
use rvaultwiki_core::model::{
    OutlineOp, OutlineStatus, SealedSecretKeyMeta, SecretKind, SEALED_SECRET_PREFIX,
};
use rvaultwiki_core::outline::OutlineTimelineFilter;
use rvaultwiki_core::sealed::{
    public_key_fingerprint, seal_secret, unseal_secret, verify_key_meta, SealedKeypair,
    SealedSecretPayload, SEALED_KEY_VERSION,
};
use rvaultwiki_core::Vault;
use tempfile::tempdir;
use zeroize::Zeroizing;

fn sample_payload(val: &str) -> SealedSecretPayload {
    SealedSecretPayload {
        value: Zeroizing::new(val.to_string()),
        kind: SecretKind::Password,
        username: Some("admin".to_string()),
        url: Some("https://host.example.test".to_string()),
        notes: "generated during provisioning".to_string(),
    }
}

#[test]
fn sealed_crypto_round_trip_and_aad_and_low_order_checks() {
    let kp = SealedKeypair::generate();
    let other_kp = SealedKeypair::generate();
    let key_id = kp.key_id();
    assert_eq!(key_id.len(), 64);
    assert_eq!(key_id, public_key_fingerprint(kp.public_key_bytes()));

    let payload = sample_payload("S3cr3t-RoundTrip-99!");
    // Debug redacts secret value
    assert!(!format!("{payload:?}").contains("S3cr3t-RoundTrip-99!"));
    assert!(!format!("{kp:?}").contains(&kp.public_key_b64()));

    let sealed = seal_secret(
        kp.public_key_bytes(),
        "vault-1",
        "ssec_1111",
        "node_2222",
        &key_id,
        &payload,
    )
    .unwrap();

    // Round-trip succeeds
    let opened = unseal_secret(
        &kp,
        "vault-1",
        "ssec_1111",
        "node_2222",
        &key_id,
        &sealed.ephemeral_public_key,
        &sealed.nonce,
        &sealed.ciphertext,
    )
    .unwrap();
    assert_eq!(opened, payload);

    // Wrong private key fails
    assert!(unseal_secret(
        &other_kp,
        "vault-1",
        "ssec_1111",
        "node_2222",
        &key_id,
        &sealed.ephemeral_public_key,
        &sealed.nonce,
        &sealed.ciphertext,
    )
    .is_err());

    // Tampered AAD: wrong vault_id
    assert!(unseal_secret(
        &kp,
        "vault-WRONG",
        "ssec_1111",
        "node_2222",
        &key_id,
        &sealed.ephemeral_public_key,
        &sealed.nonce,
        &sealed.ciphertext,
    )
    .is_err());

    // Tampered AAD: wrong secret_id
    assert!(unseal_secret(
        &kp,
        "vault-1",
        "ssec_WRONG",
        "node_2222",
        &key_id,
        &sealed.ephemeral_public_key,
        &sealed.nonce,
        &sealed.ciphertext,
    )
    .is_err());

    // Tampered AAD: wrong node_id
    assert!(unseal_secret(
        &kp,
        "vault-1",
        "ssec_1111",
        "node_WRONG",
        &key_id,
        &sealed.ephemeral_public_key,
        &sealed.nonce,
        &sealed.ciphertext,
    )
    .is_err());

    // Tampered AAD: wrong key_id
    assert!(unseal_secret(
        &kp,
        "vault-1",
        "ssec_1111",
        "node_2222",
        &other_kp.key_id(),
        &sealed.ephemeral_public_key,
        &sealed.nonce,
        &sealed.ciphertext,
    )
    .is_err());

    // All-zero / low-order recipient public key rejected
    let zero_pk = [0u8; 32];
    let zero_fp = public_key_fingerprint(&zero_pk);
    assert!(seal_secret(&zero_pk, "v", "s", "n", &zero_fp, &payload).is_err());
    let low_order_pk: [u8; 32] = [
        0xe0, 0xeb, 0x7a, 0x7c, 0x3b, 0x41, 0xb8, 0xae, 0x16, 0x56, 0xe3, 0xfa, 0xf1, 0x9f, 0xc4,
        0x6a, 0xda, 0x09, 0x8d, 0xeb, 0x9c, 0x32, 0xb1, 0xfd, 0x86, 0x62, 0x05, 0x16, 0x5f, 0x49,
        0xb8, 0x00,
    ];
    let low_order_fp = public_key_fingerprint(&low_order_pk);
    assert!(seal_secret(&low_order_pk, "v", "s", "n", &low_order_fp, &payload).is_err());

    // Wrapped private key round-trip
    let wrapped = kp
        .wrap("owner-pass-123", KdfParams::insecure_for_tests())
        .unwrap();
    assert!(SealedKeypair::unwrap(&wrapped, "wrong-pass").is_err());
    let unwrapped = SealedKeypair::unwrap(&wrapped, "owner-pass-123").unwrap();
    assert_eq!(unwrapped.key_id(), kp.key_id());
    assert_eq!(unwrapped.public_key_bytes(), kp.public_key_bytes());
}

#[test]
fn deposit_list_unseal_and_no_plaintext_leakage() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("coord.vault");
    let mut vault =
        Vault::create_with_kdf(&path, "Coord", "test-pass", KdfParams::insecure_for_tests())
            .unwrap();

    let added = vault
        .add_outline_node(
            None,
            "Provisioning Notes",
            OutlineStatus::Open,
            "agent-1",
            vec![],
            None,
            None,
        )
        .unwrap();
    let node_id = match added {
        rvaultwiki_core::outline::OutlineMutationOutcome::Saved { node, .. } => node.id,
        _ => panic!("expected Saved"),
    };

    let secret_val = "UltraUniqueSecretToken-XYZ-98765";
    let payload = sample_payload(secret_val);

    // Fails before public key is published
    assert!(vault
        .deposit_sealed_secret(&node_id, "VM root", "agent-1", "deadbeef", &payload)
        .is_err());

    // Publish owner's public key
    let kp = SealedKeypair::generate();
    let meta = kp.to_meta();
    let key_id = meta.key_id.clone();
    vault.set_sealed_secret_public_key(meta).unwrap();
    assert_eq!(vault.sealed_secret_public_key().unwrap().key_id, key_id);

    // Fails with missing or mismatched pinned_key_id
    assert!(vault
        .deposit_sealed_secret(&node_id, "VM root", "agent-1", "", &payload)
        .is_err());
    assert!(vault
        .deposit_sealed_secret(&node_id, "VM root", "agent-1", "0000", &payload)
        .is_err());

    // Tampered key_id vs public_key rejected by verify_key_meta & set_sealed_secret_public_key
    let tampered = SealedSecretKeyMeta {
        public_key: kp.public_key_b64(),
        key_id: "a".repeat(64),
        version: SEALED_KEY_VERSION,
    };
    assert!(verify_key_meta(&tampered).is_err());
    assert!(vault.set_sealed_secret_public_key(tampered).is_err());

    // Valid deposit succeeds
    let dep = vault
        .deposit_sealed_secret(&node_id, "VM root", "agent-1", &key_id, &payload)
        .unwrap();
    assert!(dep.secret_id.starts_with(SEALED_SECRET_PREFIX));
    assert_eq!(
        dep.reference,
        format!("[[secret:{}|VM root]]", dep.secret_id)
    );
    assert!(dep.node.text.contains(&dep.reference));
    assert!(!dep.node.text.contains(secret_val));
    assert_eq!(dep.rev.op, OutlineOp::SecretAdd);
    assert_eq!(dep.rev.secret_id.as_deref(), Some(dep.secret_id.as_str()));
    assert_eq!(dep.rev.secret_label.as_deref(), Some("VM root"));

    // Confirm NO secret plaintext in revisions or SearchIndex
    let revs = vault
        .outline_timeline(&OutlineTimelineFilter::default())
        .unwrap();
    let rev_json = serde_json::to_string(&revs).unwrap();
    assert!(!rev_json.contains(secret_val));
    assert!(vault.search(secret_val, 20).is_empty());
    assert!(vault.search_outline(secret_val, 20).is_empty());

    // Lazy list returns metadata only
    let listed = vault.list_sealed_secrets(Some(&node_id)).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, dep.secret_id);
    assert_eq!(listed[0].label, "VM root");

    // Owner unseals successfully
    let (rec, unsealed) = vault.unseal_sealed_secret(&dep.secret_id, &kp).unwrap();
    assert_eq!(rec.id, dep.secret_id);
    assert_eq!(unsealed, payload);

    // Reload skips ssec_ and keeps search index clean
    drop(vault);
    let vault = Vault::open(&path, "test-pass").unwrap();
    assert!(vault.search(secret_val, 20).is_empty());
    assert!(vault.search_outline(secret_val, 20).is_empty());
    assert_eq!(vault.list_sealed_secrets(None).unwrap().len(), 1);
}

#[test]
fn consume_tombstone_prevents_stale_offline_resurrection_and_archive_warns() {
    let dir = tempdir().unwrap();
    let owner_path = dir.path().join("owner.vault");
    let agent_path = dir.path().join("agent.vault");

    let mut owner = Vault::create_with_kdf(
        &owner_path,
        "Coord",
        "test-pass",
        KdfParams::insecure_for_tests(),
    )
    .unwrap();
    let kp = SealedKeypair::generate();
    let key_id = kp.key_id();
    owner.set_sealed_secret_public_key(kp.to_meta()).unwrap();

    // Clone vault file for a simulated offline agent device
    std::fs::copy(&owner_path, &agent_path).unwrap();
    let mut agent = Vault::open(&agent_path, "test-pass").unwrap();

    // Agent adds a node with a sealed secret atomically
    let payload = sample_payload("Ephemeral-Pass-42");
    let (_, dep) = agent
        .add_outline_node_with_secret(
            None,
            "New worker node",
            OutlineStatus::Open,
            "agent-2",
            vec![],
            None,
            None,
            "Worker SSH",
            &key_id,
            &payload,
        )
        .unwrap();

    // Archive warning check on agent before consumption
    let branch_id = dep.node.id.clone();
    // Sync agent -> owner
    let agent_envelopes = agent.pending_envelopes().unwrap();
    let rep = owner.apply_remote(&agent_envelopes).unwrap();
    assert!(rep.applied >= 3);
    assert_eq!(owner.list_sealed_secrets(None).unwrap().len(), 1);

    // Owner unseals and consumes the secret
    let (_, plain) = owner.unseal_sealed_secret(&dep.secret_id, &kp).unwrap();
    assert_eq!(plain.value.as_str(), "Ephemeral-Pass-42");
    owner
        .consume_sealed_secret(&dep.secret_id, "Owner")
        .unwrap();
    assert!(owner.list_sealed_secrets(None).unwrap().is_empty());
    assert!(owner.unseal_sealed_secret(&dep.secret_id, &kp).is_err());

    // Verify SecretRemove revision was logged
    let revs = owner
        .outline_timeline(&OutlineTimelineFilter::default())
        .unwrap();
    assert!(revs.iter().any(|r| r.op == OutlineOp::SecretRemove
        && r.secret_id.as_deref() == Some(dep.secret_id.as_str())));

    // Stale offline copy re-applies its old ssec_ envelope to owner: MUST NOT resurrect!
    let stale_ssec: Vec<_> = agent_envelopes
        .iter()
        .filter(|e| e.record_id == dep.secret_id)
        .cloned()
        .collect();
    assert_eq!(stale_ssec.len(), 1);
    owner.apply_remote(&stale_ssec).unwrap();
    assert!(owner.list_sealed_secrets(None).unwrap().is_empty());

    // Owner's tombstone synced back to agent (even while agent still has dirty local ssec_): MUST delete on agent!
    let owner_envelopes = owner.pending_envelopes().unwrap();
    agent.apply_remote(&owner_envelopes).unwrap();
    assert!(agent.list_sealed_secrets(None).unwrap().is_empty());

    // Now test archive warning on a fresh uncollected secret
    let dep2 = owner
        .deposit_sealed_secret(&branch_id, "Uncollected", "agent-2", &key_id, &payload)
        .unwrap();
    let arch = owner
        .archive_outline_branch(&branch_id, Some("Archived Worker"), "Owner")
        .unwrap();
    assert_eq!(arch.uncollected_secret_ids, vec![dep2.secret_id]);
    assert!(!arch.warnings.is_empty());
}

#[test]
fn edit_with_secret_is_atomic_and_conflict_does_not_store_secret() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("edit.vault");
    let mut vault =
        Vault::create_with_kdf(&path, "Coord", "test-pass", KdfParams::insecure_for_tests())
            .unwrap();
    let kp = SealedKeypair::generate();
    let key_id = kp.key_id();
    vault.set_sealed_secret_public_key(kp.to_meta()).unwrap();

    let added = vault
        .add_outline_node(
            None,
            "Provision DB",
            OutlineStatus::Open,
            "agent-1",
            vec![],
            None,
            None,
        )
        .unwrap();
    let (node_id, head_rev) = match added {
        rvaultwiki_core::outline::OutlineMutationOutcome::Saved { node, .. } => {
            (node.id, node.head_rev)
        }
        _ => panic!("expected Saved"),
    };

    let payload = sample_payload("DbPass-Atomic-777");
    // Stale expect_rev -> Conflict, NO secret stored
    let (outcome, dep) = vault
        .edit_outline_node_with_secret(
            &node_id,
            "Provision DB (done)",
            "agent-1",
            Some("rev_stale"),
            "DB password",
            &key_id,
            &payload,
        )
        .unwrap();
    assert!(matches!(
        outcome,
        rvaultwiki_core::outline::OutlineMutationOutcome::Conflict { .. }
    ));
    assert!(dep.is_none());
    assert!(vault.list_sealed_secrets(None).unwrap().is_empty());

    // Matching expect_rev -> Saved + secret stored atomically
    let (outcome2, dep2) = vault
        .edit_outline_node_with_secret(
            &node_id,
            "Provision DB (done)",
            "agent-1",
            Some(&head_rev),
            "DB password",
            &key_id,
            &payload,
        )
        .unwrap();
    assert!(matches!(
        outcome2,
        rvaultwiki_core::outline::OutlineMutationOutcome::Saved { .. }
    ));
    let dep2 = dep2.unwrap();
    assert!(dep2.node.text.contains("Provision DB (done)"));
    assert!(dep2.node.text.contains(&dep2.reference));
    let (_, plain) = vault.unseal_sealed_secret(&dep2.secret_id, &kp).unwrap();
    assert_eq!(plain.value.as_str(), "DbPass-Atomic-777");
}
