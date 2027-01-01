//! rvaultwiki-mcp: MCP server for encrypted rVaultWiki pages and outlines.
//!
//! Speaks MCP Streamable HTTP at `/mcp`, protected by OAuth 2.1 (authorization
//! code + PKCE, pre-registered client, single operator login). Reads and writes
//! the encrypted vault through rvaultwiki-core, syncs via rVaultSync, and can
//! send a fixed-shape notification to the configured notifier after an outline
//! change.

/// MCP request bodies: large enough for page_attach with a 20 MB file sent as
/// base64 (base64 adds a third), plus the JSON around it.
const MAX_REQUEST_BODY_BYTES: usize = 30 * 1024 * 1024;

mod audit;
mod config;
mod mcp;
mod notify;
mod notify_state;
mod oauth;
mod page_attach;
mod store;
mod vault;

use std::collections::HashSet;
use std::io::{IsTerminal, Read};
use std::sync::Arc;
use std::time::{Duration, Instant};

use argon2::password_hash::PasswordHasher;
use argon2::password_hash::SaltString;
use argon2::Argon2;
use axum::middleware;
use axum::Router;
use clap::{Parser, Subcommand};
use rmcp::transport::streamable_http_server::{
    session::never::NeverSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};
use zeroize::Zeroizing;

use crate::audit::AuditLog;
use crate::config::Config;
use crate::mcp::McpHandler;
use crate::notify::Notifier;
use crate::store::SqliteStorage;
use crate::vault::VaultSession;

#[derive(Parser)]
#[command(
    name = "rvaultwiki-mcp",
    version,
    about = "MCP server for encrypted rVaultWiki pages and outlines"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Read a password from stdin (or a terminal) and print an Argon2id PHC hash for RVAULTWIKI_MCP_OPERATOR_PASSWORD_HASH.
    HashPassword,
}

fn hash_password_command() -> Result<(), String> {
    let password = if std::io::stdin().is_terminal() {
        rpassword::prompt_password("Operator password: ")
            .map_err(|e| format!("cannot read password: {e}"))?
    } else {
        let mut buf = Zeroizing::new(String::new());
        std::io::stdin()
            .read_to_string(&mut buf)
            .map_err(|e| format!("cannot read stdin: {e}"))?;
        buf.trim_end_matches(['\r', '\n']).to_string()
    };
    if password.chars().count() < 12 {
        return Err("operator password must be at least 12 characters".into());
    }
    let mut salt_bytes = [0u8; 16];
    {
        use rand::RngCore;
        rand::rngs::OsRng.fill_bytes(&mut salt_bytes);
    }
    let salt = SaltString::encode_b64(&salt_bytes).map_err(|e| format!("salt error: {e}"))?;
    let hash = Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| format!("hashing failed: {e}"))?;
    println!("{hash}");
    Ok(())
}

async fn run(cli: Cli) -> Result<(), String> {
    if let Some(Command::HashPassword) = cli.command {
        return hash_password_command();
    }

    let cfg = Arc::new(Config::from_env()?);
    let audit = Arc::new(AuditLog::new(cfg.audit_log.clone())?);
    let storage = SqliteStorage::open(&cfg.oauth_db)?;
    eprintln!(
        "rvaultwiki-mcp: OAuth store {} (key {})",
        cfg.oauth_db.display(),
        storage.key_path().display()
    );

    let notifier = match &cfg.notify {
        Some(cfg_notify) => Some(Arc::new(Notifier::new(cfg_notify)?)),
        None => None,
    };

    let handler = McpHandler::new(Arc::clone(&cfg), Arc::clone(&audit), notifier);

    let (oauth_ctx, oauth_router) =
        oauth::build_oauth(Arc::clone(&cfg), storage, Arc::clone(&audit)).await?;

    let streamable = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_max_request_body_bytes(MAX_REQUEST_BODY_BYTES)
        .with_allowed_hosts(cfg.allowed_hosts.clone());
    let service_state = handler.clone();
    let mcp_service = StreamableHttpService::new(
        move || Ok(service_state.clone()),
        NeverSessionManager::default().into(),
        streamable,
    );
    let mcp_router =
        Router::new()
            .nest_service("/mcp", mcp_service)
            .layer(middleware::from_fn_with_state(
                Arc::clone(&oauth_ctx),
                oauth::require_bearer,
            ));

    let host_router = oauth::host_router(Arc::clone(&oauth_ctx)).merge(mcp_router);
    let app = host_router
        .merge(oauth_router)
        .layer(middleware::from_fn_with_state(
            Arc::clone(&oauth_ctx),
            oauth::limit_sensitive_routes,
        ))
        .layer(middleware::from_fn_with_state(
            Arc::clone(&oauth_ctx),
            oauth::authorize_login_redirect,
        ));

    // Keep the local copy fresh so the `AGENTS.md` wiki page (served as MCP
    // initialize instructions) and cached reads follow wiki/app edits without
    // requiring a tool call first. New outline revisions (from sync or MCP
    // writes) are accumulated per outline and one combined notice is sent
    // after a 90 s quiet period, once any synced editing lease is gone, or at
    // the 10 min cap. Persisted state lets restarts hold or resume notices
    // without replaying old history.
    {
        let sync_cfg = Arc::clone(&cfg);
        let state_path = cfg.oauth_db.with_file_name("notify-cursor");
        let bg_notifier = handler.notifier.clone();
        let bg_audit = Arc::clone(&audit);
        tokio::spawn(async move {
            let quiet_ms = sync_cfg.notify_quiet.as_millis().min(i64::MAX as u128) as i64;
            let max_hold_ms = sync_cfg.notify_max_hold.as_millis().min(i64::MAX as u128) as i64;
            let mut state = notify_state::read_state(&state_path);
            let mut last_sync: Option<Instant> = None;
            let mut last_sync_ok = false;
            let mut ticker = tokio::time::interval(Duration::from_secs(10));
            loop {
                ticker.tick().await;
                let sync_due = last_sync.is_none_or(|t| t.elapsed() >= Duration::from_secs(30));
                if sync_due {
                    if let Ok(session) = VaultSession::open_for_manual_sync(&sync_cfg).await {
                        let (_report, warning) = session.sync_explicit().await;
                        if let Some(warning) = warning {
                            eprintln!("rvaultwiki-mcp: background sync: {warning}");
                            last_sync_ok = false;
                        } else {
                            last_sync_ok = true;
                        }
                        last_sync = Some(Instant::now());
                    } else {
                        last_sync_ok = false;
                    }
                }

                let mut leases: HashSet<String> = HashSet::new();
                if let Ok(read) = VaultSession::open_for_manual_sync(&sync_cfg).await {
                    let now_ms = rvaultwiki_core::now_ms();
                    if let Ok(markers) = read.vault.active_outline_editing(None, now_ms) {
                        leases = markers.into_iter().map(|m| m.outline_id).collect();
                    }
                    if last_sync_ok {
                        let result = match state.cursor {
                            Some(cursor) => read.vault.outline_changes_since(None, Some(cursor)),
                            None => read.vault.outline_changes_since(None, Some(u64::MAX)),
                        };
                        match result {
                            Ok(changes) => {
                                if state.cursor.is_some() && bg_notifier.is_some() {
                                    state.observe(&changes.changes, now_ms);
                                }
                                state.cursor = Some(changes.cursor);
                            }
                            Err(error) => {
                                eprintln!("rvaultwiki-mcp: change scan failed: {error}");
                            }
                        }
                    }
                }

                if let Some(notifier) = &bg_notifier {
                    let now_ms = rvaultwiki_core::now_ms();
                    let due = state.take_due(now_ms, quiet_ms, max_hold_ms, &leases);
                    for notice in due {
                        match notifier
                            .post_notice(
                                &notice.outline,
                                notice.count,
                                &notice.last_editor,
                                notice.single_editor,
                            )
                            .await
                        {
                            Ok(status) => {
                                state.complete(&notice.outline);
                                bg_audit.event(
                                    "notify",
                                    serde_json::json!({
                                        "outline": notice.outline,
                                        "changes": notice.count,
                                        "status": status,
                                    }),
                                );
                            }
                            Err(error) => {
                                bg_audit.event(
                                    "notify",
                                    serde_json::json!({
                                        "outline": notice.outline,
                                        "changes": notice.count,
                                        "error": error,
                                    }),
                                );
                            }
                        }
                    }
                } else {
                    state.pending.clear();
                }
                if let Err(error) = notify_state::write_state(&state_path, &state) {
                    eprintln!("rvaultwiki-mcp: notify state: {error}");
                }
            }
        });
    }

    let listener = tokio::net::TcpListener::bind(cfg.bind)
        .await
        .map_err(|e| format!("cannot bind {}: {e}", cfg.bind))?;
    eprintln!(
        "rvaultwiki-mcp listening on {} (public {}; MCP {})",
        cfg.bind,
        cfg.public_url,
        cfg.resource_url()
    );
    axum::serve(listener, app)
        .await
        .map_err(|e| format!("server error: {e}"))?;
    Ok(())
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    if let Err(error) = run(cli).await {
        eprintln!("rvaultwiki-mcp: {error}");
        std::process::exit(1);
    }
}
