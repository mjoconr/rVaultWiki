//! Environment/CLI configuration for the rVaultWiki MCP server.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use url::Url;

#[derive(Clone, Debug)]
pub struct NotifyConfig {
    pub url: String,
    pub key_id: String,
    pub hmac: Vec<u8>,
    pub ca_file: PathBuf,
    pub cert_file: PathBuf,
    pub key_file: PathBuf,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub vault_path: PathBuf,
    pub key_file: PathBuf,
    pub bind: SocketAddr,
    pub public_url: String,
    pub allowed_hosts: Vec<String>,
    pub oauth_client_id: String,
    pub oauth_client_secret: String,
    /// Machine clients for local agents, using OAuth client_credentials:
    /// (client_id/author name, secret).
    pub agent_clients: Vec<(String, String)>,
    pub oauth_redirect_uris: Vec<String>,
    pub operator_name: String,
    pub operator_password_hash: String,
    pub oauth_db: PathBuf,
    pub audit_log: Option<PathBuf>,
    pub author: String,
    pub sync_read_max_age: Duration,
    /// Quiet period per outline before dispatching a combined change notice (90 s).
    pub notify_quiet: Duration,
    /// Maximum time an outline notice may be held by continuous edits/lease (10 min).
    pub notify_max_hold: Duration,
    pub notify: Option<NotifyConfig>,
}

fn env_trimmed(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Read a value from `NAME_FILE` (a path, file contents trimmed) or `NAME`.
pub fn env_or_file(name: &str) -> Result<Option<String>, String> {
    let file_var = format!("{name}_FILE");
    if let Some(path) = env_trimmed(&file_var) {
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("cannot read {file_var} ({path}): {e}"))?;
        let text = text.trim().to_string();
        if text.is_empty() {
            return Err(format!("{file_var} ({path}) is empty"));
        }
        return Ok(Some(text));
    }
    Ok(env_trimmed(name))
}

fn env_or_file_required(name: &str) -> Result<String, String> {
    env_or_file(name)?.ok_or_else(|| format!("{name} (or {name}_FILE) is required"))
}

/// A path from `NAME_FILE` or `NAME`.
fn env_path(name: &str) -> Option<PathBuf> {
    env_or_file(name).ok().flatten().map(PathBuf::from)
}

fn parse_public_url(raw: &str) -> Result<(String, Vec<String>), String> {
    let url =
        Url::parse(raw).map_err(|e| format!("RVAULTWIKI_MCP_PUBLIC_URL is not a URL: {e}"))?;
    let host = url
        .host_str()
        .ok_or_else(|| "RVAULTWIKI_MCP_PUBLIC_URL has no host".to_string())?;
    let loopback = matches!(host, "localhost" | "127.0.0.1" | "::1");
    if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
        return Err(
            "RVAULTWIKI_MCP_PUBLIC_URL must be https:// (http is allowed only for loopback)".into(),
        );
    }
    if url.path() != "/" && !url.path().is_empty() {
        return Err(
            "RVAULTWIKI_MCP_PUBLIC_URL must be an origin (no path, query or fragment)".into(),
        );
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("RVAULTWIKI_MCP_PUBLIC_URL must not have a query or fragment".into());
    }
    let origin = format!(
        "{}://{}{}",
        url.scheme(),
        host,
        url.port().map(|p| format!(":{p}")).unwrap_or_default()
    );
    let mut hosts = vec![
        "localhost".to_string(),
        "127.0.0.1".to_string(),
        "::1".to_string(),
        host.to_string(),
    ];
    hosts.sort();
    hosts.dedup();
    Ok((origin, hosts))
}

const DEFAULT_GROK_REDIRECT_URIS: &[&str] = &[
    "https://grok.com/connectors-oauth-exchange-code/",
    "https://www.cursor.com/agents/mcp/oauth/callback",
    "https://www.cursor.com/bot/mcp/oauth/callback",
    "http://localhost:8787/callback",
    "http://127.0.0.1:8787/callback",
];

impl Config {
    pub fn from_env() -> Result<Self, String> {
        let state_dir = env_path("RVAULTWIKI_MCP_STATE_DIR")
            .unwrap_or_else(|| PathBuf::from("/var/lib/rvaultwiki-mcp"));
        let vault_path = env_path("RVAULTWIKI_MCP_VAULT_PATH")
            .or_else(|| env_path("RVAULTWIKI_MCP_VAULT"))
            .or_else(|| env_path("RVAULTWIKI_VAULT"))
            .unwrap_or_else(|| state_dir.join("vault.vault"));
        let key_file = env_path("RVAULTWIKI_MCP_VAULT_KEY_PATH")
            .or_else(|| env_path("RVAULTWIKI_MCP_KEY_FILE"))
            .or_else(|| env_path("RVAULTWIKI_KEY_FILE"))
            .unwrap_or_else(|| PathBuf::from("/etc/rvaultwiki-mcp/vault.key"));

        let bind_raw = env_trimmed("RVAULTWIKI_MCP_BIND_ADDR")
            .or_else(|| env_trimmed("RVAULTWIKI_MCP_BIND"))
            .unwrap_or_else(|| "127.0.0.1:8791".into());
        let bind: SocketAddr = bind_raw
            .parse()
            .map_err(|e| format!("invalid RVAULTWIKI_MCP_BIND {bind_raw:?}: {e}"))?;
        if !bind.ip().is_loopback() {
            return Err(format!(
                "RVAULTWIKI_MCP_BIND must be a loopback address (got {bind}); Caddy is the public listener"
            ));
        }

        let public_url_raw = env_or_file_required("RVAULTWIKI_MCP_PUBLIC_URL")?;
        let (public_url, mut allowed_hosts) = parse_public_url(&public_url_raw)?;
        if let Some(extra) = env_trimmed("RVAULTWIKI_MCP_ALLOWED_HOSTS") {
            for h in extra.split(',') {
                let h = h.trim();
                if !h.is_empty() && !allowed_hosts.iter().any(|x| x == h) {
                    allowed_hosts.push(h.to_string());
                }
            }
        }

        let oauth_client_id =
            env_trimmed("RVAULTWIKI_MCP_OAUTH_CLIENT_ID").unwrap_or_else(|| "grok-bot".to_string());
        let oauth_client_secret = env_or_file_required("RVAULTWIKI_MCP_OAUTH_CLIENT_SECRET")?;
        if oauth_client_secret.len() < 32 {
            return Err("RVAULTWIKI_MCP_OAUTH_CLIENT_SECRET must be at least 32 characters".into());
        }
        let redirect_raw = env_trimmed("RVAULTWIKI_MCP_OAUTH_REDIRECT_URIS");
        let oauth_redirect_uris: Vec<String> = match redirect_raw {
            Some(raw) => raw
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
            None => DEFAULT_GROK_REDIRECT_URIS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
        };
        if oauth_redirect_uris.is_empty() {
            return Err(
                "RVAULTWIKI_MCP_OAUTH_REDIRECT_URIS must list at least one redirect URI".into(),
            );
        }
        for uri in &oauth_redirect_uris {
            Url::parse(uri).map_err(|e| format!("invalid redirect URI {uri:?}: {e}"))?;
        }

        let operator_name =
            env_trimmed("RVAULTWIKI_MCP_OPERATOR_NAME").unwrap_or_else(|| "operator".to_string());
        let agent_clients = match env_path("RVAULTWIKI_MCP_AGENT_CLIENTS_FILE") {
            Some(path) => parse_agent_clients(&path, &oauth_client_id)?,
            None => Vec::new(),
        };
        let operator_password_hash = env_or_file_required("RVAULTWIKI_MCP_OPERATOR_PASSWORD_HASH")?;
        if !operator_password_hash.starts_with("$argon2") {
            return Err("RVAULTWIKI_MCP_OPERATOR_PASSWORD_HASH must be an Argon2 PHC string (use `rvaultwiki-mcp hash-password`)".into());
        }

        let oauth_db =
            env_path("RVAULTWIKI_MCP_OAUTH_DB").unwrap_or_else(|| state_dir.join("oauth.sqlite"));
        let audit_log = Some(
            env_path("RVAULTWIKI_MCP_AUDIT_LOG").unwrap_or_else(|| state_dir.join("audit.jsonl")),
        );
        let author = env_trimmed("RVAULTWIKI_MCP_AUTHOR").unwrap_or_else(|| "Grok Bot".to_string());
        let max_age = env_trimmed("RVAULTWIKI_MCP_SYNC_READ_MAX_AGE_SECS")
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(30);
        let notify_quiet_secs = env_trimmed("RVAULTWIKI_MCP_NOTIFY_QUIET_SECS")
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(90);
        let notify_max_hold_secs = env_trimmed("RVAULTWIKI_MCP_NOTIFY_MAX_HOLD_SECS")
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(600);

        let notify = match env_trimmed("RVAULTWIKI_MCP_NOTIFY_URL") {
            Some(url) => {
                let parsed = Url::parse(&url)
                    .map_err(|e| format!("invalid RVAULTWIKI_MCP_NOTIFY_URL: {e}"))?;
                if parsed.scheme() != "https"
                    && parsed.host_str() != Some("localhost")
                    && parsed.host_str() != Some("127.0.0.1")
                {
                    return Err("RVAULTWIKI_MCP_NOTIFY_URL must be https://".into());
                }
                let hmac_text = env_or_file_required("RVAULTWIKI_MCP_NOTIFY_HMAC")?;
                let hmac = decode_hex(&hmac_text).ok_or_else(|| {
                    "RVAULTWIKI_MCP_NOTIFY_HMAC must be hex (32+ bytes)".to_string()
                })?;
                if hmac.len() < 32 {
                    return Err("RVAULTWIKI_MCP_NOTIFY_HMAC must be at least 32 bytes".into());
                }
                let key_id = env_trimmed("RVAULTWIKI_MCP_NOTIFY_KEY_ID")
                    .unwrap_or_else(|| "rvaultwiki-mcp".to_string());
                let ca_file = env_path("RVAULTWIKI_MCP_NOTIFY_CA_FILE").ok_or_else(|| {
                    "RVAULTWIKI_MCP_NOTIFY_CA_FILE is required when notifications are enabled"
                        .to_string()
                })?;
                let cert_file = env_path("RVAULTWIKI_MCP_NOTIFY_CERT_FILE").ok_or_else(|| {
                    "RVAULTWIKI_MCP_NOTIFY_CERT_FILE is required when notifications are enabled"
                        .to_string()
                })?;
                let key_file = env_path("RVAULTWIKI_MCP_NOTIFY_KEY_FILE").ok_or_else(|| {
                    "RVAULTWIKI_MCP_NOTIFY_KEY_FILE is required when notifications are enabled"
                        .to_string()
                })?;
                Some(NotifyConfig {
                    url,
                    key_id,
                    hmac,
                    ca_file,
                    cert_file,
                    key_file,
                })
            }
            None => None,
        };

        Ok(Self {
            vault_path,
            key_file,
            bind,
            public_url,
            allowed_hosts,
            oauth_client_id,
            oauth_client_secret,
            agent_clients,
            oauth_redirect_uris,
            operator_name,
            operator_password_hash,
            oauth_db,
            audit_log,
            author,
            sync_read_max_age: Duration::from_secs(max_age),
            notify_quiet: Duration::from_secs(notify_quiet_secs),
            notify_max_hold: Duration::from_secs(notify_max_hold_secs),
            notify,
        })
    }

    pub fn resource_url(&self) -> String {
        format!("{}/mcp", self.public_url)
    }
}

fn parse_agent_clients(path: &Path, grok_client_id: &str) -> Result<Vec<(String, String)>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (idx, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, secret)) = line.split_once('=') else {
            return Err(format!(
                "{}:{}: expected agent-name=secret",
                path.display(),
                idx + 1
            ));
        };
        let name = name.trim();
        let secret = secret.trim();
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            return Err(format!(
                "{}:{}: invalid agent client name {name:?}",
                path.display(),
                idx + 1
            ));
        }
        if name == grok_client_id {
            return Err(format!(
                "{}:{}: agent client name {name:?} collides with the Grok client id",
                path.display(),
                idx + 1
            ));
        }
        if secret.len() < 32 {
            return Err(format!(
                "{}:{}: secret for {name:?} must be at least 32 characters",
                path.display(),
                idx + 1
            ));
        }
        if !seen.insert(name.to_string()) {
            return Err(format!(
                "{}:{}: duplicate agent client {name:?}",
                path.display(),
                idx + 1
            ));
        }
        out.push((name.to_string(), secret.to_string()));
    }
    Ok(out)
}

pub fn decode_hex(text: &str) -> Option<Vec<u8>> {
    let clean: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if !clean.len().is_multiple_of(2) || clean.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 2);
    for i in (0..clean.len()).step_by(2) {
        out.push(u8::from_str_radix(&clean[i..i + 2], 16).ok()?);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_url_validation() {
        let (origin, hosts) = parse_public_url("https://mcp.example.com/").unwrap();
        assert_eq!(origin, "https://mcp.example.com");
        assert!(hosts.contains(&"mcp.example.com".to_string()));
        assert!(parse_public_url("http://mcp.example.com").is_err());
        assert!(parse_public_url("https://mcp.example.com/path").is_err());
        assert!(parse_public_url("https://mcp.example.com/?q=1").is_err());
        assert!(parse_public_url("http://127.0.0.1:8791").is_ok());
    }

    #[test]
    fn hex_decoding() {
        assert_eq!(decode_hex("00ff10").unwrap(), vec![0, 255, 16]);
        assert_eq!(decode_hex("00 ff\n10").unwrap(), vec![0, 255, 16]);
        assert!(decode_hex("xyz").is_none());
        assert!(decode_hex("").is_none());
    }
}
