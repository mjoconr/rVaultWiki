//! End-to-end client sync tests: two devices syncing one rVaultWiki vault
//! through a tiny in-memory mock of the shared **rVaultSync** server
//! (`rvault-sync-server`, <https://github.com/mjoconr/rVaultSync>).
//!
//! The real server lives in its own repository and is covered by its own
//! tests; this mock speaks the same wire protocol (`/health`,
//! `GET /v1/vaults/{id}/pull`, `POST /v1/vaults/{id}/push`, bearer tokens,
//! optimistic-concurrency 409, compaction to the newest version per record)
//! so the client keeps full end-to-end coverage here.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use rvaultwiki_core::crypto::KdfParams;
use rvaultwiki_core::model::{Page, SecretKind};
use rvaultwiki_core::sync::valid_vault_id;
use rvaultwiki_core::sync::{
    join_vault, sync_vault, Envelope, PushRequest, StoredEnvelope, SyncClient,
};
use rvaultwiki_core::vault::SyncConfig;
use rvaultwiki_core::{Error, Vault};
use serde::Deserialize;
use uuid::Uuid;

const PW: &str = "wiki master pw";
const TOKEN: &str = "test-token-0123456789abcdef";
const PAGE_SIZE: usize = 500;

// ---------------------------------------------------------------- mock server

#[derive(Default)]
struct MockState {
    /// Global bearer token accepted for every vault.
    global_token: Option<String>,
    /// Per-vault bearer tokens: vault id → token.
    vault_tokens: HashMap<String, String>,
    /// Stored rows: (vault id, seq, envelope).
    rows: Vec<(String, i64, Envelope)>,
    next_seq: i64,
}

type Shared = Arc<Mutex<MockState>>;

#[derive(Clone, Copy)]
enum Auth {
    Global,
    Vault,
}

impl Auth {
    fn state(self) -> Shared {
        let mut s = MockState::default();
        match self {
            Auth::Global => s.global_token = Some(TOKEN.into()),
            Auth::Vault => {
                s.vault_tokens
                    .insert("vault-one".into(), "vault-one-token-123456".into());
            }
        }
        Arc::new(Mutex::new(s))
    }
}

fn err(status: StatusCode, msg: &str) -> Response {
    (status, Json(serde_json::json!({"error": msg}))).into_response()
}

fn authorize(st: &MockState, headers: &HeaderMap, vault_id: &str) -> Result<(), Response> {
    if !valid_vault_id(vault_id) {
        return Err(err(StatusCode::BAD_REQUEST, "invalid vault id"));
    }
    let token = headers
        .get("authorization")
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .unwrap_or("");
    let ok = !token.is_empty()
        && (st.global_token.as_deref() == Some(token)
            || st.vault_tokens.get(vault_id).map(String::as_str) == Some(token));
    if ok {
        Ok(())
    } else {
        Err(err(StatusCode::UNAUTHORIZED, "unauthorized"))
    }
}

#[derive(Deserialize)]
struct PullQuery {
    #[serde(default)]
    since: i64,
}

async fn health() -> Json<serde_json::Value> {
    Json(serde_json::json!({"status": "ok", "service": "rvault-sync-server-mock"}))
}

async fn pull(
    State(state): State<Shared>,
    UrlPath(vault_id): UrlPath<String>,
    Query(q): Query<PullQuery>,
    headers: HeaderMap,
) -> Response {
    let st = state.lock().unwrap();
    if let Err(r) = authorize(&st, &headers, &vault_id) {
        return r;
    }
    let since = q.since.max(0);
    let mut envelopes: Vec<StoredEnvelope> = st
        .rows
        .iter()
        .filter(|(v, seq, _)| *v == vault_id && *seq > since)
        .map(|(_, seq, e)| StoredEnvelope {
            seq: *seq,
            envelope: e.clone(),
        })
        .collect();
    envelopes.sort_by_key(|e| e.seq);
    let has_more = envelopes.len() > PAGE_SIZE;
    envelopes.truncate(PAGE_SIZE);
    let latest_seq = st
        .rows
        .iter()
        .filter(|(v, _, _)| *v == vault_id)
        .map(|(_, seq, _)| *seq)
        .max()
        .unwrap_or(0);
    Json(serde_json::json!({
        "envelopes": envelopes,
        "latest_seq": latest_seq,
        "has_more": has_more,
    }))
    .into_response()
}

async fn push(
    State(state): State<Shared>,
    UrlPath(vault_id): UrlPath<String>,
    headers: HeaderMap,
    Json(req): Json<PushRequest>,
) -> Response {
    let mut st = state.lock().unwrap();
    if let Err(r) = authorize(&st, &headers, &vault_id) {
        return r;
    }
    for e in &req.envelopes {
        if !valid_vault_id(&e.record_id) || !valid_vault_id(&e.device_id) {
            return err(StatusCode::BAD_REQUEST, "invalid record or device id");
        }
        if base64::engine::general_purpose::STANDARD
            .decode(&e.ciphertext)
            .is_err()
        {
            return err(StatusCode::BAD_REQUEST, "ciphertext must be base64");
        }
    }
    let conflict = req.envelopes.iter().any(|e| {
        st.rows
            .iter()
            .any(|(v, seq, s)| *v == vault_id && s.record_id == e.record_id && *seq > req.base_seq)
    });
    if conflict {
        return err(
            StatusCode::CONFLICT,
            "record changed on server; pull and retry",
        );
    }
    for e in &req.envelopes {
        st.next_seq += 1;
        let seq = st.next_seq;
        st.rows
            .retain(|(v, _, s)| !(*v == vault_id && s.record_id == e.record_id));
        st.rows.push((vault_id.clone(), seq, e.clone()));
    }
    let latest_seq = st
        .rows
        .iter()
        .filter(|(v, _, _)| *v == vault_id)
        .map(|(_, seq, _)| *seq)
        .max()
        .unwrap_or(0);
    Json(serde_json::json!({"accepted": req.envelopes.len(), "latest_seq": latest_seq}))
        .into_response()
}

async fn start_server(auth: Auth) -> (String, Shared) {
    let state = auth.state();
    let app = Router::new()
        .route("/health", get(health))
        .route("/v1/vaults/{vault_id}/pull", get(pull))
        .route("/v1/vaults/{vault_id}/push", post(push))
        .with_state(Arc::clone(&state));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), state)
}

/// Everything the (mock) server holds, as JSON — the stand-in for the server's
/// on-disk database in the zero-knowledge check.
fn stored_bytes(state: &Shared) -> String {
    let st = state.lock().unwrap();
    serde_json::to_string(
        &st.rows
            .iter()
            .map(|(v, seq, e)| serde_json::json!({"vault": v, "seq": seq, "envelope": e}))
            .collect::<Vec<_>>(),
    )
    .unwrap()
}

/// Comparable view of a vault's pages (ignores device-local bookkeeping).
fn snapshot(v: &Vault) -> BTreeMap<Uuid, (String, String, Vec<String>)> {
    v.pages()
        .map(|p| {
            (
                p.id,
                (p.display_name.clone(), p.body_md.clone(), p.aliases.clone()),
            )
        })
        .collect()
}

fn conflict_copies_of(v: &Vault, id: Uuid) -> Vec<&Page> {
    v.pages().filter(|p| p.conflict_of == Some(id)).collect()
}

fn sync_cfg(url: &str) -> SyncConfig {
    SyncConfig {
        server_url: url.to_string(),
        token: TOKEN.into(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_devices_converge_and_never_lose_edits() {
    let dir = tempfile::tempdir().unwrap();
    let (url, server) = start_server(Auth::Global).await;
    let cfg = sync_cfg(&url);
    let client = SyncClient::from_config(&cfg).unwrap();
    assert!(client.health().await.unwrap());

    // ---------------- Device A (Mac) creates the vault
    let mut a = Vault::create_with_kdf(
        dir.path().join("a.vault"),
        "Quokka Brain",
        PW,
        KdfParams::insecure_for_tests(),
    )
    .unwrap();
    a.set_sync_config(&cfg).unwrap();
    let index = a.ensure_default_page().unwrap();
    let server_page = a
        .create_page(
            "Wombat Server",
            "runs Platypus OS\nadmin password: Numbat#2026",
        )
        .unwrap();
    a.extract_all_secrets(server_page.id).unwrap();
    let doomed = a.create_page("Doomed Page", "delete me").unwrap();
    let shared = a.create_page("Shared Notes", "original text").unwrap();
    let att = a
        .add_attachment(
            server_page.id,
            "echidna.txt",
            "text/plain",
            b"bilby attachment".to_vec(),
        )
        .unwrap();

    let r = sync_vault(&mut a, &client).await.unwrap();
    // keyring + meta + 4 pages + 1 secret + 1 attachment
    assert_eq!(r.pushed, 8, "{r:?}");
    assert!(a.pending_envelopes().unwrap().is_empty());

    // ---------------- Device B (Linux MacBook) joins with the master password
    let bad = join_vault(
        dir.path().join("bad.vault"),
        a.vault_id(),
        "wrong password",
        &cfg,
    )
    .await;
    assert!(matches!(bad, Err(Error::WrongPassword)));
    assert!(!dir.path().join("bad.vault").exists());
    let (mut b, rb) = join_vault(dir.path().join("b.vault"), a.vault_id(), PW, &cfg)
        .await
        .unwrap();
    assert!(rb.pulled >= 7, "{rb:?}");
    assert_eq!(b.meta().vault_name, "Quokka Brain");
    assert_eq!(b.default_page_id(), Some(index));
    assert_eq!(snapshot(&a), snapshot(&b));
    assert_eq!(
        b.secrets_for(server_page.id)[0].value.as_str(),
        "Numbat#2026"
    );
    assert_eq!(b.attachment(att.id).unwrap().data, b"bilby attachment");
    assert_ne!(a.device_id(), b.device_id());

    // ---------------- Offline edits on both devices
    a.update_page_body(shared.id, "edited on the Mac").unwrap();
    let new_a = a.create_page("Mac Only Page", "from A").unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    b.update_page_body(shared.id, "edited on Linux later")
        .unwrap();
    b.delete_page(doomed.id).unwrap();
    let new_b = b.create_page("Linux Only Page", "from B").unwrap();
    let sec_b = b
        .add_secret(
            new_b.id,
            "Kookaburra token",
            SecretKind::BearerToken,
            "kooka-token-value",
            "",
        )
        .unwrap();

    // ---------------- Sync: A, then B (merges), then A catches up
    sync_vault(&mut a, &client).await.unwrap();
    let rb = sync_vault(&mut b, &client).await.unwrap();
    assert_eq!(rb.conflicts, 1, "{rb:?}");
    assert_eq!(rb.conflict_copies, 1, "{rb:?}");
    sync_vault(&mut a, &client).await.unwrap();
    sync_vault(&mut b, &client).await.unwrap();
    assert!(a.pending_envelopes().unwrap().is_empty());
    assert!(b.pending_envelopes().unwrap().is_empty());

    // ---------------- Converged & nothing lost
    assert_eq!(snapshot(&a), snapshot(&b), "devices must converge exactly");
    for v in [&a, &b] {
        assert_eq!(
            v.page(shared.id).unwrap().body_md,
            "edited on Linux later",
            "later edit wins"
        );
        let copies = conflict_copies_of(v, shared.id);
        assert_eq!(copies.len(), 1);
        assert_eq!(
            copies[0].body_md, "edited on the Mac",
            "loser preserved as a conflict copy"
        );
        assert!(
            copies[0]
                .display_name
                .starts_with("Shared Notes (Conflict "),
            "{}",
            copies[0].display_name
        );
        assert!(v.page(doomed.id).is_none(), "delete synced");
        assert!(v.page(new_a.id).is_some() && v.page(new_b.id).is_some());
        assert_eq!(
            v.secret(sec_b.id).unwrap().value.as_str(),
            "kooka-token-value"
        );
    }

    // ---------------- Zero knowledge: no plaintext on the server
    let server_bytes = stored_bytes(&server);
    let hay = server_bytes.to_lowercase();
    for needle in [
        "quokka",
        "wombat",
        "platypus",
        "numbat",
        "doomed",
        "shared notes",
        "edited on",
        "kookaburra",
        "kooka-token",
        "echidna",
        "bilby",
        "conflict",
    ] {
        assert!(!hay.contains(needle), "server stored plaintext '{needle}'");
    }
    let page = client.pull(a.vault_id(), 0).await.unwrap();
    let api = serde_json::to_string(&page).unwrap().to_lowercase();
    assert!(!api.contains("wombat") && !api.contains("numbat"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejected_envelopes_hold_the_cursor_and_block_joining() {
    let dir = tempfile::tempdir().unwrap();
    let (url, server) = start_server(Auth::Global).await;
    let cfg = sync_cfg(&url);
    let client = SyncClient::from_config(&cfg).unwrap();
    let mut a = Vault::create_with_kdf(
        dir.path().join("a.vault"),
        "V",
        PW,
        KdfParams::insecure_for_tests(),
    )
    .unwrap();
    a.create_page("First", "one").unwrap();
    sync_vault(&mut a, &client).await.unwrap();
    let (mut b, _) = join_vault(dir.path().join("b.vault"), a.vault_id(), PW, &cfg)
        .await
        .unwrap();

    // A damaged / tampered envelope lands on the server…
    let bad_seq = {
        let mut st = server.lock().unwrap();
        st.next_seq += 1;
        let seq = st.next_seq;
        let env = Envelope {
            record_id: Uuid::new_v4().to_string(),
            device_id: "other-device".into(),
            updated_at: 1,
            deleted: false,
            ciphertext: base64::engine::general_purpose::STANDARD.encode([7u8; 64]),
        };
        st.rows.push((a.vault_id().to_string(), seq, env));
        seq
    };
    // …followed by a good change from device B.
    let second = b.create_page("Second", "two").unwrap();
    let rb = sync_vault(&mut b, &client).await.unwrap();
    assert_eq!(rb.rejected, 1, "B pulls the bad envelope too");
    assert!(b.last_seq().unwrap() < bad_seq);

    let r1 = sync_vault(&mut a, &client).await.unwrap();
    assert_eq!(r1.rejected, 1);
    assert!(r1.latest_seq > bad_seq, "the pull went past it in this run");
    assert_eq!(
        a.page(second.id).unwrap().body_md,
        "two",
        "later envelopes still apply"
    );
    assert!(
        a.last_seq().unwrap() < bad_seq,
        "stored cursor stays before it"
    );

    // The next sync retries it (and terminates), and pushing still works.
    a.update_page_body(second.id, "two, edited on A").unwrap();
    let r2 = sync_vault(&mut a, &client).await.unwrap();
    assert_eq!(r2.rejected, 1);
    assert!(r2.pushed >= 1);
    assert!(a.last_seq().unwrap() < bad_seq);
    sync_vault(&mut b, &client).await.unwrap();
    assert_eq!(b.page(second.id).unwrap().body_md, "two, edited on A");

    // A new device can't join while records can't be verified.
    let c_path = dir.path().join("c.vault");
    let err = join_vault(&c_path, a.vault_id(), PW, &cfg)
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("could not be decrypted or verified"),
        "{err}"
    );
    assert!(!c_path.exists(), "no half-made vault is left behind");

    // Once the bad envelope is gone (replaced / compacted) everything is clean.
    server
        .lock()
        .unwrap()
        .rows
        .retain(|(_, seq, _)| *seq != bad_seq);
    let r3 = sync_vault(&mut a, &client).await.unwrap();
    assert_eq!(r3.rejected, 0);
    assert_eq!(a.last_seq().unwrap(), r3.latest_seq);
    assert!(a.last_seq().unwrap() > bad_seq);
    join_vault(&c_path, a.vault_id(), PW, &cfg).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deleting_vs_editing_keeps_the_edit() {
    let dir = tempfile::tempdir().unwrap();
    let (url, _server) = start_server(Auth::Global).await;
    let cfg = sync_cfg(&url);
    let client = SyncClient::from_config(&cfg).unwrap();
    let mut a = Vault::create_with_kdf(
        dir.path().join("a.vault"),
        "V",
        PW,
        KdfParams::insecure_for_tests(),
    )
    .unwrap();
    let p = a.create_page("Precious", "v1").unwrap();
    sync_vault(&mut a, &client).await.unwrap();
    let (mut b, _) = join_vault(dir.path().join("b.vault"), a.vault_id(), PW, &cfg)
        .await
        .unwrap();
    a.delete_page(p.id).unwrap();
    b.update_page_body(p.id, "v2 edited while A deleted")
        .unwrap();
    sync_vault(&mut a, &client).await.unwrap();
    let rb = sync_vault(&mut b, &client).await.unwrap();
    assert_eq!(rb.conflicts, 1);
    sync_vault(&mut a, &client).await.unwrap();
    for v in [&a, &b] {
        assert_eq!(v.page(p.id).unwrap().body_md, "v2 edited while A deleted");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn password_change_and_bad_tokens() {
    let dir = tempfile::tempdir().unwrap();
    let (url, _server) = start_server(Auth::Global).await;
    let cfg = sync_cfg(&url);
    let mut a = Vault::create_with_kdf(
        dir.path().join("a.vault"),
        "V",
        PW,
        KdfParams::insecure_for_tests(),
    )
    .unwrap();
    a.create_page("Page", "x").unwrap();
    a.change_password(PW, "a brand new pw").unwrap();
    sync_vault(&mut a, &SyncClient::from_config(&cfg).unwrap())
        .await
        .unwrap();
    // A new device needs the *new* password.
    assert!(
        join_vault(dir.path().join("old.vault"), a.vault_id(), PW, &cfg)
            .await
            .is_err()
    );
    let (b, _) = join_vault(
        dir.path().join("b.vault"),
        a.vault_id(),
        "a brand new pw",
        &cfg,
    )
    .await
    .unwrap();
    assert_eq!(b.page_count(), 1);
    let bad = SyncConfig {
        token: "wrong-token-0123456789".into(),
        ..cfg.clone()
    };
    let c_path = dir.path().join("c.vault");
    assert!(join_vault(&c_path, a.vault_id(), "a brand new pw", &bad)
        .await
        .is_err());
    assert!(!c_path.exists());
}

#[tokio::test]
async fn auth_and_concurrency_checks() {
    let (url, _server) = start_server(Auth::Vault).await;
    let http = reqwest::Client::new();
    assert_eq!(
        http.get(format!("{url}/health"))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    // no token / wrong token / token for another vault
    assert_eq!(
        http.get(format!("{url}/v1/vaults/vault-one/pull?since=0"))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        http.get(format!("{url}/v1/vaults/vault-one/pull"))
            .bearer_auth("wrong")
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        http.get(format!("{url}/v1/vaults/vault-two/pull"))
            .bearer_auth("vault-one-token-123456")
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        http.get(format!("{url}/v1/vaults/bad%20id/pull"))
            .bearer_auth("vault-one-token-123456")
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    let c = SyncClient::new(&url, "vault-one-token-123456").unwrap();
    assert!(c.pull("vault-one", 0).await.unwrap().envelopes.is_empty());
    assert!(matches!(
        SyncClient::new(&url, "nope")
            .unwrap()
            .pull("vault-one", 0)
            .await,
        Err(Error::Sync(_))
    ));

    // optimistic concurrency: second push with stale base_seq → 409
    let env = |ct: &str| Envelope {
        record_id: "rec-1".into(),
        device_id: "dev-1".into(),
        updated_at: 1,
        deleted: false,
        ciphertext: ct.into(),
    };
    let push = |req: PushRequest| {
        http.post(format!("{url}/v1/vaults/vault-one/push"))
            .bearer_auth("vault-one-token-123456")
            .json(&req)
            .send()
    };
    let r = push(PushRequest {
        base_seq: 0,
        envelopes: vec![env("AAAA")],
    })
    .await
    .unwrap();
    assert_eq!(r.status(), 200);
    let r = push(PushRequest {
        base_seq: 0,
        envelopes: vec![env("BBBB")],
    })
    .await
    .unwrap();
    assert_eq!(r.status(), 409);
    let latest = c.pull("vault-one", 0).await.unwrap().latest_seq;
    let r = push(PushRequest {
        base_seq: latest,
        envelopes: vec![env("BBBB")],
    })
    .await
    .unwrap();
    assert_eq!(r.status(), 200);
    // invalid base64 rejected
    let r = push(PushRequest {
        base_seq: 99,
        envelopes: vec![env("not base64!!")],
    })
    .await
    .unwrap();
    assert_eq!(r.status(), 400);
    let page = c.pull("vault-one", 0).await.unwrap();
    assert_eq!(page.envelopes.len(), 1, "older versions compacted");
    assert_eq!(page.envelopes[0].envelope.ciphertext, "BBBB");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invite_adoption_then_first_sync_lets_a_second_device_join() {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use rvaultwiki_core::invite::parse_sync_invite;

    let dir = tempfile::tempdir().unwrap();
    let (url, server) = start_server(Auth::Vault).await;
    // What `rvault-sync-server invite create --app rVaultWiki` would hand out
    // (synthetic data; the mock accepts this token for the vault "vault-one").
    let json = serde_json::json!({
        "v": 1, "url": url, "vault_id": "vault-one",
        "token": "vault-one-token-123456", "app": "rVaultWiki", "label": "Test Invite",
    });
    let code = format!(
        "rvault-invite:v1:{}",
        URL_SAFE_NO_PAD.encode(json.to_string())
    );
    let invite = parse_sync_invite(&code).unwrap();
    assert_eq!(invite.label.as_deref(), Some("Test Invite"));

    // A never-synced local vault with data adopts it and syncs for the first time.
    let mut a = Vault::create_with_kdf(
        dir.path().join("a.vault"),
        "Invited Wiki",
        PW,
        KdfParams::insecure_for_tests(),
    )
    .unwrap();
    let home = a.ensure_default_page().unwrap();
    let page = a
        .create_page("Quokka Notes", "invite-adoption plaintext marker")
        .unwrap();
    let gone = a.create_page("Gone", "bye").unwrap();
    a.delete_page(gone.id).unwrap();
    a.adopt_sync_invite(&invite, PW).unwrap();
    assert_eq!(a.vault_id(), "vault-one");
    let client = SyncClient::from_config(&invite.sync_config()).unwrap();
    let r = sync_vault(&mut a, &client).await.unwrap();
    assert!(r.pushed >= 5, "keyring + meta + pages + tombstone: {r:?}");
    assert!(a.pending_envelopes().unwrap().is_empty());
    {
        let st = server.lock().unwrap();
        assert!(!st.rows.is_empty());
        assert!(st.rows.iter().all(|(v, _, _)| v == "vault-one"));
    }
    assert!(!stored_bytes(&server).contains("invite-adoption plaintext marker"));

    // Another device joins with the same master password and sees everything.
    let (b, _) = join_vault(
        dir.path().join("b.vault"),
        "vault-one",
        PW,
        &invite.sync_config(),
    )
    .await
    .unwrap();
    assert_eq!(snapshot(&a), snapshot(&b));
    assert_eq!(
        b.page(page.id).unwrap().body_md,
        "invite-adoption plaintext marker"
    );
    assert!(b.page(gone.id).is_none());
    assert_eq!(b.default_page_id(), Some(home));
    assert_eq!(b.meta().vault_name, "Invited Wiki");
}
