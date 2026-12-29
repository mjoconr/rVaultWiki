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
    use std::process::Stdio;
    let mut child = cli()
        .arg("--vault")
        .arg(vault)
        .arg("--key-file")
        .arg(key)
        .arg("--json")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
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
