use std::process::Command;

use serde_json::Value;
use tempfile::tempdir;

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_rvaultwiki-cli"))
}

fn run_json(vault: &std::path::Path, key: &std::path::Path, args: &[&str]) -> (i32, Value) {
    let out = cli()
        .arg("--vault")
        .arg(vault)
        .arg("--key-file")
        .arg(key)
        .arg("--json")
        .args(args)
        .output()
        .expect("spawn rvaultwiki-cli");
    let code = out.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let v: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| {
        panic!(
            "invalid json ({e}): stdout={stdout} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        )
    });
    (code, v)
}

#[test]
fn help_includes_examples_on_root_and_subcommands() {
    for args in [
        vec!["--help"],
        vec!["init", "--help"],
        vec!["add", "--help"],
        vec!["edit", "--help"],
        vec!["move", "--help"],
        vec!["status", "--help"],
        vec!["changes-since", "--help"],
        vec!["timeline", "--help"],
        vec!["prune", "--help"],
        vec!["archive", "--help"],
        vec!["secret", "--help"],
        vec!["secret", "init-key", "--help"],
        vec!["secret", "drop", "--help"],
        vec!["secret", "list", "--help"],
    ] {
        let out = cli().args(&args).output().unwrap();
        assert!(out.status.success(), "help failed for {args:?}");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            text.contains("Examples:"),
            "missing Examples in {args:?}: {text}"
        );
    }
}

#[test]
fn non_interactive_errors_are_fast_and_actionable() {
    let dir = tempdir().unwrap();
    let vault = dir.path().join("missing.vault");

    // Missing --vault
    let out = cli().args(["list", "--json"]).output().unwrap();
    assert!(!out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["ok"], false);
    assert!(v["error"].as_str().unwrap().contains("--vault"));

    // Missing --key-file in non-interactive mode
    let out = cli()
        .arg("--vault")
        .arg(&vault)
        .args(["list", "--json"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["ok"], false);
    assert!(v["error"].as_str().unwrap().contains("--key-file"));
}

#[test]
fn end_to_end_outline_workflow_and_pruning() {
    let dir = tempdir().unwrap();
    let vault = dir.path().join("coord.vault");
    let key = dir.path().join("coord.key");

    // 1. init
    let (code, init) = run_json(&vault, &key, &["init", "--name", "Agent Hub"]);
    assert_eq!(code, 0, "{init}");
    assert_eq!(init["ok"], true);
    assert_eq!(init["data"]["outline_version"], 1);
    assert!(key.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&key).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "key file must be 0600");
    }

    // 2. add root outline page
    let (code, root_res) = run_json(
        &vault,
        &key,
        &[
            "add",
            "--text",
            "Operations Plan",
            "--status",
            "info",
            "--author",
            "Owner",
        ],
    );
    assert_eq!(code, 0, "{root_res}");
    let root_id = root_res["data"]["node"]["id"].as_str().unwrap().to_string();

    // 3. add two children (second with concision warning and a link)
    let (code, c1_res) = run_json(
        &vault,
        &key,
        &[
            "add",
            "--parent",
            &root_id,
            "--text",
            "Verify backup checksums",
            "--author",
            "Agent A",
            "--link",
            "Runbook=https://example.com/runbook",
        ],
    );
    assert_eq!(code, 0, "{c1_res}");
    let c1_id = c1_res["data"]["node"]["id"].as_str().unwrap().to_string();
    let c1_rev = c1_res["data"]["node"]["head_rev"]
        .as_str()
        .unwrap()
        .to_string();

    let (code, c2_res) = run_json(
        &vault,
        &key,
        &[
            "add",
            "--parent",
            &root_id,
            "--text",
            "Basically check logs in order to verify health. Restart if needed.",
            "--author",
            "Agent B",
        ],
    );
    assert_eq!(code, 0, "{c2_res}");
    assert!(
        !c2_res["warnings"].as_array().unwrap().is_empty(),
        "expected concision warnings"
    );
    let c2_id = c2_res["data"]["node"]["id"].as_str().unwrap().to_string();
    let c2_rev = c2_res["data"]["node"]["head_rev"]
        .as_str()
        .unwrap()
        .to_string();

    // 4. edit with valid --expect-rev
    let (code, edit_res) = run_json(
        &vault,
        &key,
        &[
            "edit",
            &c1_id,
            "--text",
            "Verify backup checksums daily",
            "--expect-rev",
            &c1_rev,
            "--author",
            "Agent A",
        ],
    );
    assert_eq!(code, 0, "{edit_res}");
    let c1_rev2 = edit_res["data"]["node"]["head_rev"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(c1_rev, c1_rev2);

    // 5. edit with stale --expect-rev -> exit 2 + conflict rev
    let (code, cf_res) = run_json(
        &vault,
        &key,
        &[
            "edit",
            &c1_id,
            "--text",
            "Conflicting text",
            "--expect-rev",
            &c1_rev,
            "--author",
            "Agent B",
        ],
    );
    assert_eq!(code, 2, "{cf_res}");
    assert_eq!(cf_res["ok"], false);
    assert_eq!(cf_res["data"]["outcome"], "conflict");

    // 6. move c2 before c1
    let (code, mv_res) = run_json(
        &vault,
        &key,
        &[
            "move",
            &c2_id,
            "--parent",
            &root_id,
            "--before",
            &c1_id,
            "--expect-rev",
            &c2_rev,
            "--author",
            "Owner",
        ],
    );
    assert_eq!(code, 0, "{mv_res}");

    // 7. status change on c1
    let (code, st_res) = run_json(
        &vault,
        &key,
        &[
            "status",
            &c1_id,
            "done",
            "--expect-rev",
            &c1_rev2,
            "--author",
            "Owner",
        ],
    );
    assert_eq!(code, 0, "{st_res}");
    assert_eq!(st_res["data"]["node"]["status"], "done");

    // 8. read & list
    let (code, read_res) = run_json(&vault, &key, &["read", "--node", &root_id, "--depth", "1"]);
    assert_eq!(code, 0, "{read_res}");
    let kids = read_res["data"]["roots"][0]["children"].as_array().unwrap();
    assert_eq!(kids.len(), 2);
    assert_eq!(kids[0]["node"]["id"], c2_id, "c2 was moved before c1");
    assert_eq!(kids[1]["node"]["id"], c1_id);

    let (code, list_res) = run_json(&vault, &key, &["list", "--status", "done"]);
    assert_eq!(code, 0, "{list_res}");
    assert_eq!(list_res["data"].as_array().unwrap().len(), 1);

    // 9. changes-since with cursor
    let (code, cs1) = run_json(&vault, &key, &["changes-since", "--no-sync"]);
    assert_eq!(code, 0, "{cs1}");
    let cursor1 = cs1["data"]["cursor"].as_u64().unwrap();
    assert!(cursor1 >= 6);

    let (code, del_res) = run_json(&vault, &key, &["delete", &c2_id, "--author", "Owner"]);
    assert_eq!(code, 0, "{del_res}");
    let (code, res_res) = run_json(&vault, &key, &["restore", &c2_id, "--author", "Owner"]);
    assert_eq!(code, 0, "{res_res}");

    let cursor_str = cursor1.to_string();
    let (code, cs2) = run_json(
        &vault,
        &key,
        &["changes-since", "--cursor", &cursor_str, "--no-sync"],
    );
    assert_eq!(code, 0, "{cs2}");
    assert_eq!(cs2["data"]["changes"].as_array().unwrap().len(), 2);

    // 10. timeline --conflicts-only
    let (code, tl) = run_json(&vault, &key, &["timeline", "--conflicts-only"]);
    assert_eq!(code, 0, "{tl}");
    assert_eq!(tl["data"].as_array().unwrap().len(), 1);

    // 11. prune dry-run (all local revs are dirty so 0 candidates, >= 1 protected)
    let (code, pr) = run_json(&vault, &key, &["prune", "--keep-per-node", "1"]);
    assert_eq!(code, 0, "{pr}");
    assert_eq!(pr["data"]["applied"], false);
    assert_eq!(pr["data"]["candidate_count"], 0);

    // 12. archive branch to Markdown page
    let (code, arch) = run_json(
        &vault,
        &key,
        &["archive", &root_id, "--page-name", "Archived Ops"],
    );
    assert_eq!(code, 0, "{arch}");
    assert_eq!(arch["data"]["page"]["display_name"], "Archived Ops");
    assert_eq!(
        arch["data"]["archived_node_ids"].as_array().unwrap().len(),
        3
    );
}

fn run_json_stdin(
    vault: &std::path::Path,
    key: &std::path::Path,
    args: &[&str],
    stdin_data: &str,
) -> (i32, Value, String, String) {
    use std::io::Write as _;
    let mut child = cli()
        .arg("--vault")
        .arg(vault)
        .arg("--key-file")
        .arg(key)
        .arg("--json")
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn rvaultwiki-cli");
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(stdin_data.as_bytes()).unwrap();
    }
    let out = child.wait_with_output().unwrap();
    let code = out.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    let v: Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("invalid json ({e}): stdout={stdout} stderr={stderr}"));
    (code, v, stdout, stderr)
}

#[test]
fn sealed_secret_cli_end_to_end_and_no_plaintext_leakage() {
    let dir = tempdir().unwrap();
    let vault_path = dir.path().join("coord.vault");
    let key_path = dir.path().join("coord.key");
    let priv_key_path = dir.path().join("owner-sealed.key");

    // Init vault
    let (code, v) = run_json(&vault_path, &key_path, &["init", "--name", "Agent Coord"]);
    assert_eq!(code, 0, "{v}");

    // Add a root outline node
    let (code, v) = run_json(
        &vault_path,
        &key_path,
        &["add", "--text", "Provisioning", "--status", "open"],
    );
    assert_eq!(code, 0, "{v}");
    let root_id = v["data"]["node"]["id"].as_str().unwrap().to_string();

    // 1. Owner runs `secret init-key`
    let owner_pass = "owner-key-passphrase-42";
    let (code, v, stdout, stderr) = run_json_stdin(
        &vault_path,
        &key_path,
        &[
            "secret",
            "init-key",
            "--out-private-key",
            priv_key_path.to_str().unwrap(),
        ],
        &format!("{owner_pass}\n"),
    );
    assert_eq!(code, 0, "stdout={stdout} stderr={stderr}");
    assert_eq!(v["ok"], true);
    let key_id = v["data"]["key_id"].as_str().unwrap().to_string();
    assert_eq!(key_id.len(), 64);
    assert!(!stdout.contains(owner_pass) && !stderr.contains(owner_pass));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&priv_key_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "expected 0600 permissions on private key file");
    }

    // 2. Missing --pin-key-id fails fast
    let (code, v, _, _) = run_json_stdin(
        &vault_path,
        &key_path,
        &["secret", "drop", "--node", &root_id, "--label", "SSH root"],
        "TopSecret-Drop-111\n",
    );
    assert_ne!(code, 0);
    assert_eq!(v["ok"], false);
    assert!(v["error"].as_str().unwrap().contains("--pin-key-id"));

    // 3. Mismatched --pin-key-id fails fast
    let (code, v, _, _) = run_json_stdin(
        &vault_path,
        &key_path,
        &[
            "secret",
            "drop",
            "--node",
            &root_id,
            "--label",
            "SSH root",
            "--pin-key-id",
            "0000",
        ],
        "TopSecret-Drop-111\n",
    );
    assert_ne!(code, 0);
    assert_eq!(v["ok"], false);
    assert!(v["error"].as_str().unwrap().contains("mismatch"));

    // 4. Valid `secret drop` via stdin
    let s1 = "TopSecret-Drop-111";
    let (code, v, stdout, stderr) = run_json_stdin(
        &vault_path,
        &key_path,
        &[
            "secret",
            "drop",
            "--node",
            &root_id,
            "--label",
            "SSH root",
            "--pin-key-id",
            &key_id,
            "--username",
            "root",
            "--url",
            "ssh://node-a.example.test",
            "--author",
            "Agent A",
            "--no-sync",
        ],
        &format!("{s1}\n"),
    );
    assert_eq!(code, 0, "stdout={stdout} stderr={stderr}");
    let secret_id_1 = v["data"]["secret_id"].as_str().unwrap().to_string();
    assert!(secret_id_1.starts_with("ssec_"));
    assert_eq!(v["data"]["synced"], false);
    assert!(!stdout.contains(s1) && !stderr.contains(s1));

    // 5. `add --attach-secret` via stdin
    let s2 = "TopSecret-Add-222";
    let (code, v, stdout, stderr) = run_json_stdin(
        &vault_path,
        &key_path,
        &[
            "add",
            "--parent",
            &root_id,
            "--text",
            "Provisioned worker B",
            "--author",
            "Agent B",
            "--attach-secret",
            "--secret-label",
            "Worker B token",
            "--secret-kind",
            "api-key",
            "--pin-key-id",
            &key_id,
        ],
        &format!("{s2}\n"),
    );
    assert_eq!(code, 0, "stdout={stdout} stderr={stderr}");
    let child_id = v["data"]["node"]["id"].as_str().unwrap().to_string();
    let child_rev = v["data"]["node"]["head_rev"].as_str().unwrap().to_string();
    let secret_id_2 = v["data"]["secret_id"].as_str().unwrap().to_string();
    assert!(!stdout.contains(s2) && !stderr.contains(s2));

    // 6. `edit --attach-secret` via stdin
    let s3 = "TopSecret-Edit-333";
    let (code, v, stdout, stderr) = run_json_stdin(
        &vault_path,
        &key_path,
        &[
            "edit",
            &child_id,
            "--text",
            "Provisioned worker B (rotated)",
            "--expect-rev",
            &child_rev,
            "--author",
            "Agent B",
            "--attach-secret",
            "--secret-label",
            "Worker B rotated",
            "--pin-key-id",
            &key_id,
        ],
        &format!("{s3}\n"),
    );
    assert_eq!(code, 0, "stdout={stdout} stderr={stderr}");
    let secret_id_3 = v["data"]["secret_id"].as_str().unwrap().to_string();
    assert!(!stdout.contains(s3) && !stderr.contains(s3));

    // 7. `secret list` returns metadata only (no plaintext)
    let (code, v) = run_json(&vault_path, &key_path, &["secret", "list"]);
    assert_eq!(code, 0);
    assert_eq!(v["data"].as_array().unwrap().len(), 3);
    let list_str = serde_json::to_string(&v).unwrap();
    assert!(!list_str.contains(s1) && !list_str.contains(s2) && !list_str.contains(s3));

    let (code, v) = run_json(
        &vault_path,
        &key_path,
        &["secret", "list", "--node", &child_id],
    );
    assert_eq!(code, 0);
    assert_eq!(v["data"].as_array().unwrap().len(), 2);

    // 8. `timeline` has secret_add pointers and zero plaintext
    let (code, v) = run_json(&vault_path, &key_path, &["timeline"]);
    assert_eq!(code, 0);
    let tl_str = serde_json::to_string(&v).unwrap();
    assert!(tl_str.contains("secret_add"));
    assert!(tl_str.contains("SSH root"));
    assert!(!tl_str.contains(s1) && !tl_str.contains(s2) && !tl_str.contains(s3));

    // 9. Verify owner can unwrap private key and unseal all 3 secrets via rvaultwiki-core
    let wrapped_bytes = std::fs::read(&priv_key_path).unwrap();
    let wrapped: rvaultwiki_core::sealed::WrappedSealedPrivateKey =
        serde_json::from_slice(&wrapped_bytes).unwrap();
    let kp = rvaultwiki_core::sealed::SealedKeypair::unwrap(&wrapped, owner_pass).unwrap();
    let raw_key = std::fs::read(&key_path).unwrap();
    let key_bytes: Vec<u8> = if raw_key.len() == 32 {
        raw_key
    } else {
        let s = std::str::from_utf8(&raw_key).unwrap().trim();
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    };
    let vault = rvaultwiki_core::Vault::open_with_key(&vault_path, &key_bytes).unwrap();
    assert_eq!(
        vault
            .unseal_sealed_secret(&secret_id_1, &kp)
            .unwrap()
            .1
            .value
            .as_str(),
        s1
    );
    assert_eq!(
        vault
            .unseal_sealed_secret(&secret_id_2, &kp)
            .unwrap()
            .1
            .value
            .as_str(),
        s2
    );
    assert_eq!(
        vault
            .unseal_sealed_secret(&secret_id_3, &kp)
            .unwrap()
            .1
            .value
            .as_str(),
        s3
    );
}

/// Minimal repeating HTTP responder on 127.0.0.1 for CLI revocation tests.
fn spawn_mock_http_server(status_line: &'static str, body: &'static str) -> String {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().take(8) {
            let Ok(mut s) = stream else { break };
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let resp = format!(
                "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = s.write_all(resp.as_bytes());
            let _ = s.flush();
        }
    });
    format!("http://{addr}")
}

#[test]
fn cli_connect_and_export_key_protections() {
    use base64::Engine as _;
    use std::io::Write as _;
    let dir = tempdir().unwrap();
    let vault_path = dir.path().join("owner.vault");
    let key_path = dir.path().join("owner.key");
    let exported_path = dir.path().join("exported.key");
    let pw = "test-master-password-99";

    // 1. Init with --password-stdin and --key-file
    let (code, v, _, stderr) = run_json_stdin(
        &vault_path,
        &key_path,
        &["init", "--name", "Owner Hub", "--password-stdin"],
        &format!("{pw}\n"),
    );
    assert_eq!(code, 0, "{v} {stderr}");
    let orig_vid = v["data"]["vault_id"].as_str().unwrap().to_string();

    // 2. export-key without --yes fails fast in non-interactive mode
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rvaultwiki-cli"));
    cmd.args([
        "--vault",
        vault_path.to_str().unwrap(),
        "--json",
        "export-key",
        "--out",
        exported_path.to_str().unwrap(),
        "--password-stdin",
    ])
    .stdin(std::process::Stdio::piped())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(format!("{pw}\n").as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success());
    assert!(!exported_path.exists());

    // 3. export-key with --yes --password-stdin succeeds, creates 0600 file, never leaks key
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rvaultwiki-cli"));
    cmd.args([
        "--vault",
        vault_path.to_str().unwrap(),
        "--json",
        "export-key",
        "--out",
        exported_path.to_str().unwrap(),
        "--yes",
        "--password-stdin",
    ])
    .stdin(std::process::Stdio::piped())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(format!("{pw}\n").as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(out.status.success(), "stdout={stdout} stderr={stderr}");
    let exported_hex = std::fs::read_to_string(&exported_path)
        .unwrap()
        .trim()
        .to_string();
    assert_eq!(exported_hex.len(), 64);
    assert!(!stdout.contains(&exported_hex) && !stderr.contains(&exported_hex));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&exported_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    // 4. Refuses to overwrite existing key file without --force
    let (code, v) = run_json(
        &vault_path,
        &key_path,
        &[
            "export-key",
            "--out",
            exported_path.to_str().unwrap(),
            "--yes",
        ],
    );
    assert_ne!(code, 0);
    assert!(v["error"].as_str().unwrap().contains("--force"));

    // 5. Exported key file unlocks the vault
    let (code, v) = run_json(&vault_path, &exported_path, &["list"]);
    assert_eq!(code, 0, "{v}");

    // 6. Connect with --server --no-sync saves sync config
    let (code, v, _, stderr) = run_json_stdin(
        &vault_path,
        &key_path,
        &["connect", "--server", "http://127.0.0.1:9999", "--no-sync"],
        "tok-secret-123\n",
    );
    assert_eq!(code, 0, "{v} {stderr}");
    assert_eq!(v["data"]["vault_id"], orig_vid);
    assert_eq!(v["data"]["server_url"], "http://127.0.0.1:9999");
    assert_eq!(v["data"]["synced"], false);

    // 7. Connect with --invite --no-sync adopts a new vault_id from rvault-invite:v1:
    let invite_vault_path = dir.path().join("invite.vault");
    let invite_key_path = dir.path().join("invite.key");
    let (code, _, _, _) = run_json_stdin(
        &invite_vault_path,
        &invite_key_path,
        &["init", "--name", "Invite Hub", "--password-stdin"],
        &format!("{pw}\n"),
    );
    assert_eq!(code, 0);
    let target_vid = "11111111-2222-4333-8444-555555555555";
    let inv_payload = serde_json::json!({
        "v": 1,
        "url": "http://127.0.0.1:9998",
        "vault_id": target_vid,
        "token": "tok-admin-456",
        "label": "Test Invite"
    });
    let inv_code = format!(
        "rvault-invite:v1:{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&inv_payload).unwrap())
    );
    let (code, v, _, stderr) = run_json_stdin(
        &invite_vault_path,
        &invite_key_path,
        &["connect", "--invite", "--no-sync"],
        &format!("{inv_code}\n{pw}\n"),
    );
    assert_eq!(code, 0, "{v} {stderr}");
    assert_eq!(v["data"]["vault_id"], target_vid);
    assert_eq!(v["data"]["server_url"], "http://127.0.0.1:9998");
    let (code, v) = run_json(&invite_vault_path, &invite_key_path, &["list"]);
    assert_eq!(code, 0, "{v}");

    // 8. export-key is blocked on a member vault
    let mut mem_v = rvaultwiki_core::Vault::open(&vault_path, pw).unwrap();
    mem_v
        .set_membership(&rvaultwiki_core::membership::Membership {
            role: Some(rvaultwiki_core::membership::SyncRole::Member),
            token_id: Some("tok_m".into()),
            joined_by_invite: true,
        })
        .unwrap();
    drop(mem_v);
    let blocked_path = dir.path().join("blocked.key");
    let (code, v) = run_json(
        &vault_path,
        &key_path,
        &[
            "export-key",
            "--out",
            blocked_path.to_str().unwrap(),
            "--yes",
        ],
    );
    assert_ne!(code, 0);
    assert!(v["error"].as_str().unwrap().contains("member"));
    assert!(!blocked_path.exists());
}

#[test]
fn cli_mounts_follow_and_revocation_rules() {
    use rvaultwiki_core::membership::{Membership, SyncRole};
    use rvaultwiki_core::model::VaultMount;
    use rvaultwiki_core::vault::SyncConfig;
    use rvaultwiki_core::Vault;

    let dir = tempdir().unwrap();
    let primary_path = dir.path().join("primary.vault");
    let primary_key = dir.path().join("primary.key");
    let mounts_dir = dir.path().join("mounts");
    std::fs::create_dir_all(&mounts_dir).unwrap();

    let (code, v) = run_json(&primary_path, &primary_key, &["init", "--name", "Primary"]);
    assert_eq!(code, 0, "{v}");

    let tmp_shared = dir.path().join("tmp.vault");
    let mut sv = Vault::create(&tmp_shared, "Ops Shared", "shared-pw-12345").unwrap();
    sv.enable_outlines().unwrap();
    let sv_id = sv.vault_id().to_string();
    let sv_key_b64 = rvaultwiki_core::crypto::b64(&sv.export_data_key());
    let _ = sv
        .add_outline_node(
            None,
            "Ops Todo",
            rvaultwiki_core::OutlineStatus::Open,
            "Owner",
            vec![],
            None,
            None,
        )
        .unwrap();
    drop(sv);
    let mounted_file = mounts_dir.join(format!("{sv_id}.vault"));
    std::fs::rename(&tmp_shared, &mounted_file).unwrap();

    let mut pv = Vault::open_with_key(
        &primary_path,
        &hex_to_bytes(&std::fs::read_to_string(&primary_key).unwrap()),
    )
    .unwrap();
    pv.save_mount(VaultMount {
        id: VaultMount::new_id(),
        shared_vault_id: sv_id.clone(),
        display_name: "Ops Shared".into(),
        link_prefix: "Ops".into(),
        data_key_b64: sv_key_b64.clone(),
        sync_server_url: None,
        sync_token: None,
        created_at: 0,
        modified_at: 0,
        device_id: String::new(),
    })
    .unwrap();
    drop(pv);

    // 1. mounts lists the mount without exposing data_key_b64
    let (code, v) = run_json(&primary_path, &primary_key, &["mounts"]);
    assert_eq!(code, 0, "{v}");
    let mounts_arr = v["data"].as_array().unwrap();
    assert_eq!(mounts_arr.len(), 1);
    assert_eq!(mounts_arr[0]["link_prefix"], "Ops");
    assert_eq!(mounts_arr[0]["exists"], true);
    assert!(!v.to_string().contains(&sv_key_b64));

    // 2. --mount Ops read reads the mounted vault outline
    let (code, v) = run_json(&primary_path, &primary_key, &["--mount", "Ops", "read"]);
    assert_eq!(code, 0, "{v}");
    assert!(v.to_string().contains("Ops Todo"));

    // 3. --mount Ops add writes to the mounted vault, not the primary vault
    let (code, v) = run_json(
        &primary_path,
        &primary_key,
        &[
            "--mount",
            "Ops",
            "add",
            "--text",
            "Mounted Task",
            "--status",
            "open",
        ],
    );
    assert_eq!(code, 0, "{v}");
    let (code, pv_list) = run_json(&primary_path, &primary_key, &["list"]);
    assert_eq!(code, 0);
    assert!(!pv_list.to_string().contains("Mounted Task"));

    // 4a. Unknown-role standalone vault is KEPT on 403 token_revoked
    let revoked_url = spawn_mock_http_server("403 Forbidden", r#"{"error":"token_revoked"}"#);
    let unk_vault = dir.path().join("unknown.vault");
    let unk_key = dir.path().join("unknown.key");
    let (code, _) = run_json(&unk_vault, &unk_key, &["init", "--name", "Unknown Role"]);
    assert_eq!(code, 0);
    let (code, _, _, _) = run_json_stdin(
        &unk_vault,
        &unk_key,
        &["connect", "--server", &revoked_url, "--no-sync"],
        "tok-unk\n",
    );
    assert_eq!(code, 0);
    let (code, v) = run_json(&unk_vault, &unk_key, &["sync"]);
    assert_ne!(code, 0);
    assert_eq!(v["data"]["wiped"], false);
    assert!(unk_vault.exists());

    // 4b. Owner standalone vault is KEPT on 410 vault_wiped
    let wiped_url = spawn_mock_http_server("410 Gone", r#"{"error":"vault_wiped"}"#);
    let own_vault = dir.path().join("own.vault");
    let own_key = dir.path().join("own.key");
    let (code, _) = run_json(&own_vault, &own_key, &["init", "--name", "Owner Copy"]);
    assert_eq!(code, 0);
    let mut ov = Vault::open_with_key(
        &own_vault,
        &hex_to_bytes(&std::fs::read_to_string(&own_key).unwrap()),
    )
    .unwrap();
    ov.set_membership(&Membership {
        role: Some(SyncRole::Owner),
        ..Default::default()
    })
    .unwrap();
    ov.set_sync_config(&SyncConfig {
        server_url: wiped_url,
        token: "tok-own".into(),
    })
    .unwrap();
    drop(ov);
    let (code, v) = run_json(&own_vault, &own_key, &["sync"]);
    assert_ne!(code, 0);
    assert_eq!(v["data"]["wiped"], false);
    assert!(own_vault.exists());

    // 4c. Confirmed member standalone vault IS DELETED on 403 token_revoked
    let revoked_url2 = spawn_mock_http_server("403 Forbidden", r#"{"error":"token_revoked"}"#);
    let mem_vault = dir.path().join("member.vault");
    let mem_key = dir.path().join("member.key");
    let (code, _) = run_json(&mem_vault, &mem_key, &["init", "--name", "Member Copy"]);
    assert_eq!(code, 0);
    let mut mv = Vault::open_with_key(
        &mem_vault,
        &hex_to_bytes(&std::fs::read_to_string(&mem_key).unwrap()),
    )
    .unwrap();
    mv.set_membership(&Membership {
        role: Some(SyncRole::Member),
        joined_by_invite: true,
        ..Default::default()
    })
    .unwrap();
    mv.set_sync_config(&SyncConfig {
        server_url: revoked_url2,
        token: "tok-mem".into(),
    })
    .unwrap();
    drop(mv);
    let (code, v) = run_json(&mem_vault, &mem_key, &["sync"]);
    assert_ne!(code, 0);
    assert_eq!(v["data"]["wiped"], true);
    assert_eq!(v["data"]["reason"], "token_revoked");
    assert!(!mem_vault.exists());

    // 4d. Confirmed member MOUNTED vault IS DELETED + unmounted from primary on 403 token_revoked
    let revoked_url3 = spawn_mock_http_server("403 Forbidden", r#"{"error":"token_revoked"}"#);
    let mut msv = Vault::open_with_key(
        &mounted_file,
        &rvaultwiki_core::crypto::unb64(&sv_key_b64).unwrap(),
    )
    .unwrap();
    msv.set_membership(&Membership {
        role: Some(SyncRole::Member),
        joined_by_invite: true,
        ..Default::default()
    })
    .unwrap();
    msv.set_sync_config(&SyncConfig {
        server_url: revoked_url3,
        token: "tok-mounted-mem".into(),
    })
    .unwrap();
    drop(msv);
    let (code, v) = run_json(&primary_path, &primary_key, &["--mount", "Ops", "sync"]);
    assert_ne!(code, 0);
    assert_eq!(v["data"]["wiped"], true);
    assert!(!mounted_file.exists());
    let (code, v) = run_json(&primary_path, &primary_key, &["mounts"]);
    assert_eq!(code, 0);
    assert_eq!(v["data"].as_array().unwrap().len(), 0);
}

fn hex_to_bytes(s: &str) -> Vec<u8> {
    let t = s.trim();
    (0..t.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&t[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn edit_links_on_existing_node() {
    let dir = tempdir().unwrap();
    let vault = dir.path().join("links.vault");
    let key = dir.path().join("links.key");
    let (code, _) = run_json(&vault, &key, &["init", "--name", "Links"]);
    assert_eq!(code, 0);
    let (code, root) = run_json(
        &vault,
        &key,
        &["add", "--text", "Outline", "--status", "info"],
    );
    assert_eq!(code, 0, "{root}");
    let root_id = root["data"]["node"]["id"].as_str().unwrap().to_string();
    let (code, item) = run_json(
        &vault,
        &key,
        &["add", "--parent", &root_id, "--text", "Read the docs"],
    );
    assert_eq!(code, 0, "{item}");
    let id = item["data"]["node"]["id"].as_str().unwrap().to_string();
    let rev = item["data"]["node"]["head_rev"]
        .as_str()
        .unwrap()
        .to_string();

    let (code, out) = run_json(
        &vault,
        &key,
        &[
            "edit",
            &id,
            "--link",
            "Docs=https://example.com",
            "--link",
            "Spec=Design Notes",
            "--expect-rev",
            &rev,
        ],
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["data"]["outcome"], "saved");
    let links = out["data"]["node"]["links"].as_array().unwrap();
    assert_eq!(links.len(), 2);
    assert_eq!(links[0]["target"], "https://example.com");
    assert_eq!(out["data"]["node"]["text"], "Read the docs");
    let rev2 = out["data"]["node"]["head_rev"]
        .as_str()
        .unwrap()
        .to_string();

    // Stale rev is a conflict (exit code 2).
    let (code, conflict) = run_json(
        &vault,
        &key,
        &["edit", &id, "--clear-links", "--expect-rev", &rev],
    );
    assert_eq!(code, 2, "{conflict}");

    let (code, cleared) = run_json(
        &vault,
        &key,
        &[
            "edit",
            &id,
            "--clear-links",
            "--link",
            "Runbook=node_456",
            "--expect-rev",
            &rev2,
        ],
    );
    assert_eq!(code, 0, "{cleared}");
    let links = cleared["data"]["node"]["links"].as_array().unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0]["label"], "Runbook");

    // Neither text nor links: error.
    let rev3 = cleared["data"]["node"]["head_rev"]
        .as_str()
        .unwrap()
        .to_string();
    let (code, _) = run_json(&vault, &key, &["edit", &id, "--expect-rev", &rev3]);
    assert_ne!(code, 0);
}

fn noisy_bmp(path: &std::path::Path, w: u32, h: u32) {
    // Uncompressed 24-bit BMP with photo-like noise, so it is large before shrinking.
    let row = (w * 3).div_ceil(4) * 4;
    let size = 54 + row * h;
    let mut b = Vec::with_capacity(size as usize);
    b.extend_from_slice(b"BM");
    b.extend_from_slice(&size.to_le_bytes());
    b.extend_from_slice(&[0; 4]);
    b.extend_from_slice(&54u32.to_le_bytes());
    b.extend_from_slice(&40u32.to_le_bytes());
    b.extend_from_slice(&(w as i32).to_le_bytes());
    b.extend_from_slice(&(h as i32).to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&24u16.to_le_bytes());
    b.extend_from_slice(&[0; 24]);
    let mut seed = 12345u32;
    for y in 0..h {
        let start = b.len();
        for x in 0..w {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let n = (seed >> 24) as u8 / 3;
            b.push(((x * 255 / w) as u8).wrapping_add(n));
            b.push(((y * 255 / h) as u8).wrapping_add(n));
            b.push((128u8).wrapping_add(n));
        }
        b.resize(start + row as usize, 0);
    }
    std::fs::write(path, b).unwrap();
}

#[test]
fn page_commands_create_edit_attach_and_delete() {
    let dir = tempdir().unwrap();
    let vault = dir.path().join("pages.vault");
    let key = dir.path().join("pages.key");
    let (code, init) = run_json(&vault, &key, &["init", "--name", "Pages"]);
    assert_eq!(code, 0, "{init}");

    // create
    let (code, created) = run_json(
        &vault,
        &key,
        &[
            "page",
            "create",
            "--title",
            "Parts - Box 1",
            "--body",
            "# Box 1\n",
            "--author",
            "Agent A",
        ],
    );
    assert_eq!(code, 0, "{created}");
    let id = created["data"]["id"].as_str().unwrap().to_string();
    let rev = created["data"]["rev"].as_str().unwrap().to_string();

    // list shows it
    let (code, list) = run_json(&vault, &key, &["page", "list"]);
    assert_eq!(code, 0, "{list}");
    assert!(list["data"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["id"] == id.as_str() && p["title"] == "Parts - Box 1"));

    // edit by title, then a stale revision is refused with exit code 2
    let (code, edited) = run_json(
        &vault,
        &key,
        &[
            "page",
            "edit",
            "Parts - Box 1",
            "--append=- B1-07 M3 screws",
            "--expect-rev",
            &rev,
        ],
    );
    assert_eq!(code, 0, "{edited}");
    let rev2 = edited["data"]["rev"].as_str().unwrap().to_string();
    assert_ne!(rev, rev2);
    let (code, stale) = run_json(
        &vault,
        &key,
        &[
            "page",
            "edit",
            &id,
            "--body",
            "overwrite",
            "--expect-rev",
            &rev,
        ],
    );
    assert_eq!(code, 2, "{stale}");
    assert_eq!(stale["data"]["outcome"], "conflict");

    // read by id
    let (code, read) = run_json(&vault, &key, &["page", "read", &id]);
    assert_eq!(code, 0, "{read}");
    assert!(read["data"]["body"]
        .as_str()
        .unwrap()
        .contains("B1-07 M3 screws"));
    assert_eq!(read["data"]["rev"], rev2.as_str());

    // attach a big picture: it is shrunk and inserted
    let photo = dir.path().join("box1.bmp");
    noisy_bmp(&photo, 3200, 2400);
    let before = std::fs::metadata(&photo).unwrap().len();
    let (code, att) = run_json(
        &vault,
        &key,
        &[
            "page",
            "attach",
            "Parts - Box 1",
            "--file",
            photo.to_str().unwrap(),
            "--insert",
            "--alt",
            "Box 1",
            "--expect-rev",
            &rev2,
        ],
    );
    assert_eq!(code, 0, "{att}");
    assert_eq!(att["data"]["shrunk"], true);
    let stored = att["data"]["attachment"]["size"].as_u64().unwrap();
    assert!(stored < before, "stored {stored} before {before}");
    assert!(stored <= 2 * 1024 * 1024, "stored {stored}");
    let att_id = att["data"]["attachment"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(att["data"]["attachment"]["mime_type"]
        .as_str()
        .unwrap()
        .starts_with("image/"));
    let rev3 = att["data"]["page"]["rev"].as_str().unwrap().to_string();

    let (code, read) = run_json(&vault, &key, &["page", "read", &id]);
    assert_eq!(code, 0, "{read}");
    let body = read["data"]["body"].as_str().unwrap();
    assert!(
        body.contains(&format!("![Box 1](attachment:{att_id})")),
        "{body}"
    );
    assert_eq!(read["data"]["attachments"].as_array().unwrap().len(), 1);

    // --insert without --expect-rev is refused
    let (code, missing) = run_json(
        &vault,
        &key,
        &[
            "page",
            "attach",
            &id,
            "--file",
            photo.to_str().unwrap(),
            "--insert",
        ],
    );
    assert_ne!(code, 0, "{missing}");

    // a video over 20 MB is refused with a hint to link it
    let video = dir.path().join("tour.mov");
    std::fs::write(&video, vec![0u8; 20 * 1024 * 1024 + 1]).unwrap();
    let (code, refused) = run_json(
        &vault,
        &key,
        &["page", "attach", &id, "--file", video.to_str().unwrap()],
    );
    assert_ne!(code, 0, "{refused}");
    let err = refused["error"].as_str().unwrap();
    assert!(
        err.contains("Videos over 20 MB") && err.contains("link"),
        "{err}"
    );
    let (_, read) = run_json(&vault, &key, &["page", "read", &id]);
    assert_eq!(read["data"]["attachments"].as_array().unwrap().len(), 1);

    // a small video is stored
    let small = dir.path().join("short.mp4");
    std::fs::write(&small, vec![0u8; 1024]).unwrap();
    let (code, ok) = run_json(
        &vault,
        &key,
        &["page", "attach", &id, "--file", small.to_str().unwrap()],
    );
    assert_eq!(code, 0, "{ok}");

    // delete
    let (code, deleted) = run_json(
        &vault,
        &key,
        &["page", "delete", &id, "--expect-rev", &rev3],
    );
    assert_eq!(code, 0, "{deleted}");
    let (code, gone) = run_json(&vault, &key, &["page", "read", &id]);
    assert_ne!(code, 0, "{gone}");
}

#[test]
fn page_help_includes_examples() {
    for args in [
        vec!["page", "--help"],
        vec!["page", "list", "--help"],
        vec!["page", "read", "--help"],
        vec!["page", "create", "--help"],
        vec!["page", "edit", "--help"],
        vec!["page", "attach", "--help"],
        vec!["page", "delete", "--help"],
    ] {
        let out = cli().args(&args).output().unwrap();
        assert!(out.status.success(), "help failed for {args:?}");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            text.contains("Examples:"),
            "missing Examples in {args:?}: {text}"
        );
    }
}

#[test]
fn page_insert_keeps_blank_line_and_timestamps_are_utc() {
    let dir = tempdir().unwrap();
    let vault = dir.path().join("insert.vault");
    let key = dir.path().join("insert.key");
    let (code, init) = run_json(&vault, &key, &["init", "--name", "Insert"]);
    assert_eq!(code, 0, "{init}");

    let (code, created) = run_json(
        &vault,
        &key,
        &[
            "page",
            "create",
            "--title",
            "Parts - Box 2",
            "--body",
            "# Box 2\n\n- B2-01 bolts\n- B2-02 nuts",
        ],
    );
    assert_eq!(code, 0, "{created}");
    let id = created["data"]["id"].as_str().unwrap().to_string();
    let rev = created["data"]["rev"].as_str().unwrap().to_string();

    let photo = dir.path().join("box2.bmp");
    noisy_bmp(&photo, 320, 240);
    let (code, att) = run_json(
        &vault,
        &key,
        &[
            "page",
            "attach",
            &id,
            "--file",
            photo.to_str().unwrap(),
            "--insert",
            "--alt",
            "Box 2",
            "--expect-rev",
            &rev,
        ],
    );
    assert_eq!(code, 0, "{att}");
    let att_id = att["data"]["attachment"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let (code, read) = run_json(&vault, &key, &["page", "read", &id]);
    assert_eq!(code, 0, "{read}");
    let body = read["data"]["body"].as_str().unwrap();
    let expected =
        format!("# Box 2\n\n- B2-01 bolts\n- B2-02 nuts\n\n![Box 2](attachment:{att_id})\n");
    assert_eq!(body, expected);

    // timestamps are ISO 8601 UTC with a Z suffix, in JSON and plain output
    let iso = |s: &str| {
        s.len() == 20 && s.ends_with('Z') && s.as_bytes()[10] == b'T' && s.as_bytes()[4] == b'-'
    };
    let updated = read["data"]["updated"].as_str().unwrap();
    assert!(iso(updated), "read updated {updated}");
    let (_, list) = run_json(&vault, &key, &["page", "list"]);
    let listed = list["data"][0]["updated"].as_str().unwrap();
    assert!(iso(listed), "list updated {listed}");
    for args in [vec!["page", "list"], vec!["page", "read", id.as_str()]] {
        let out = cli()
            .arg("--vault")
            .arg(&vault)
            .arg("--key-file")
            .arg(&key)
            .args(&args)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains(updated), "plain {args:?}: {text}");
    }

    let out = cli().args(["page", "edit", "--help"]).output().unwrap();
    let help = String::from_utf8_lossy(&out.stdout);
    assert!(help.contains("--append=\"- B1-07 M3 screws\""), "{help}");
}
