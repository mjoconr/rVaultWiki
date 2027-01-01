//! OAuth 2.1 authorization server + resource-server auth for the MCP endpoint.
//!
//! One pre-registered confidential client (the Grok Bot connector), one
//! operator account (Argon2 password hash from configuration), authorization
//! code + PKCE (mandatory, S256) and rotating refresh tokens. The protocol
//! state machine and wire surface come from the `oauth-as` crate; this module
//! supplies the login page, one-shot consent screen, CSRF/session seams and
//! bearer-token check.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use argon2::password_hash::{PasswordHash, PasswordVerifier};
#[cfg(test)]
use argon2::password_hash::{PasswordHasher, SaltString};
use argon2::Argon2;
use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response as AxumResponse};
use axum::routing::{get, post};
use axum::Router;
use base64::Engine as _;
use oauth_as::client::{Client, ClientAuth, ClientId, SecretHash};
use oauth_as::events::{Event, EventSink};
use oauth_as::grant::GrantType;
use oauth_as::rate_limit::{FixedWindowRateLimiter, RateLimitConfig};
use oauth_as::scope::ScopeSet;
use oauth_as::server::{AuthorizationServer, ServerConfig};
use oauth_as::store::Storage;
use oauth_as::{
    ApprovalDecision, ApprovalRequest, Body as OAuthBody, Response as OAuthResponse, ServiceBuilder,
};
use rand::RngCore;
use sha2::Digest as _;
use subtle::ConstantTimeEq;

use crate::audit::AuditLog;
use crate::config::Config;
use crate::store::SqliteStorage;

const LOGIN_FAILURE_LIMIT: u32 = 20;
const LOGIN_FAILURE_WINDOW: Duration = Duration::from_secs(900);
/// Per-source limit for `POST /login` and failed `/token` requests.
const SENSITIVE_ROUTE_LIMIT: u32 = 10;
/// Per-client limit for authenticated `client_credentials` token requests.
const TOKEN_CLIENT_LIMIT: u32 = 30;

/// Authenticated OAuth client label, inserted by `require_bearer` and read by
/// MCP write tools so the write limit is per client instead of process-wide.
#[derive(Clone, Debug)]
pub struct McpClientIdentity(pub String);

/// Client identity inserted by `require_bearer`; rmcp carries it on the HTTP
/// request parts attached to each MCP tool call.
pub fn client_identity(parts: &axum::http::request::Parts) -> String {
    parts
        .extensions
        .get::<McpClientIdentity>()
        .map(|client| client.0.clone())
        .unwrap_or_else(|| "unknown".to_string())
}

pub struct HostState {
    sessions: Mutex<HashMap<String, String>>,
    csrf: Mutex<HashMap<String, String>>,
    approvals: Mutex<HashMap<String, Vec<String>>>,
    /// Per-source failed `/login` attempts: source -> (failures, window start).
    login_failures: Mutex<HashMap<String, (u32, Instant)>>,
}

impl Default for HostState {
    fn default() -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
            csrf: Mutex::new(HashMap::new()),
            approvals: Mutex::new(HashMap::new()),
            login_failures: Mutex::new(HashMap::new()),
        }
    }
}

pub struct OAuthContext {
    pub cfg: Arc<Config>,
    pub host: Arc<HostState>,
    pub audit: Arc<AuditLog>,
    pub server: Arc<AuthorizationServer<SqliteStorage>>,
    rate: Mutex<HashMap<String, (u64, u32)>>,
    source_rate: Mutex<HashMap<(String, String), (u64, u32)>>,
}

impl OAuthContext {
    /// Fixed-window per-token request limit (120 requests/minute).
    fn allow_request(&self, token_fingerprint: &str) -> bool {
        let window = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() / 60)
            .unwrap_or(0);
        let Ok(mut limits) = self.rate.lock() else {
            return false;
        };
        if limits.len() > 1024 {
            limits.retain(|_, (w, _)| *w == window);
        }
        let entry = limits
            .entry(token_fingerprint.to_string())
            .or_insert((window, 0));
        if entry.0 != window {
            *entry = (window, 0);
        }
        entry.1 += 1;
        entry.1 <= 120
    }

    /// Fixed-window per-source request limit for the sensitive OAuth routes
    /// (`/login`, `/token`), so one source cannot exhaust a shared global budget.
    fn allow_source(&self, bucket: &str, source: &str, limit: u32) -> bool {
        let window = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() / 60)
            .unwrap_or(0);
        let Ok(mut limits) = self.source_rate.lock() else {
            return false;
        };
        if limits.len() > 1024 {
            limits.retain(|_, (w, _)| *w == window);
        }
        let entry = limits
            .entry((bucket.to_string(), source.to_string()))
            .or_insert((window, 0));
        if entry.0 != window {
            *entry = (window, 0);
        }
        entry.1 += 1;
        entry.1 <= limit
    }

    /// Read-only check for a per-source budget, used by `/token` failure
    /// throttling so failed attempts count only after the upstream rejects them.
    fn source_blocked(&self, bucket: &str, source: &str, limit: u32) -> bool {
        let window = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() / 60)
            .unwrap_or(0);
        let Ok(mut limits) = self.source_rate.lock() else {
            return true;
        };
        if limits.len() > 1024 {
            limits.retain(|_, (w, _)| *w == window);
        }
        limits
            .get(&(bucket.to_string(), source.to_string()))
            .is_some_and(|(w, count)| *w == window && *count >= limit)
    }

    /// Record one failed `/token` request against its source address.
    fn note_source(&self, bucket: &str, source: &str) {
        let window = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() / 60)
            .unwrap_or(0);
        let Ok(mut limits) = self.source_rate.lock() else {
            return;
        };
        if limits.len() > 1024 {
            limits.retain(|_, (w, _)| *w == window);
        }
        let entry = limits
            .entry((bucket.to_string(), source.to_string()))
            .or_insert((window, 0));
        if entry.0 != window {
            *entry = (window, 0);
        }
        entry.1 = entry.1.saturating_add(1);
    }

    fn is_known_token_client(&self, client_id: &str) -> bool {
        client_id == self.cfg.oauth_client_id
            || self
                .cfg
                .agent_clients
                .iter()
                .any(|(name, _)| name == client_id)
    }
}

pub async fn build_oauth(
    cfg: Arc<Config>,
    storage: SqliteStorage,
    audit: Arc<AuditLog>,
) -> Result<(Arc<OAuthContext>, Router), String> {
    let mut config =
        ServerConfig::new(cfg.public_url.clone(), format!("{}/device", cfg.public_url));
    config.scopes_supported = Some(vec!["read".into(), "write".into()]);
    config.allowed_resources = Some(vec![cfg.resource_url().into_boxed_str()].into_boxed_slice());
    config.refresh_token_ttl = None;
    config.issue_refresh_tokens = true;

    let server = AuthorizationServer::new(config, storage)
        .with_event_sink(Box::new(StderrEventSink))
        .with_rate_limiter(Box::new(FixedWindowRateLimiter::with_config(
            RateLimitConfig::default(),
        )));
    let server = Arc::new(server);

    let scopes =
        ScopeSet::from_tokens(["read", "write"]).map_err(|e| format!("invalid scopes: {e}"))?;
    server
        .register_client(Client {
            client_id: ClientId::new(cfg.oauth_client_id.clone()),
            auth: ClientAuth::ConfidentialSecretHash {
                hash: SecretHash::sha256(&cfg.oauth_client_secret),
            },
            grant_types: vec![GrantType::AuthorizationCode, GrantType::RefreshToken],
            redirect_uris: cfg.oauth_redirect_uris.clone(),
            allowed_scopes: scopes.clone(),
            default_scopes: scopes.clone(),
            name: Some("Grok Bot".to_string()),
            registration: None,
        })
        .await
        .map_err(|e| format!("cannot register OAuth client: {e}"))?;
    for (name, secret) in &cfg.agent_clients {
        server
            .register_client(Client {
                client_id: ClientId::new(name.clone()),
                auth: ClientAuth::ConfidentialSecretHash {
                    hash: SecretHash::sha256(secret),
                },
                grant_types: vec![GrantType::ClientCredentials],
                redirect_uris: Vec::new(),
                allowed_scopes: scopes.clone(),
                default_scopes: scopes.clone(),
                name: Some(format!("Agent {name}")),
                registration: None,
            })
            .await
            .map_err(|e| format!("cannot register agent OAuth client {name}: {e}"))?;
    }

    // Reclaim expired codes, tokens, spent refresh records and barriers.
    {
        let sweeper = Arc::clone(&server);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(60));
            loop {
                ticker.tick().await;
                let _ = sweeper
                    .store()
                    .sweep_expired(std::time::SystemTime::now())
                    .await;
            }
        });
    }

    let host = Arc::new(HostState::default());
    let service = {
        let subject_state = Arc::clone(&host);
        let consent_state = Arc::clone(&host);
        let issue_state = Arc::clone(&host);
        let consume_state = Arc::clone(&host);
        ServiceBuilder::new(Arc::clone(&server))
            .with_subject_resolver(move |headers| subject_resolver(&subject_state, headers))
            .with_approval_resolver(move |request| consent_resolver(&consent_state, request))
            .with_csrf_tokens(
                move |headers| csrf_issue(&issue_state, headers),
                move |headers| csrf_consume(&consume_state, headers),
            )
            .build()
            .map_err(|e| format!("cannot build OAuth service: {e}"))?
    };

    let ctx = Arc::new(OAuthContext {
        cfg: Arc::clone(&cfg),
        host: Arc::clone(&host),
        audit: Arc::clone(&audit),
        server: Arc::clone(&server),
        rate: Mutex::new(HashMap::new()),
        source_rate: Mutex::new(HashMap::new()),
    });

    Ok((ctx, Router::from(service)))
}

struct StderrEventSink;

impl EventSink for StderrEventSink {
    fn on_event(&self, event: Event<'_>) {
        match event {
            Event::RefreshTokenReuseDetected {
                client_id,
                family_id,
                records_revoked,
                containment_failed,
            } => eprintln!(
                "ALERT refresh_token_reuse client={client_id} family={family_id} revoked={records_revoked} containment_failed={containment_failed}"
            ),
            Event::AuthorizationCodeReplayDetected {
                client_id,
                family_id,
                tokens_revoked,
                containment_failed,
            } => eprintln!(
                "ALERT authorization_code_replay client={client_id} family={family_id:?} revoked={tokens_revoked} containment_failed={containment_failed}"
            ),
            other => eprintln!("oauth event {other:?}"),
        }
    }
}

fn random_id() -> String {
    let mut buf = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

fn session_id(headers: &HeaderMap) -> Option<String> {
    let cookies = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in cookies.split(';') {
        let part = part.trim();
        if let Some(value) = part.strip_prefix("session=") {
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

fn subject_resolver(state: &HostState, headers: &HeaderMap) -> Option<String> {
    let sid = session_id(headers)?;
    state.sessions.lock().ok()?.get(&sid).cloned()
}

fn csrf_issue(state: &HostState, headers: &HeaderMap) -> Option<String> {
    let sid = session_id(headers)?;
    if !state.sessions.lock().ok()?.contains_key(&sid) {
        return None;
    }
    let token = random_id();
    state.csrf.lock().ok()?.insert(sid, token.clone());
    Some(token)
}

fn csrf_consume(state: &HostState, headers: &HeaderMap) -> Option<String> {
    let sid = session_id(headers)?;
    state.csrf.lock().ok()?.remove(&sid)
}

fn approval_key(client_id: &str, scope: &ScopeSet, resources: &[String]) -> String {
    let mut out = format!("{}|{client_id}|{scope}", client_id.len());
    let mut sorted: Vec<&str> = resources.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    for r in sorted {
        out.push_str(&format!("|{}:{r}", r.len()));
    }
    out
}

fn consent_resolver(state: &HostState, request: &ApprovalRequest<'_>) -> ApprovalDecision {
    let Some(sid) = session_id(request.headers) else {
        return ApprovalDecision::Deny;
    };
    let key = approval_key(request.client_id.as_str(), request.scope, request.resource);
    if let Ok(mut approvals) = state.approvals.lock() {
        if let Some(pending) = approvals.get_mut(&sid) {
            if let Some(index) = pending.iter().position(|k| *k == key) {
                pending.swap_remove(index);
                return ApprovalDecision::Approve;
            }
        }
    }
    let Some(token) = csrf_issue(state, request.headers) else {
        return ApprovalDecision::Deny;
    };
    let page = consent_page(
        request.client_id.as_str(),
        request.scope,
        request.resource,
        &request.uri.to_string(),
        &token,
    );
    ApprovalDecision::Respond(Box::new(oauth_html(StatusCode::OK, page)))
}

fn consent_page(
    client_id: &str,
    scope: &ScopeSet,
    resources: &[String],
    return_to: &str,
    csrf: &str,
) -> String {
    let mut scopes = String::new();
    for s in scope.iter() {
        scopes.push_str(&format!("<li><code>{}</code></li>", escape(s.as_str())));
    }
    let mut resource_html = String::new();
    if !resources.is_empty() {
        let list: Vec<String> = resources
            .iter()
            .map(|r| format!("<code>{}</code>", escape(r)))
            .collect();
        resource_html = format!("<p>Resource: {}</p>", list.join(", "));
    }
    format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>Authorize rVaultWiki MCP</title></head>\
         <body><h1>Authorize rVaultWiki access</h1>\
         <p><strong>{client}</strong> is asking to read and edit the shared rVaultWiki vault through this MCP server.</p>\
         <p>It will be allowed to:</p><ul>{scopes}</ul>{resource_html}\
         <form method=\"post\" action=\"/consent\">\
         <input type=\"hidden\" name=\"csrf_token\" value=\"{csrf}\">\
         <input type=\"hidden\" name=\"return_to\" value=\"{return_to}\">\
         <button type=\"submit\" name=\"action\" value=\"allow\">Allow</button>\
         <button type=\"submit\" name=\"action\" value=\"deny\">Deny</button>\
         </form></body></html>",
        client = escape(client_id),
        scopes = scopes,
        resource_html = resource_html,
        csrf = escape(csrf),
        return_to = escape(return_to),
    )
}

pub fn host_router(ctx: Arc<OAuthContext>) -> Router {
    Router::new()
        .route("/login", get(login_get).post(login_post))
        .route("/consent", post(consent_submit))
        .route(
            "/.well-known/oauth-protected-resource",
            get(protected_resource_metadata),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(protected_resource_metadata),
        )
        .with_state(Arc::clone(&ctx))
}

async fn protected_resource_metadata(State(ctx): State<Arc<OAuthContext>>) -> AxumResponse {
    let body = serde_json::json!({
        "resource": ctx.cfg.resource_url(),
        "authorization_servers": [ctx.cfg.public_url.clone()],
        "bearer_methods_supported": ["header"],
        "scopes_supported": ["read", "write"],
    });
    json_response(StatusCode::OK, body.to_string())
}

async fn login_get(State(_ctx): State<Arc<OAuthContext>>, uri: Uri) -> AxumResponse {
    let next = query_param(uri.query().unwrap_or(""), "next").unwrap_or_else(|| "/".into());
    html(StatusCode::OK, login_page(&next, None))
}

async fn login_post(
    State(ctx): State<Arc<OAuthContext>>,
    headers: HeaderMap,
    body: Bytes,
) -> AxumResponse {
    if !is_form(&headers) {
        return html(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "<p>Expected a form submission.</p>".into(),
        );
    }
    let source = source_key(&headers);
    {
        let mut failures = match ctx.host.login_failures.lock() {
            Ok(f) => f,
            Err(_) => {
                return html(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "<p>Unavailable.</p>".into(),
                )
            }
        };
        if failures.len() > 1024 {
            failures.retain(|_, (_, started)| started.elapsed() < LOGIN_FAILURE_WINDOW);
        }
        let entry = failures
            .entry(source.clone())
            .or_insert((0, Instant::now()));
        if entry.1.elapsed() >= LOGIN_FAILURE_WINDOW {
            *entry = (0, Instant::now());
        }
        if entry.0 >= LOGIN_FAILURE_LIMIT {
            return html(
                StatusCode::TOO_MANY_REQUESTS,
                "<p>Too many sign-in attempts. Try again later.</p>".into(),
            );
        }
    }
    let text = String::from_utf8_lossy(&body);
    let pairs = parse_form(&text);
    let password = pairs.get("password").cloned().unwrap_or_default();
    let next = pairs.get("next").cloned().unwrap_or_else(|| "/".into());
    let verified = verify_password(&ctx.cfg.operator_password_hash, &password);
    if !verified {
        if let Ok(mut failures) = ctx.host.login_failures.lock() {
            let entry = failures
                .entry(source.clone())
                .or_insert((0, Instant::now()));
            if entry.1.elapsed() >= LOGIN_FAILURE_WINDOW {
                *entry = (0, Instant::now());
            }
            entry.0 += 1;
        }
        ctx.audit
            .event("login", serde_json::json!({ "result": "denied" }));
        return html(
            StatusCode::UNAUTHORIZED,
            login_page(&next, Some("Wrong password.")),
        );
    }
    let sid = random_id();
    if let Ok(mut sessions) = ctx.host.sessions.lock() {
        sessions.insert(sid.clone(), ctx.cfg.operator_name.clone());
    }
    if let Ok(mut failures) = ctx.host.login_failures.lock() {
        failures.remove(&source);
    }
    ctx.audit
        .event("login", serde_json::json!({ "result": "ok" }));
    let cookie_secure = ctx.cfg.public_url.starts_with("https://");
    let cookie = format!(
        "session={sid}; HttpOnly; SameSite=Lax; Path=/{}",
        if cookie_secure { "; Secure" } else { "" }
    );
    let mut resp = see_other(&safe_next(&next));
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, value);
    }
    resp
}

fn verify_password(phc: &str, password: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(phc) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

fn login_page(next: &str, error: Option<&str>) -> String {
    let err = error
        .map(|e| format!("<p role=\"alert\">{}</p>", escape(e)))
        .unwrap_or_default();
    format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>Sign in - rVaultWiki MCP</title></head>\
         <body><h1>Sign in</h1>{err}\
         <form method=\"post\" action=\"/login\">\
         <input type=\"hidden\" name=\"next\" value=\"{next}\">\
         <label>Operator password <input type=\"password\" name=\"password\" autocomplete=\"current-password\" required autofocus></label>\
         <button type=\"submit\">Sign in</button>\
         </form></body></html>",
        next = escape(next),
    )
}

async fn consent_submit(
    State(ctx): State<Arc<OAuthContext>>,
    headers: HeaderMap,
    body: Bytes,
) -> AxumResponse {
    if !is_form(&headers) {
        return html(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "<p>Expected a form submission.</p>".into(),
        );
    }
    let Some(sid) = session_id(&headers) else {
        return html(
            StatusCode::FORBIDDEN,
            "<p>You are not signed in.</p>".into(),
        );
    };
    let text = String::from_utf8_lossy(&body);
    let form = parse_form(&text);
    let expected = csrf_consume(&ctx.host, &headers);
    let presented = form.get("csrf_token").cloned().unwrap_or_default();
    if !expected.is_some_and(|e| constant_time_eq(&e, &presented)) {
        return html(
            StatusCode::FORBIDDEN,
            "<p>That form has expired. Start again.</p>".into(),
        );
    }
    let return_to = form.get("return_to").cloned().unwrap_or_default();
    if !is_safe_relative(&return_to) {
        return html(StatusCode::BAD_REQUEST, "<p>Bad request.</p>".into());
    }
    if form.get("action").map(String::as_str) != Some("allow") {
        ctx.audit
            .event("consent", serde_json::json!({ "result": "denied" }));
        return html(
            StatusCode::OK,
            "<p>Not authorized. You can close this page.</p>".into(),
        );
    }
    let Some((client_id, scope, resources)) = approved_request(&return_to) else {
        return html(StatusCode::BAD_REQUEST, "<p>Bad request.</p>".into());
    };
    if let Ok(mut approvals) = ctx.host.approvals.lock() {
        approvals
            .entry(sid)
            .or_default()
            .push(approval_key(&client_id, &scope, &resources));
    }
    ctx.audit.event(
        "consent",
        serde_json::json!({ "result": "allowed", "client_id": client_id }),
    );
    see_other(&return_to)
}

fn approved_request(return_to: &str) -> Option<(String, ScopeSet, Vec<String>)> {
    let query = return_to.split_once('?').map(|(_, q)| q).unwrap_or("");
    let mut client_id = None;
    let mut scope = None;
    let mut resources = Vec::new();
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        match k.as_ref() {
            "client_id" => client_id = Some(v.to_string()),
            "scope" => scope = Some(v.to_string()),
            "resource" => resources.push(v.to_string()),
            _ => {}
        }
    }
    let client_id = client_id?;
    let scope = match scope {
        Some(s) => ScopeSet::parse(&s).ok()?,
        // The registered client's default scopes; keeps consent approval keys
        // matching when a client omits the optional `scope` parameter.
        None => ScopeSet::from_tokens(["read", "write"]).ok()?,
    };
    Some((client_id, scope, resources))
}

fn safe_next(next: &str) -> String {
    if is_safe_relative(next) {
        next.to_string()
    } else {
        "/".to_string()
    }
}

fn is_safe_relative(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.first() == Some(&b'/') && !matches!(bytes.get(1), Some(b'/') | Some(b'\\'))
}

/// Redirect an unauthenticated browser hitting `/authorize` to the login page.
pub async fn authorize_login_redirect(
    State(ctx): State<Arc<OAuthContext>>,
    req: Request,
    next: Next,
) -> AxumResponse {
    if req.uri().path() == "/authorize" && subject_resolver(&ctx.host, req.headers()).is_none() {
        let target = req
            .uri()
            .path_and_query()
            .map(|pq| pq.as_str())
            .unwrap_or("/authorize");
        let encoded: String = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("next", target)
            .finish();
        return see_other(&format!("/login?{encoded}"));
    }
    next.run(req).await
}

/// Fixed-window limits for the sensitive OAuth routes. The service listens on
/// loopback behind Caddy, which appends the client address to
/// `X-Forwarded-For`; the last entry is the address Caddy saw.
///
/// `POST /login` and failed `/token` requests stay at 10/minute per source
/// address. Requests to `/token` that name a registered client are also
/// counted per client (30/minute), so many agents sharing one egress address
/// do not consume each other's budget. Only upstream 4xx rejections consume
/// the per-source failure budget, not successful grants.
pub async fn limit_sensitive_routes(
    State(ctx): State<Arc<OAuthContext>>,
    req: Request,
    next: Next,
) -> AxumResponse {
    let path = req.uri().path().to_string();
    if path == "/login" && req.method().as_str() == "POST" {
        let source = source_key(req.headers());
        if !ctx.allow_source("login", &source, SENSITIVE_ROUTE_LIMIT) {
            ctx.audit
                .event("rate_limit", serde_json::json!({ "route": "login" }));
            let mut resp = html(
                StatusCode::TOO_MANY_REQUESTS,
                "<p>Too many requests. Try again later.</p>".into(),
            );
            resp.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
            return resp;
        }
        return next.run(req).await;
    }

    if path == "/token" {
        let source = source_key(req.headers());
        if ctx.source_blocked("token_fail", &source, SENSITIVE_ROUTE_LIMIT) {
            ctx.audit
                .event("rate_limit", serde_json::json!({ "route": "token" }));
            return token_rate_limited();
        }
        let (req, client_id) = match buffer_token_request(req).await {
            Ok(parsed) => parsed,
            Err(resp) => return resp,
        };
        if let Some(id) = client_id
            .as_deref()
            .filter(|id| ctx.is_known_token_client(id))
        {
            if !ctx.allow_source("token_client", id, TOKEN_CLIENT_LIMIT) {
                ctx.audit
                    .event("rate_limit", serde_json::json!({ "route": "token" }));
                return token_rate_limited();
            }
        }
        let resp = next.run(req).await;
        if resp.status().is_client_error() && resp.status() != StatusCode::TOO_MANY_REQUESTS {
            ctx.note_source("token_fail", &source);
        }
        return resp;
    }

    next.run(req).await
}

fn token_rate_limited() -> AxumResponse {
    let mut resp = json_response(
        StatusCode::TOO_MANY_REQUESTS,
        serde_json::json!({ "error": "rate_limited" }).to_string(),
    );
    resp.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
    resp
}

/// Read the token request body so the client id can be counted per client,
/// then hand the request on unchanged.
async fn buffer_token_request(req: Request) -> Result<(Request, Option<String>), AxumResponse> {
    let (parts, body) = req.into_parts();
    let bytes = match axum::body::to_bytes(body, 256 * 1024).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return Err(json_response(
                StatusCode::BAD_REQUEST,
                serde_json::json!({ "error": "invalid_request" }).to_string(),
            ))
        }
    };
    let client_id = token_client_id(&parts.headers, &bytes);
    Ok((Request::from_parts(parts, Body::from(bytes)), client_id))
}

/// Client id from a token request. Prefers HTTP Basic (RFC 6749 client_id is
/// form-urlencoded in the username), then the form body's `client_id` field.
fn token_client_id(headers: &HeaderMap, body: &Bytes) -> Option<String> {
    if let Some(value) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        let trimmed = value.trim();
        if let Some(encoded) = trimmed
            .strip_prefix("Basic ")
            .or_else(|| trimmed.strip_prefix("basic "))
        {
            if let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(encoded.trim()) {
                if let Ok(text) = String::from_utf8(raw) {
                    if let Some((user, _)) = text.split_once(':') {
                        if !user.is_empty() {
                            let decoded =
                                url::form_urlencoded::parse(format!("u={user}").as_bytes())
                                    .next()
                                    .map(|(_, v)| v.into_owned())
                                    .unwrap_or_else(|| user.to_string());
                            if !decoded.is_empty() {
                                return Some(decoded);
                            }
                        }
                    }
                }
            }
        }
    }
    let is_form = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(';').next().unwrap_or("").trim() == "application/x-www-form-urlencoded"
        });
    if is_form {
        for (k, v) in url::form_urlencoded::parse(body) {
            if k == "client_id" && !v.is_empty() {
                return Some(v.into_owned());
            }
        }
    }
    None
}

fn source_key(headers: &HeaderMap) -> String {
    if let Some(last) = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit(',').next())
    {
        let value = last.trim();
        if let Ok(ip) = value.parse::<std::net::IpAddr>() {
            return std::net::IpAddr::to_string(&ip);
        }
        if !value.is_empty() {
            return value.to_string();
        }
    }
    if let Some(value) = headers
        .get("x-real-ip")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        return value.to_string();
    }
    "unknown".to_string()
}

/// Bearer-token check for `/mcp`. Every request, including initialize and
/// tools/list, needs a live OAuth access token for the configured client.
pub async fn require_bearer(
    State(ctx): State<Arc<OAuthContext>>,
    mut req: Request,
    next: Next,
) -> AxumResponse {
    let Some(token) = bearer_token(req.headers()) else {
        ctx.audit
            .event("mcp_auth", serde_json::json!({ "result": "missing" }));
        return unauthorized(&ctx);
    };
    let fingerprint: String = sha2::Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if !ctx.allow_request(&fingerprint) {
        ctx.audit
            .event("mcp_auth", serde_json::json!({ "result": "rate_limited" }));
        let mut resp = json_response(
            StatusCode::TOO_MANY_REQUESTS,
            serde_json::json!({ "error": "rate_limited" }).to_string(),
        );
        resp.headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
        return resp;
    }
    match ctx.server.introspect(&token).await {
        Ok(Some(record))
            if (record.client_id.as_str() == ctx.cfg.oauth_client_id
                || ctx
                    .cfg
                    .agent_clients
                    .iter()
                    .any(|(name, _)| name == record.client_id.as_str()))
                && (record.resource.is_empty()
                    || record.resource.iter().any(|r| r == &ctx.cfg.resource_url())) =>
        {
            req.extensions_mut()
                .insert(McpClientIdentity(record.client_id.as_str().to_string()));
            next.run(req).await
        }
        Ok(_) => {
            ctx.audit
                .event("mcp_auth", serde_json::json!({ "result": "invalid" }));
            unauthorized(&ctx)
        }
        Err(_) => {
            ctx.audit
                .event("mcp_auth", serde_json::json!({ "result": "storage_error" }));
            unauthorized(&ctx)
        }
    }
}

fn bearer_token(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let token = value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("bearer "))?;
    let token = token.trim();
    if token.is_empty() {
        None
    } else {
        Some(token.to_string())
    }
}

fn unauthorized(ctx: &OAuthContext) -> AxumResponse {
    let challenge = format!(
        "Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource\"",
        ctx.cfg.public_url.trim_end_matches('/')
    );
    let mut resp = json_response(
        StatusCode::UNAUTHORIZED,
        serde_json::json!({
            "error": "invalid_token",
            "error_description": "A live OAuth access token is required"
        })
        .to_string(),
    );
    if let Ok(value) = HeaderValue::from_str(&challenge) {
        resp.headers_mut().insert(header::WWW_AUTHENTICATE, value);
    }
    resp
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.as_bytes().ct_eq(b.as_bytes()).into()
}

fn parse_form(body: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for (k, v) in url::form_urlencoded::parse(body.as_bytes()) {
        out.entry(k.to_string()).or_insert_with(|| v.to_string());
    }
    out
}

fn query_param(query: &str, name: &str) -> Option<String> {
    url::form_urlencoded::parse(query.as_bytes())
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.to_string())
}

fn is_form(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(';').next().unwrap_or("").trim() == "application/x-www-form-urlencoded"
        })
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(c),
        }
    }
    out
}

fn html(status: StatusCode, body: String) -> AxumResponse {
    let mut resp = (status, body).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    resp
}

fn oauth_html(status: StatusCode, body: String) -> OAuthResponse {
    let mut resp = OAuthResponse::new(OAuthBody::from(body));
    *resp.status_mut() = status;
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    resp
}

fn json_response(status: StatusCode, body: String) -> AxumResponse {
    let mut resp = (status, body).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    resp
}

fn see_other(location: &str) -> AxumResponse {
    match HeaderValue::from_str(location) {
        Ok(value) => {
            let mut resp = StatusCode::SEE_OTHER.into_response();
            resp.headers_mut().insert(header::LOCATION, value);
            resp
        }
        Err(_) => html(StatusCode::BAD_REQUEST, "<p>Bad request.</p>".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_and_redirect_helpers() {
        let form = parse_form("password=p%40ss&next=%2Fauthorize%3Fx%3D1");
        assert_eq!(form.get("password").unwrap(), "p@ss");
        assert_eq!(form.get("next").unwrap(), "/authorize?x=1");
        assert_eq!(safe_next("/authorize?x=1"), "/authorize?x=1");
        assert_eq!(safe_next("https://evil.example"), "/");
        assert_eq!(safe_next("//evil.example"), "/");
        assert!(!is_safe_relative("/\\evil"));
    }

    #[test]
    fn approved_request_reads_scope_and_resource() {
        let (client, scope, resources) = approved_request(
            "/authorize?client_id=client-1&scope=read%20write&resource=https%3A%2F%2Fmcp.example.com%2Fmcp",
        )
        .unwrap();
        assert_eq!(client, "client-1");
        assert_eq!(scope.to_string(), "read write");
        assert_eq!(resources, vec!["https://mcp.example.com/mcp".to_string()]);
        let (_, default_scope, _) = approved_request("/authorize?client_id=client-1").unwrap();
        assert_eq!(default_scope.to_string(), "read write");
    }

    #[test]
    fn source_key_uses_last_forwarded_address() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_static("198.51.100.4, 203.0.113.9"),
        );
        assert_eq!(source_key(&headers), "203.0.113.9");
        assert_eq!(source_key(&HeaderMap::new()), "unknown");
        headers.insert("x-real-ip", HeaderValue::from_static("203.0.113.10"));
        headers.remove("x-forwarded-for");
        assert_eq!(source_key(&headers), "203.0.113.10");
    }

    #[test]
    fn token_client_id_reads_basic_then_form() {
        let mut headers = HeaderMap::new();
        let basic = base64::engine::general_purpose::STANDARD.encode("agent%2Dcomms:secret:extra");
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Basic {basic}")).unwrap(),
        );
        assert_eq!(
            token_client_id(&headers, &Bytes::from_static(b"")).as_deref(),
            Some("agent-comms")
        );

        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        assert_eq!(
            token_client_id(
                &headers,
                &Bytes::from_static(b"grant_type=client_credentials&client_id=rPBX")
            )
            .as_deref(),
            Some("rPBX")
        );
        assert_eq!(token_client_id(&HeaderMap::new(), &Bytes::new()), None);
    }

    #[tokio::test]
    async fn token_limits_are_per_client_and_failures_per_source() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Arc::new(Config {
            vault_path: dir.path().join("test.vault"),
            key_file: dir.path().join("test.key"),
            bind: "127.0.0.1:8791".parse().unwrap(),
            public_url: "https://mcp.example.test".to_string(),
            allowed_hosts: vec!["127.0.0.1".to_string()],
            oauth_client_id: "grok-bot".to_string(),
            oauth_client_secret: "g".repeat(32),
            agent_clients: vec![
                ("alice".to_string(), "a".repeat(32)),
                ("bob".to_string(), "b".repeat(32)),
            ],
            oauth_redirect_uris: vec!["http://127.0.0.1:8787/callback".to_string()],
            operator_name: "operator".to_string(),
            operator_password_hash: "$argon2id$test".to_string(),
            oauth_db: dir.path().join("oauth.sqlite"),
            audit_log: None,
            author: "Grok Bot".to_string(),
            sync_read_max_age: Duration::from_secs(30),
            notify_quiet: Duration::from_secs(90),
            notify_max_hold: Duration::from_secs(600),
            notify: None,
        });
        let storage = SqliteStorage::open(&cfg.oauth_db).unwrap();
        let (ctx, _router) = build_oauth(
            Arc::clone(&cfg),
            storage,
            Arc::new(AuditLog::new(None).unwrap()),
        )
        .await
        .unwrap();
        assert!(ctx.is_known_token_client("grok-bot"));
        assert!(ctx.is_known_token_client("alice"));
        assert!(!ctx.is_known_token_client("rogue"));

        // Successful grants are counted per client even behind one shared source.
        for _ in 0..TOKEN_CLIENT_LIMIT {
            assert!(ctx.allow_source("token_client", "alice", TOKEN_CLIENT_LIMIT));
        }
        assert!(!ctx.allow_source("token_client", "alice", TOKEN_CLIENT_LIMIT));
        assert!(ctx.allow_source("token_client", "bob", TOKEN_CLIENT_LIMIT));

        // Failed attempts are counted per source and block after the limit.
        let source = "203.33.246.55";
        for _ in 0..SENSITIVE_ROUTE_LIMIT {
            assert!(!ctx.source_blocked("token_fail", source, SENSITIVE_ROUTE_LIMIT));
            ctx.note_source("token_fail", source);
        }
        assert!(ctx.source_blocked("token_fail", source, SENSITIVE_ROUTE_LIMIT));
        assert!(!ctx.source_blocked("token_fail", "203.0.113.9", SENSITIVE_ROUTE_LIMIT));
    }

    #[test]
    fn password_hash_round_trip() {
        let mut salt_bytes = [0u8; 16];
        rand::rngs::OsRng.fill_bytes(&mut salt_bytes);
        let salt = SaltString::encode_b64(&salt_bytes).unwrap();
        let phc = Argon2::default()
            .hash_password(b"a long operator password", &salt)
            .unwrap()
            .to_string();
        assert!(verify_password(&phc, "a long operator password"));
        assert!(!verify_password(&phc, "wrong password"));
    }
}
