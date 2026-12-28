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
    let v: Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("invalid json ({e}): stdout={stdout} stderr={}", String::from_utf8_lossy(&out.stderr)));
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
    ] {
        let out = cli().args(&args).output().unwrap();
        assert!(out.status.success(), "help failed for {args:?}");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("Examples:"), "missing Examples in {args:?}: {text}");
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
        &["add", "--text", "Operations Plan", "--status", "info", "--author", "Owner"],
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
    let c1_rev = c1_res["data"]["node"]["head_rev"].as_str().unwrap().to_string();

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
    assert!(!c2_res["warnings"].as_array().unwrap().is_empty(), "expected concision warnings");
    let c2_id = c2_res["data"]["node"]["id"].as_str().unwrap().to_string();
    let c2_rev = c2_res["data"]["node"]["head_rev"].as_str().unwrap().to_string();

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
    let c1_rev2 = edit_res["data"]["node"]["head_rev"].as_str().unwrap().to_string();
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
        &["status", &c1_id, "done", "--expect-rev", &c1_rev2, "--author", "Owner"],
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
    let (code, cs2) = run_json(&vault, &key, &["changes-since", "--cursor", &cursor_str, "--no-sync"]);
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
    let (code, arch) = run_json(&vault, &key, &["archive", &root_id, "--page-name", "Archived Ops"]);
    assert_eq!(code, 0, "{arch}");
    assert_eq!(arch["data"]["page"]["display_name"], "Archived Ops");
    assert_eq!(arch["data"]["archived_node_ids"].as_array().unwrap().len(), 3);
}
