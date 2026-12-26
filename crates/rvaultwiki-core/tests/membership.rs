//! Shared member vaults: access-ending signals, the wipe decision, member
//! invite redemption and status check-ins against a mock rVaultSync server.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rvaultwiki_core::membership::*;
use rvaultwiki_core::sse::{SseFrame, SseParser, SyncEvent};
use rvaultwiki_core::sync::{sync_vault, EventsError, SyncClient};
use rvaultwiki_core::{Error, Vault};

const VAULT: &str = "11111111-2222-3333-4444-555555555555";
const TOKEN: &str = "member-token";

fn member() -> Membership {
    Membership {
        role: Some(SyncRole::Member),
        token_id: Some("t1".into()),
        joined_by_invite: true,
    }
}

fn owner() -> Membership {
    Membership {
        role: Some(SyncRole::Owner),
        ..Default::default()
    }
}

// ------------------------------------------------------------ classification

#[test]
fn only_explicit_revoked_or_wiped_responses_end_access() {
    assert_eq!(
        access_end_from_http(
            403,
            r#"{"error":"token_revoked","latest_seq":null,"message":"this vault sync token has been revoked"}"#
        ),
        Some(AccessEnd::TokenRevoked)
    );
    assert_eq!(
        access_end_from_http(
            410,
            r#"{"error":"vault_wiped","latest_seq":null,"vault_id":"v","wiped_at":1700000000000}"#
        ),
        Some(AccessEnd::VaultWiped)
    );
    // Never on 401, plain 403, mismatched codes, other errors or junk bodies.
    for (status, body) in [
        (401, r#"{"error":"unauthorized","latest_seq":null}"#),
        (401, r#"{"error":"token_revoked"}"#),
        (401, r#"{"error":"vault_wiped"}"#),
        (403, r#"{"error":"forbidden","latest_seq":null}"#),
        (403, r#"{"error":"unauthorized"}"#),
        (403, ""),
        (403, "token_revoked"),
        (410, r#"{"error":"gone"}"#),
        (404, r#"{"error":"vault_wiped"}"#),
        (409, r#"{"error":"conflict"}"#),
        (500, r#"{"error":"token_revoked"}"#),
        (200, r#"{"error":"token_revoked"}"#),
    ] {
        assert_eq!(access_end_from_http(status, body), None, "{status} {body}");
    }
}

#[test]
fn sse_control_events_are_parsed_and_others_ignored() {
    let mut p = SseParser::new();
    let frames = p.feed(
        b"event: ready\ndata: {\"seq\":3}\n\nevent: token_revoked\ndata: {\"vault_id\":\"v\",\"reason\":\"token_revoked\"}\n\nevent: vault_wiped\ndata: {\"vault_id\":\"v\",\"reason\":\"vault_wiped\"}\n\nevent: mystery\ndata: {}\n\n",
    );
    let evs: Vec<SyncEvent> = frames.iter().filter_map(SyncEvent::from_frame).collect();
    assert_eq!(
        evs,
        vec![
            SyncEvent::Ready { seq: 3 },
            SyncEvent::TokenRevoked,
            SyncEvent::VaultWiped
        ]
    );
    assert_eq!(access_end_from_event(&evs[0]), None);
    assert_eq!(
        access_end_from_event(&evs[1]),
        Some(AccessEnd::TokenRevoked)
    );
    assert_eq!(access_end_from_event(&evs[2]), Some(AccessEnd::VaultWiped));
    let _ = SseFrame {
        event: String::new(),
        data: String::new(),
    };
}

#[test]
fn wipe_only_member_vaults_and_only_when_access_ended() {
    assert!(should_wipe_local(&member(), Some(AccessEnd::TokenRevoked)));
    assert!(should_wipe_local(&member(), Some(AccessEnd::VaultWiped)));
    // No signal: never wipe.
    assert!(!should_wipe_local(&member(), None));
    // Owners and vaults with unknown role keep their local copy.
    assert!(!should_wipe_local(&owner(), Some(AccessEnd::TokenRevoked)));
    assert!(!should_wipe_local(&owner(), Some(AccessEnd::VaultWiped)));
    assert!(!should_wipe_local(
        &Membership::default(),
        Some(AccessEnd::VaultWiped)
    ));
}

#[test]
fn member_invite_format() {
    let good = format!("rvault-join:v1:{}", "ab".repeat(32));
    assert!(valid_member_invite(&good));
    assert!(valid_member_invite(&format!("  {good}\n")));
    assert!(looks_like_member_invite("rvault-join:v1:xyz"));
    assert!(!looks_like_member_invite("rvault-invite:v1:xyz"));
    assert!(!valid_member_invite("rvault-join:v1:xyz"));
    assert!(!valid_member_invite(&format!(
        "rvault-join:v1:{}",
        "zz".repeat(32)
    )));
}

// ------------------------------------------------------------ mock server

#[derive(Clone, Default)]
struct Mock {
    /// (status, body) answered to pull / status.
    reply: Arc<Mutex<(u16, String)>>,
    redeem: Arc<Mutex<Option<(u16, String)>>>,
}

fn respond(m: &Mock) -> Response {
    let (status, body) = m.reply.lock().unwrap().clone();
    (
        StatusCode::from_u16(status).unwrap(),
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        body,
    )
        .into_response()
}

async fn pull(State(m): State<Mock>) -> Response {
    respond(&m)
}
async fn push(State(m): State<Mock>) -> Response {
    respond(&m)
}
async fn status(State(m): State<Mock>) -> Response {
    respond(&m)
}
async fn events(State(m): State<Mock>) -> Response {
    respond(&m)
}
async fn redeem(
    State(m): State<Mock>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    assert!(
        headers.get("authorization").is_none(),
        "redeem sends no bearer"
    );
    assert!(body["code"]
        .as_str()
        .unwrap()
        .starts_with("rvault-join:v1:"));
    let (status, body) = m.redeem.lock().unwrap().clone().unwrap();
    (
        StatusCode::from_u16(status).unwrap(),
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        body,
    )
        .into_response()
}

async fn serve(m: Mock) -> String {
    let app = Router::new()
        .route("/v1/vaults/{id}/pull", get(pull))
        .route("/v1/vaults/{id}/push", post(push))
        .route("/v1/vaults/{id}/status", get(status))
        .route("/v1/vaults/{id}/events", get(events))
        .route("/v1/invites/redeem", post(redeem))
        .with_state(m);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    url
}

fn set(m: &Mock, status: u16, body: &str) {
    *m.reply.lock().unwrap() = (status, body.to_string());
}

#[tokio::test]
async fn sync_reports_access_end_only_for_revoked_or_wiped() {
    let m = Mock::default();
    let url = serve(m.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut v = Vault::create(dir.path().join("a.vault"), "A", "pw-12345678").unwrap();
    let client = SyncClient::new(&url, TOKEN).unwrap();

    let cases: &[(u16, &str, Option<AccessEnd>)] = &[
        (
            403,
            r#"{"error":"token_revoked","latest_seq":null}"#,
            Some(AccessEnd::TokenRevoked),
        ),
        (
            410,
            r#"{"error":"vault_wiped","latest_seq":null,"vault_id":"x"}"#,
            Some(AccessEnd::VaultWiped),
        ),
        (401, r#"{"error":"unauthorized","latest_seq":null}"#, None),
        (403, r#"{"error":"forbidden"}"#, None),
        (500, r#"{"error":"token_revoked"}"#, None),
    ];
    for (status, body, expect) in cases {
        set(&m, *status, body);
        let err = sync_vault(&mut v, &client).await.unwrap_err();
        assert_eq!(access_end_of(&err), *expect, "{status} {body}: {err}");
    }

    // Event stream opening: same rule.
    set(&m, 403, r#"{"error":"token_revoked"}"#);
    assert!(matches!(
        client.open_events(VAULT, Duration::from_secs(5)).await,
        Err(EventsError::AccessEnded(AccessEnd::TokenRevoked))
    ));
    set(&m, 410, r#"{"error":"vault_wiped"}"#);
    assert!(matches!(
        client.open_events(VAULT, Duration::from_secs(5)).await,
        Err(EventsError::AccessEnded(AccessEnd::VaultWiped))
    ));
    set(&m, 401, r#"{"error":"unauthorized"}"#);
    assert!(matches!(
        client.open_events(VAULT, Duration::from_secs(5)).await,
        Err(EventsError::Unauthorized)
    ));
    set(&m, 403, r#"{"error":"forbidden"}"#);
    assert!(matches!(
        client.open_events(VAULT, Duration::from_secs(5)).await,
        Err(EventsError::Unauthorized)
    ));
}

#[tokio::test]
async fn network_errors_are_not_access_end() {
    // Nothing listens here.
    let client = SyncClient::new("http://127.0.0.1:9", TOKEN).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut v = Vault::create(dir.path().join("a.vault"), "A", "pw-12345678").unwrap();
    let err = sync_vault(&mut v, &client).await.unwrap_err();
    assert_eq!(access_end_of(&err), None);
    assert!(matches!(
        client.open_events(VAULT, Duration::from_secs(2)).await,
        Err(EventsError::Other(_)) | Err(EventsError::Unauthorized)
    ));
    assert!(client.vault_status(VAULT).await.is_err());
}

#[tokio::test]
async fn status_check_in_reports_role_or_end() {
    let m = Mock::default();
    let url = serve(m.clone()).await;
    let client = SyncClient::new(&url, TOKEN).unwrap();

    set(
        &m,
        200,
        r#"{"vault_id":"x","status":"active","role":"member","token_id":"t1","label":"Phone"}"#,
    );
    match client.vault_status(VAULT).await.unwrap() {
        StatusCheck::Active(s) => {
            assert_eq!(SyncRole::parse(&s.role), Some(SyncRole::Member));
            assert_eq!(s.token_id, "t1");
        }
        other => panic!("{other:?}"),
    }
    set(&m, 403, r#"{"error":"token_revoked"}"#);
    assert_eq!(
        client.vault_status(VAULT).await.unwrap(),
        StatusCheck::Ended(AccessEnd::TokenRevoked)
    );
    set(&m, 410, r#"{"error":"vault_wiped"}"#);
    assert_eq!(
        client.vault_status(VAULT).await.unwrap(),
        StatusCheck::Ended(AccessEnd::VaultWiped)
    );
    set(&m, 404, "");
    assert_eq!(
        client.vault_status(VAULT).await.unwrap(),
        StatusCheck::Unsupported
    );
    set(&m, 401, r#"{"error":"unauthorized"}"#);
    let err = client.vault_status(VAULT).await.unwrap_err();
    assert_eq!(access_end_of(&err), None);
}

#[tokio::test]
async fn redeem_member_invite_returns_member_token() {
    let m = Mock::default();
    let url = serve(m.clone()).await;
    let code = format!("rvault-join:v1:{}", "01".repeat(32));
    *m.redeem.lock().unwrap() = Some((
        200,
        format!(r#"{{"vault_id":"{VAULT}","token":"tok","token_id":"t9","role":"member"}}"#),
    ));
    let r = redeem_member_invite(&url, &code, None).await.unwrap();
    assert_eq!(r.vault_id, VAULT);
    assert_eq!(r.token, "tok");
    assert_eq!(SyncRole::parse(&r.role), Some(SyncRole::Member));
    assert!(
        !format!("{r:?}").contains("tok\""),
        "token redacted in Debug"
    );

    *m.redeem.lock().unwrap() = Some((403, r#"{"error":"invalid invite"}"#.into()));
    let err = redeem_member_invite(&url, &code, None).await.unwrap_err();
    assert!(
        err.to_string().contains("did not accept this invite"),
        "{err}"
    );

    // Malformed codes never reach the network.
    assert!(matches!(
        redeem_member_invite(&url, "rvault-join:v1:bad", None).await,
        Err(Error::Invalid(_))
    ));
}

#[test]
fn membership_is_stored_encrypted_in_the_vault_and_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.vault");
    {
        let mut v = Vault::create(&path, "M", "pw-12345678").unwrap();
        assert_eq!(v.membership().unwrap(), Membership::default());
        assert!(!v.is_member_vault());
        v.set_membership(&member()).unwrap();
    }
    let v = Vault::open(&path, "pw-12345678").unwrap();
    assert_eq!(v.membership().unwrap(), member());
    assert!(v.is_member_vault());
}
