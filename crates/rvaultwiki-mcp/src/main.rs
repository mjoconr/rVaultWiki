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
mod oauth;
mod page_attach;
mod store;
mod vault;

use std::io::{IsTerminal, Read};
use std::sync::Arc;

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
    // requiring a tool call first. New outline revisions pulled from sync (for
    // example edits Mike makes in the app) notify the outline owner through
    // the configured notifier. The cursor is persisted so restarts do not
    // replay old history or miss edits made while the service was down.
    {
        let sync_cfg = Arc::clone(&cfg);
        let cursor_path = cfg.oauth_db.with_file_name("notify-cursor");
        let bg_notifier = handler.notifier.clone();
        let bg_audit = Arc::clone(&audit);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(30));
            loop {
                ticker.tick().await;
                if let Ok(session) = VaultSession::open_for_manual_sync(&sync_cfg).await {
                    let (_report, warning) = session.sync_explicit().await;
                    if let Some(warning) = warning {
                        eprintln!("rvaultwiki-mcp: background sync: {warning}");
                        continue;
                    }
                    if let Ok(read) = VaultSession::open_for_manual_sync(&sync_cfg).await {
                        let last = read_notify_cursor(&cursor_path);
                        let result = match last {
                            Some(cursor) => read.vault.outline_changes_since(None, Some(cursor)),
                            None => read.vault.outline_changes_since(None, Some(u64::MAX)),
                        };
                        match result {
                            Ok(changes) => {
                                if last.is_some() && !changes.changes.is_empty() {
                                    let mut outlines: Vec<String> = changes
                                        .changes
                                        .iter()
                                        .map(|rev| rev.outline_id.clone())
                                        .collect();
                                    outlines.sort();
                                    outlines.dedup();
                                    if let Some(notifier) = &bg_notifier {
                                        for outline in outlines {
                                            notifier.spawn_notify(outline, Arc::clone(&bg_audit));
                                        }
                                    }
                                }
                                write_notify_cursor(&cursor_path, changes.cursor);
                            }
                            Err(error) => {
                                eprintln!("rvaultwiki-mcp: change scan failed: {error}");
                            }
                        }
                    }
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

fn read_notify_cursor(path: &std::path::Path) -> Option<u64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn write_notify_cursor(path: &std::path::Path, cursor: u64) {
    use std::io::Write as _;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    if let Ok(mut file) = opts.open(path) {
        let _ = writeln!(file, "{cursor}");
    }
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    if let Err(error) = run(cli).await {
        eprintln!("rvaultwiki-mcp: {error}");
        std::process::exit(1);
    }
}
