//! MCP tool surface: wiki pages and outlines, backed by the encrypted vault.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use rmcp::handler::server::tool::Extension;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::schemars::JsonSchema;
use rmcp::{tool, tool_router};
use rvaultwiki_core::outline::{
    cmp_outline_siblings, OutlineMutationOutcome, OutlineTimelineFilter, OutlineTreeNode,
};
use rvaultwiki_core::vault::{PageEdit, PageSaveOutcome};
use rvaultwiki_core::{format_utc, OutlineLink, OutlineStatus, Page, Vault};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::audit::AuditLog;
use crate::config::Config;
use crate::notify::Notifier;
use crate::vault::VaultSession;

/// Per-authenticated-client write budget per minute.
const WRITE_LIMIT_PER_CLIENT: u32 = 60;
/// Overall write budget per minute across all clients.
const WRITE_LIMIT_GLOBAL: u32 = 240;

#[derive(Default)]
struct WriteWindow {
    window: u64,
    global: u32,
    clients: HashMap<String, u32>,
}

#[derive(Clone)]
pub struct McpHandler {
    pub cfg: Arc<Config>,
    pub audit: Arc<AuditLog>,
    pub notifier: Option<Arc<Notifier>>,
    write_limit: Arc<Mutex<WriteWindow>>,
}

const RULES_PAGE: &str = "AGENTS.md";

/// Short, built-in outline rules used when the vault has no `AGENTS.md` page
/// and repeated at the top of the MCP server instructions.
const BUILT_IN_SHORT_RULES: &str = "The vault page \"AGENTS.md\" is the rule set; read it at the start of each session and follow it.\n\n\
- When the owner unblocks or ticks an item, or writes \"go ahead\", \"done\" or \"fixed\" on it, update every related item that same turn: the Issues entry, any \"Waiting on\" line, and its parent and children. Never leave an item blocked once its reason is gone.\n\
- When a job is finished, tick the item, its children, the matching Issues line, and the parent once all its children are done. Then re-read the outline and check that nothing open or blocked is left for that job.";

fn built_in_short_rules() -> String {
    BUILT_IN_SHORT_RULES.to_string()
}

impl McpHandler {
    pub fn new(cfg: Arc<Config>, audit: Arc<AuditLog>, notifier: Option<Arc<Notifier>>) -> Self {
        Self {
            cfg,
            audit,
            notifier,
            write_limit: Arc::new(Mutex::new(WriteWindow::default())),
        }
    }

    /// MCP server instructions: the short rules always appear, followed by the
    /// live `AGENTS.md` page body when the vault has one, so the operator can
    /// update client guidance from the app/wiki.
    pub fn instructions(&self) -> Option<String> {
        let read =
            || crate::vault::read_page_body(&self.cfg.vault_path, &self.cfg.key_file, RULES_PAGE);
        // `get_info` is synchronous; move the blocking vault lock wait off the
        // runtime workers when called from a multi-thread Tokio runtime.
        let result = match tokio::runtime::Handle::try_current() {
            Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
                tokio::task::block_in_place(read)
            }
            _ => read(),
        };
        let body = result.ok().flatten().filter(|body| !body.trim().is_empty());
        Some(match body {
            Some(body) => format!("{}\n\n{body}", built_in_short_rules()),
            None => built_in_short_rules(),
        })
    }

    fn allow_write(&self, client: &str) -> Result<(), &'static str> {
        let window = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() / 60)
            .unwrap_or(0);
        self.allow_write_in_window(client, window)
    }

    fn allow_write_in_window(&self, client: &str, window: u64) -> Result<(), &'static str> {
        let Ok(mut limit) = self.write_limit.lock() else {
            return Err("write rate limit unavailable; retry later");
        };
        if limit.window != window {
            limit.window = window;
            limit.global = 0;
            limit.clients.clear();
        }
        if limit.global >= WRITE_LIMIT_GLOBAL {
            return Err("write rate limit exceeded (240/minute overall); retry later");
        }
        let count = limit.clients.entry(client.to_string()).or_insert(0);
        if *count >= WRITE_LIMIT_PER_CLIENT {
            return Err("write rate limit exceeded (60/minute per client); retry later");
        }
        *count += 1;
        limit.global += 1;
        Ok(())
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct Empty {}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct OutlineListReq {
    /// Root outline node ID (node_...) to filter to; omit for all outlines.
    outline: Option<String>,
    /// Filter by status: open, decided, done, blocked, info.
    status: Option<String>,
    /// Include soft-deleted items.
    include_deleted: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct OutlineReadReq {
    /// Start at this node ID (omit to read all outline root pages).
    node: Option<String>,
    /// Maximum depth to descend (0 = root only).
    depth: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct OutlineAddReq {
    /// Parent node ID; omit to create a new root outline page using text as its title.
    parent: Option<String>,
    /// Item text (or new outline page title).
    text: String,
    /// Status: open (default), decided, done, blocked, info.
    status: Option<String>,
    /// Links in label=target form.
    links: Option<Vec<String>>,
    /// Insert before this sibling node ID.
    before: Option<String>,
    /// Insert after this sibling node ID.
    after: Option<String>,
    /// Optional author label for local machine clients; omit to use the server author.
    author: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct OutlineEditReq {
    /// Node ID (node_...).
    id: String,
    /// Current head_rev from outline_read or outline_list.
    expect_rev: String,
    /// Replacement text. Optional when only links change.
    text: Option<String>,
    /// Links to add in label=target form.
    links: Option<Vec<String>>,
    /// Remove existing links before adding links.
    clear_links: Option<bool>,
    /// Optional author label for local machine clients; omit to use the server author.
    author: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct OutlineStatusReq {
    /// Node ID (node_...).
    id: String,
    /// Status: open, decided, done, blocked, info.
    status: String,
    /// Current head_rev.
    expect_rev: String,
    /// Optional author label for local machine clients; omit to use the server author.
    author: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct OutlineMoveReq {
    /// Node ID to move.
    id: String,
    /// New parent node ID.
    parent: String,
    /// Current head_rev.
    expect_rev: String,
    /// Place before this sibling node ID.
    before: Option<String>,
    /// Place after this sibling node ID.
    after: Option<String>,
    /// Optional author label for local machine clients; omit to use the server author.
    author: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct OutlineIdReq {
    /// Node ID (node_...).
    id: String,
    /// Optional author label for local machine clients; omit to use the server author.
    author: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct OutlineTimelineReq {
    /// Filter to revisions of this node ID.
    node: Option<String>,
    /// Filter to revisions in this root outline ID.
    outline: Option<String>,
    /// Case-insensitive author filter.
    author: Option<String>,
    /// ISO-8601 or Unix milliseconds lower bound.
    since: Option<String>,
    /// Only conflict revisions.
    conflicts_only: Option<bool>,
    /// Maximum revisions returned.
    limit: Option<usize>,
    /// Offset into the timeline.
    offset: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ChangesSinceReq {
    /// ISO-8601 or Unix milliseconds lower bound.
    since: Option<String>,
    /// Local arrival cursor returned by the previous call (0 for the first call).
    cursor: Option<u64>,
    /// Skip the throttled sync-before-read.
    no_sync: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PageReadReq {
    /// Page title or UUID.
    pub(crate) page: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PageSearchReq {
    /// Search query.
    query: String,
    /// Maximum hits per section (default 20).
    limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PageCreateReq {
    /// Unique page title (case-insensitive).
    title: String,
    /// Markdown body; empty if omitted.
    body: Option<String>,
    /// Optional author label for local machine clients (not stored on pages).
    author: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PageEditReq {
    /// Page title or UUID.
    page: String,
    /// Current page rev from page_read or page_list.
    expect_rev: String,
    /// Replacement Markdown body.
    body: Option<String>,
    /// Text appended as a new line instead of replacing the body.
    append: Option<String>,
    /// Optional author label for local machine clients (not stored on pages).
    author: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PageDeleteReq {
    /// Page title or UUID.
    page: String,
    /// Only delete if the page is still at this rev.
    expect_rev: Option<String>,
    /// Optional author label for local machine clients (not stored on pages).
    author: Option<String>,
}

fn ok(data: Value) -> String {
    json!({ "ok": true, "data": data }).to_string()
}

fn fail(message: impl Into<String>) -> String {
    json!({ "ok": false, "error": message.into() }).to_string()
}

fn iso_utc(ms: i64) -> String {
    format!("{}Z", format_utc(ms).replacen(' ', "T", 1))
}

fn parse_status(s: &str) -> Result<OutlineStatus, String> {
    OutlineStatus::parse(s).ok_or_else(|| {
        format!("invalid status {s:?}; valid statuses: open, decided, done, blocked, info")
    })
}

fn parse_links(raw: &[String]) -> Result<Vec<OutlineLink>, String> {
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        let Some((label, target)) = item.split_once('=') else {
            return Err(format!("invalid link {item:?}; use label=target"));
        };
        let label = label.trim();
        let target = target.trim();
        if label.is_empty() || target.is_empty() {
            return Err(format!(
                "invalid link {item:?}: label and target must be non-empty"
            ));
        }
        out.push(OutlineLink {
            label: label.to_string(),
            target: target.to_string(),
        });
    }
    Ok(out)
}

fn parse_timestamp_ms(input: &str) -> Result<i64, String> {
    let s = input.trim();
    if s.is_empty() {
        return Err("timestamp must not be empty".into());
    }
    if let Ok(ms) = s.parse::<i64>() {
        return Ok(ms);
    }
    let (date_part, rest) = match s.find(['T', 't', ' ']) {
        Some(idx) => (&s[..idx], Some(&s[idx + 1..])),
        None => (s, None),
    };
    let date_parts: Vec<&str> = date_part.split('-').collect();
    if date_parts.len() != 3 {
        return Err(format!("invalid timestamp {s:?}"));
    }
    let year: i64 = date_parts[0]
        .parse()
        .map_err(|_| format!("invalid year in {s:?}"))?;
    let month: u32 = date_parts[1]
        .parse()
        .map_err(|_| format!("invalid month in {s:?}"))?;
    let day: u32 = date_parts[2]
        .parse()
        .map_err(|_| format!("invalid day in {s:?}"))?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return Err(format!("out-of-range date in {s:?}"));
    }
    let days = days_from_civil(year, month, day);
    let mut total_secs = days * 86_400;
    let mut millis: i64 = 0;
    if let Some(time_and_tz) = rest {
        let (time_part, tz_offset_secs) = split_tz(time_and_tz)?;
        let (hms, frac_ms) = match time_part.split_once('.') {
            Some((h, f)) => (h, parse_frac_ms(f)?),
            None => (time_part, 0),
        };
        let tparts: Vec<&str> = hms.split(':').collect();
        if tparts.len() < 2 || tparts.len() > 3 {
            return Err(format!("invalid time in {s:?}"));
        }
        let hour: i64 = tparts[0]
            .parse()
            .map_err(|_| format!("invalid hour in {s:?}"))?;
        let min: i64 = tparts[1]
            .parse()
            .map_err(|_| format!("invalid minute in {s:?}"))?;
        let sec: i64 = if tparts.len() == 3 {
            tparts[2]
                .parse()
                .map_err(|_| format!("invalid second in {s:?}"))?
        } else {
            0
        };
        if !(0..=23).contains(&hour) || !(0..=59).contains(&min) || !(0..=60).contains(&sec) {
            return Err(format!("out-of-range time in {s:?}"));
        }
        total_secs += hour * 3600 + min * 60 + sec - tz_offset_secs;
        millis = frac_ms;
    }
    Ok(total_secs * 1000 + millis)
}

fn split_tz(s: &str) -> Result<(&str, i64), String> {
    if let Some(stripped) = s.strip_suffix('Z').or_else(|| s.strip_suffix('z')) {
        return Ok((stripped, 0));
    }
    if let Some(idx) = s.rfind(['+', '-']) {
        let time_part = &s[..idx];
        let sign: i64 = if s.as_bytes()[idx] == b'+' { 1 } else { -1 };
        let off = &s[idx + 1..];
        let (oh, om) = match off.split_once(':') {
            Some((h, m)) => (h, m),
            None if off.len() == 4 => (&off[..2], &off[2..]),
            _ => return Err(format!("invalid timezone offset {off:?}")),
        };
        let h: i64 = oh.parse().map_err(|_| format!("invalid tz hour {off:?}"))?;
        let m: i64 = om
            .parse()
            .map_err(|_| format!("invalid tz minute {off:?}"))?;
        return Ok((time_part, sign * (h * 3600 + m * 60)));
    }
    Ok((s, 0))
}

fn parse_frac_ms(frac: &str) -> Result<i64, String> {
    if frac.is_empty() || !frac.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("invalid fractional seconds {frac:?}"));
    }
    let padded = format!("{frac:0<3}");
    padded[..3]
        .parse::<i64>()
        .map_err(|_| format!("invalid fractional seconds {frac:?}"))
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(m);
    let d = i64::from(d);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn outcome_to_value(outcome: OutlineMutationOutcome) -> Result<(Value, Vec<String>), String> {
    match outcome {
        OutlineMutationOutcome::Saved {
            node,
            rev,
            warnings,
        } => {
            let outlines = vec![node.outline_id.clone()];
            Ok((
                json!({
                    "outcome": "saved",
                    "node": node,
                    "rev": rev,
                    "warnings": warnings,
                }),
                outlines,
            ))
        }
        OutlineMutationOutcome::NoOp { node } => Ok((
            json!({ "outcome": "no_op", "node": node }),
            Vec::new(),
        )),
        OutlineMutationOutcome::Conflict {
            current,
            conflict_rev,
        } => Err(format!(
            "revision conflict on {}: current head_rev is {} (your edit was saved as conflict rev {}); re-read the node and retry with expect_rev {}",
            current.id, current.head_rev, conflict_rev.id, current.head_rev
        )),
    }
}

fn prune_tree_depth(
    nodes: Vec<OutlineTreeNode>,
    depth: usize,
    max_depth: Option<usize>,
) -> Vec<OutlineTreeNode> {
    nodes
        .into_iter()
        .map(|mut tn| {
            if max_depth.is_some_and(|m| depth >= m) {
                tn.children.clear();
            } else {
                tn.children = prune_tree_depth(tn.children, depth + 1, max_depth);
            }
            tn
        })
        .collect()
}

fn find_subtree(nodes: &[OutlineTreeNode], target_id: &str) -> Option<OutlineTreeNode> {
    for tn in nodes {
        if tn.node.id == target_id {
            return Some(tn.clone());
        }
        if let Some(found) = find_subtree(&tn.children, target_id) {
            return Some(found);
        }
    }
    None
}

fn find_page<'a>(vault: &'a Vault, key: &str) -> Result<&'a Page, String> {
    let key = key.trim();
    if let Ok(id) = Uuid::parse_str(key) {
        if let Some(p) = vault.page(id) {
            return Ok(p);
        }
    }
    vault
        .page_by_name(key)
        .ok_or_else(|| format!("page not found: {key:?}; use page_list to see page IDs and titles"))
}

fn page_detail(vault: &Vault, p: &Page) -> Value {
    json!({
        "id": p.id,
        "title": p.display_name,
        "rev": p.content_rev(),
        "created_at": p.created_at,
        "updated_at": p.modified_at,
        "updated": iso_utc(p.modified_at),
        "aliases": p.aliases,
        "body": p.body_md,
        "attachments": vault.attachments_for(p.id),
    })
}

fn append_line(body: &str, text: &str) -> String {
    if body.is_empty() {
        format!("{text}\n")
    } else if body.ends_with('\n') {
        format!("{body}{text}\n")
    } else {
        format!("{body}\n{text}\n")
    }
}

impl McpHandler {
    async fn read_with<F>(&self, tool: &str, target: &str, f: F) -> String
    where
        F: FnOnce(&Vault) -> Result<Value, String>,
    {
        let started = Instant::now();
        let result = async {
            let session = VaultSession::open_for_read(&self.cfg).await?;
            f(&session.vault)
        }
        .await;
        match result {
            Ok(value) => {
                self.audit.event(
                    "tool",
                    json!({
                        "tool": tool,
                        "target": target,
                        "outcome": "ok",
                        "duration_ms": started.elapsed().as_millis() as u64,
                    }),
                );
                ok(value)
            }
            Err(error) => {
                self.audit.event(
                    "tool",
                    json!({
                        "tool": tool,
                        "target": target,
                        "outcome": "error",
                        "duration_ms": started.elapsed().as_millis() as u64,
                    }),
                );
                fail(error)
            }
        }
    }

    async fn write_with<F>(
        &self,
        client: &str,
        tool: &str,
        target: &str,
        author_override: Option<&str>,
        f: F,
    ) -> String
    where
        F: FnOnce(&mut Vault, &str) -> Result<(Value, Vec<String>), String>,
    {
        let started = Instant::now();
        if let Err(message) = self.allow_write(client) {
            self.audit.event(
                "tool",
                json!({ "tool": tool, "target": target, "client": client, "outcome": "rate_limited" }),
            );
            return fail(message);
        }
        let result = async {
            let mut session = VaultSession::open_for_write(&self.cfg).await?;
            let author = author_override
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&self.cfg.author);
            let (mut value, _outlines) = f(&mut session.vault, author)?;
            let (sync_report, sync_warning) = session.sync_after_write().await;
            if let Some(obj) = value.as_object_mut() {
                if let Some(report) = &sync_report {
                    obj.insert(
                        "sync".to_string(),
                        serde_json::to_value(report).unwrap_or(Value::Null),
                    );
                }
                if let Some(warning) = &sync_warning {
                    obj.insert("warning".to_string(), Value::String(warning.clone()));
                }
            }
            Ok::<Value, String>(value)
        }
        .await;
        match result {
            Ok(value) => {
                self.audit.event(
                    "tool",
                    json!({
                        "tool": tool,
                        "target": target,
                        "outcome": "ok",
                        "duration_ms": started.elapsed().as_millis() as u64,
                    }),
                );
                ok(value)
            }
            Err(error) => {
                self.audit.event(
                    "tool",
                    json!({
                        "tool": tool,
                        "target": target,
                        "outcome": "error",
                        "duration_ms": started.elapsed().as_millis() as u64,
                    }),
                );
                fail(error)
            }
        }
    }
}

#[tool_router]
impl McpHandler {
    #[tool(
        description = "Report rVaultWiki MCP vault name, page and outline counts, sync status and configured author. Never returns secrets or key material."
    )]
    async fn vault_info(&self, Parameters(_): Parameters<Empty>) -> String {
        self.read_with("vault_info", "vault", |vault| {
            let sync_configured = vault.sync_config().ok().flatten().is_some();
            Ok(json!({
                "vault_name": vault.meta().vault_name,
                "page_count": vault.page_count(),
                "outline_root_count": vault.outline_roots(false).len(),
                "sync_configured": sync_configured,
                "author": self.cfg.author,
                "outline_writable": vault.check_outline_writable().is_ok(),
            }))
        })
        .await
    }

    #[tool(
        description = "Return the vault's AGENTS.md rule page body and current revision live from the vault. If the page is missing, returns the built-in short outline rules."
    )]
    async fn agent_rules(&self, Parameters(_): Parameters<Empty>) -> String {
        self.read_with("agent_rules", RULES_PAGE, |vault| {
            match vault.page_by_name(RULES_PAGE) {
                Some(page) => Ok(json!({
                    "source": "vault",
                    "page": RULES_PAGE,
                    "title": page.display_name,
                    "rev": page.content_rev(),
                    "body": page.body_md,
                })),
                None => Ok(json!({
                    "source": "built_in",
                    "page": RULES_PAGE,
                    "body": built_in_short_rules(),
                })),
            }
        })
        .await
    }

    #[tool(
        description = "List outline items, optionally filtered by root outline ID, status (open, decided, done, blocked, info) and deleted state. Returns full node records with head_rev. When updating an item, update related items and children together (the Issues entry, Waiting-on lines, parent and children) so no stale blocked item is left."
    )]
    async fn outline_list(&self, Parameters(req): Parameters<OutlineListReq>) -> String {
        let target = req.outline.clone().unwrap_or_else(|| "all".into());
        self.read_with("outline_list", &target, |vault| {
            let status_filter = match req.status.as_deref() {
                Some(s) => Some(parse_status(s)?),
                None => None,
            };
            let include_deleted = req.include_deleted.unwrap_or(false);
            let mut nodes: Vec<_> = vault
                .outline_nodes()
                .filter(|n| include_deleted || !n.deleted)
                .filter(|n| req.outline.as_deref().is_none_or(|oid| n.outline_id == oid))
                .filter(|n| status_filter.is_none_or(|st| n.status == st))
                .cloned()
                .collect();
            nodes.sort_by(|a, b| {
                a.outline_id
                    .cmp(&b.outline_id)
                    .then_with(|| cmp_outline_siblings(a, b))
            });
            serde_json::to_value(nodes).map_err(|e| e.to_string())
        })
        .await
    }

    #[tool(
        description = "Read the outline tree (or a subtree) with optional depth limit. With no node, returns all root outline pages. After reading, update related items and children together when an item changes state or a job finishes; re-read to confirm nothing open or blocked is left."
    )]
    async fn outline_read(&self, Parameters(req): Parameters<OutlineReadReq>) -> String {
        let target = req.node.clone().unwrap_or_else(|| "all".into());
        self.read_with("outline_read", &target, |vault| {
            let mut tree = vault.outline_tree(None, false);
            if let Some(target) = req.node.as_deref() {
                let found = find_subtree(&tree.roots, target)
                    .or_else(|| find_subtree(&tree.recovered, target))
                    .ok_or_else(|| format!("outline node not found: {target}"))?;
                tree.roots = prune_tree_depth(vec![found], 0, req.depth);
                tree.recovered.clear();
            } else {
                tree.roots = prune_tree_depth(tree.roots, 0, req.depth);
                tree.recovered = prune_tree_depth(tree.recovered, 0, req.depth);
            }
            serde_json::to_value(&tree).map_err(|e| e.to_string())
        })
        .await
    }

    #[tool(
        description = "Add an outline item. With no parent, creates a new root outline page using text as its title. With a parent, adds a child item. Returns node, revision and warnings."
    )]
    async fn outline_add(
        &self,
        Extension(parts): Extension<axum::http::request::Parts>,
        Parameters(req): Parameters<OutlineAddReq>,
    ) -> String {
        let target = req.parent.clone().unwrap_or_else(|| "root".into());
        let author = req.author.clone();
        let client_id = crate::oauth::client_identity(&parts);
        self.write_with(
            client_id.as_str(),
            "outline_add",
            &target,
            author.as_deref(),
            |vault, author| {
                let status = parse_status(req.status.as_deref().unwrap_or("open"))?;
                let links = parse_links(&req.links.unwrap_or_default())?;
                let outcome = vault
                    .add_outline_node(
                        req.parent.as_deref(),
                        &req.text,
                        status,
                        author,
                        links,
                        req.before.as_deref(),
                        req.after.as_deref(),
                    )
                    .map_err(|e| e.to_string())?;
                outcome_to_value(outcome)
            },
        )
        .await
    }

    #[tool(
        description = "Edit an outline item's text and/or links. Requires expect_rev (the item's current head_rev) for optimistic concurrency. Links are label=target strings; clear_links removes existing links first."
    )]
    async fn outline_edit(
        &self,
        Extension(parts): Extension<axum::http::request::Parts>,
        Parameters(req): Parameters<OutlineEditReq>,
    ) -> String {
        let target = req.id.clone();
        let author = req.author.clone();
        let client_id = crate::oauth::client_identity(&parts);
        self.write_with(
            client_id.as_str(),
            "outline_edit",
            &target,
            author.as_deref(),
            |vault, author| {
                let current = vault
                    .outline_node(&req.id)
                    .cloned()
                    .ok_or_else(|| format!("outline node not found: {}", req.id))?;
                let outline_id = current.outline_id.clone();
                let links_provided = req.links.as_ref().is_some_and(|v| !v.is_empty())
                    || req.clear_links.unwrap_or(false);
                let outcome = if links_provided {
                    let added = parse_links(&req.links.unwrap_or_default())?;
                    let mut next_links = if req.clear_links.unwrap_or(false) {
                        Vec::new()
                    } else {
                        current.links.clone()
                    };
                    next_links.extend(added);
                    vault
                        .set_outline_links(
                            &req.id,
                            req.text.as_deref(),
                            next_links,
                            author,
                            Some(&req.expect_rev),
                        )
                        .map_err(|e| e.to_string())?
                } else {
                    let text = req.text.as_deref().ok_or_else(|| {
                        "nothing to change: pass text, links or clear_links".to_string()
                    })?;
                    vault
                        .edit_outline_node(&req.id, text, author, Some(&req.expect_rev))
                        .map_err(|e| e.to_string())?
                };
                let (value, mut outlines) = outcome_to_value(outcome)?;
                if outlines.is_empty() {
                    outlines.push(outline_id);
                }
                Ok((value, outlines))
            },
        )
        .await
    }

    #[tool(
        description = "Change an outline item's status (open, decided, done, blocked, info). Requires expect_rev. Update related items and children together: change the matching Issues entry, any Waiting on line, the parent and children in the same turn, and never leave an item blocked once its reason is gone."
    )]
    async fn outline_status(
        &self,
        Extension(parts): Extension<axum::http::request::Parts>,
        Parameters(req): Parameters<OutlineStatusReq>,
    ) -> String {
        let target = req.id.clone();
        let author = req.author.clone();
        let client_id = crate::oauth::client_identity(&parts);
        self.write_with(
            client_id.as_str(),
            "outline_status",
            &target,
            author.as_deref(),
            |vault, author| {
                let outline_id = vault
                    .outline_node(&req.id)
                    .map(|n| n.outline_id.clone())
                    .ok_or_else(|| format!("outline node not found: {}", req.id))?;
                let status = parse_status(&req.status)?;
                let outcome = vault
                    .set_outline_status(&req.id, status, author, Some(&req.expect_rev))
                    .map_err(|e| e.to_string())?;
                let (value, mut outlines) = outcome_to_value(outcome)?;
                if outlines.is_empty() {
                    outlines.push(outline_id);
                }
                Ok((value, outlines))
            },
        )
        .await
    }

    #[tool(
        description = "Move or reorder an outline item under a parent, optionally before/after a sibling. Requires expect_rev."
    )]
    async fn outline_move(
        &self,
        Extension(parts): Extension<axum::http::request::Parts>,
        Parameters(req): Parameters<OutlineMoveReq>,
    ) -> String {
        let target = req.id.clone();
        let author = req.author.clone();
        let client_id = crate::oauth::client_identity(&parts);
        self.write_with(
            client_id.as_str(),
            "outline_move",
            &target,
            author.as_deref(),
            |vault, author| {
                let old_outline = vault
                    .outline_node(&req.id)
                    .map(|n| n.outline_id.clone())
                    .ok_or_else(|| format!("outline node not found: {}", req.id))?;
                let outcome = vault
                    .move_outline_node(
                        &req.id,
                        &req.parent,
                        req.before.as_deref(),
                        req.after.as_deref(),
                        author,
                        Some(&req.expect_rev),
                    )
                    .map_err(|e| e.to_string())?;
                let (value, mut outlines) = outcome_to_value(outcome)?;
                if let Some(obj) = value.as_object() {
                    if let Some(new_outline) = obj
                        .get("node")
                        .and_then(|n| n.get("outline_id"))
                        .and_then(Value::as_str)
                    {
                        if new_outline != old_outline && !outlines.iter().any(|o| o == new_outline)
                        {
                            outlines.push(new_outline.to_string());
                        }
                    }
                }
                if outlines.is_empty() {
                    outlines.push(old_outline);
                }
                Ok((value, outlines))
            },
        )
        .await
    }

    #[tool(
        description = "Soft-delete an outline item. Read the item first; deletion has no expect_rev check."
    )]
    async fn outline_delete(
        &self,
        Extension(parts): Extension<axum::http::request::Parts>,
        Parameters(req): Parameters<OutlineIdReq>,
    ) -> String {
        let target = req.id.clone();
        let author = req.author.clone();
        let client_id = crate::oauth::client_identity(&parts);
        self.write_with(
            client_id.as_str(),
            "outline_delete",
            &target,
            author.as_deref(),
            |vault, author| {
                let outline_id = vault
                    .outline_node(&req.id)
                    .map(|n| n.outline_id.clone())
                    .ok_or_else(|| format!("outline node not found: {}", req.id))?;
                let outcome = vault
                    .delete_outline_node(&req.id, author)
                    .map_err(|e| e.to_string())?;
                let (value, mut outlines) = outcome_to_value(outcome)?;
                if outlines.is_empty() {
                    outlines.push(outline_id);
                }
                Ok((value, outlines))
            },
        )
        .await
    }

    #[tool(description = "Restore a soft-deleted outline item.")]
    async fn outline_restore(
        &self,
        Extension(parts): Extension<axum::http::request::Parts>,
        Parameters(req): Parameters<OutlineIdReq>,
    ) -> String {
        let target = req.id.clone();
        let author = req.author.clone();
        let client_id = crate::oauth::client_identity(&parts);
        self.write_with(
            client_id.as_str(),
            "outline_restore",
            &target,
            author.as_deref(),
            |vault, author| {
                let outline_id = vault
                    .outline_node(&req.id)
                    .map(|n| n.outline_id.clone())
                    .ok_or_else(|| format!("outline node not found: {}", req.id))?;
                let outcome = vault
                    .restore_outline_node(&req.id, author)
                    .map_err(|e| e.to_string())?;
                let (value, mut outlines) = outcome_to_value(outcome)?;
                if outlines.is_empty() {
                    outlines.push(outline_id);
                }
                Ok((value, outlines))
            },
        )
        .await
    }

    #[tool(
        description = "Show outline revision history, newest first, with optional node/outline/author/since/conflicts_only filters and limit/offset paging."
    )]
    async fn outline_timeline(&self, Parameters(req): Parameters<OutlineTimelineReq>) -> String {
        let target = req
            .node
            .clone()
            .or(req.outline.clone())
            .unwrap_or_else(|| "all".into());
        self.read_with("outline_timeline", &target, |vault| {
            let since_ms = match req.since.as_deref() {
                Some(s) => Some(parse_timestamp_ms(s)?),
                None => None,
            };
            let filter = OutlineTimelineFilter {
                node_id: req.node,
                outline_id: req.outline,
                author: req.author,
                since: since_ms,
                conflicts_only: req.conflicts_only.unwrap_or(false),
                limit: req.limit,
                offset: req.offset.unwrap_or(0),
            };
            let revs = vault.outline_timeline(&filter).map_err(|e| e.to_string())?;
            serde_json::to_value(revs).map_err(|e| e.to_string())
        })
        .await
    }

    #[tool(
        description = "Return outline changes in time order since a timestamp and/or arrival cursor. Save the returned cursor and pass it on the next call. Pulls changes first unless no_sync is true."
    )]
    async fn changes_since(&self, Parameters(req): Parameters<ChangesSinceReq>) -> String {
        let target = req
            .cursor
            .map(|c| format!("cursor:{c}"))
            .unwrap_or_else(|| "since".into());
        let started = Instant::now();
        let result = async {
            let session = if req.no_sync.unwrap_or(false) {
                VaultSession::open_for_manual_sync(&self.cfg).await?
            } else {
                VaultSession::open_for_read(&self.cfg).await?
            };
            let since_ms = match req.since.as_deref() {
                Some(s) => Some(parse_timestamp_ms(s)?),
                None => None,
            };
            session
                .vault
                .outline_changes_since(since_ms, req.cursor)
                .map_err(|e| e.to_string())
        }
        .await;
        match result {
            Ok(changes) => {
                self.audit.event(
                    "tool",
                    json!({ "tool": "changes_since", "target": target, "outcome": "ok", "duration_ms": started.elapsed().as_millis() as u64 }),
                );
                ok(serde_json::to_value(changes).unwrap_or(Value::Null))
            }
            Err(error) => {
                self.audit.event(
                    "tool",
                    json!({ "tool": "changes_since", "target": target, "outcome": "error", "duration_ms": started.elapsed().as_millis() as u64 }),
                );
                fail(error)
            }
        }
    }

    #[tool(
        description = "Sync the shared vault now (pull, merge, push). Returns pushed/pulled/applied/conflicts counts."
    )]
    async fn vault_sync(&self, Parameters(_): Parameters<Empty>) -> String {
        let started = Instant::now();
        let result = async {
            let session = VaultSession::open_for_manual_sync(&self.cfg).await?;
            let (report, warning) = session.sync_explicit().await;
            match (report, warning) {
                (Some(report), None) => Ok(json!({ "sync": report })),
                (_, Some(warning)) => Err(warning),
                (None, None) => Ok(json!({ "sync_configured": false })),
            }
        }
        .await;
        match result {
            Ok(value) => {
                self.audit.event(
                    "tool",
                    json!({ "tool": "vault_sync", "target": "vault", "outcome": "ok", "duration_ms": started.elapsed().as_millis() as u64 }),
                );
                ok(value)
            }
            Err(error) => {
                self.audit.event(
                    "tool",
                    json!({ "tool": "vault_sync", "target": "vault", "outcome": "error", "duration_ms": started.elapsed().as_millis() as u64 }),
                );
                fail(error)
            }
        }
    }

    #[tool(description = "List wiki pages with id, title, last update and content revision (rev).")]
    async fn page_list(&self, Parameters(_): Parameters<Empty>) -> String {
        self.read_with("page_list", "pages", |vault| {
            let mut pages: Vec<Value> = vault
                .pages()
                .map(|p| {
                    json!({
                        "id": p.id,
                        "title": p.display_name,
                        "updated_at": p.modified_at,
                        "updated": iso_utc(p.modified_at),
                        "rev": p.content_rev(),
                    })
                })
                .collect();
            pages.sort_by_key(|p| {
                p.get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_lowercase()
            });
            Ok(Value::Array(pages))
        })
        .await
    }

    #[tool(
        description = "Read one wiki page by ID or title: Markdown body, revision and attachment metadata (never secret values)."
    )]
    pub(crate) async fn page_read(&self, Parameters(req): Parameters<PageReadReq>) -> String {
        let target = req.page.clone();
        self.read_with("page_read", &target, |vault| {
            let page = find_page(vault, &req.page)?;
            Ok(page_detail(vault, page))
        })
        .await
    }

    #[tool(
        description = "Full-text search wiki pages and outline items. Secret values are not indexed; snippets mask secrets."
    )]
    async fn page_search(&self, Parameters(req): Parameters<PageSearchReq>) -> String {
        let limit = req.limit.unwrap_or(20).clamp(1, 100);
        let target = req.query.clone();
        self.read_with("page_search", &target, |vault| {
            let pages = vault.search(&req.query, limit);
            let outlines = vault.search_outline(&req.query, limit);
            Ok(json!({ "pages": pages, "outlines": outlines }))
        })
        .await
    }

    #[tool(description = "Create a wiki page. Titles must be unique ignoring case.")]
    async fn page_create(
        &self,
        Extension(parts): Extension<axum::http::request::Parts>,
        Parameters(req): Parameters<PageCreateReq>,
    ) -> String {
        let target = req.title.clone();
        let author = req.author.clone();
        let client_id = crate::oauth::client_identity(&parts);
        self.write_with(
            client_id.as_str(),
            "page_create",
            &target,
            author.as_deref(),
            |vault, _author| {
                let body = req.body.unwrap_or_default();
                let page = vault
                    .create_page(&req.title, &body)
                    .map_err(|e| e.to_string())?;
                Ok((page_detail(vault, &page), Vec::new()))
            },
        )
        .await
    }

    #[tool(
        description = "Edit a wiki page body with optimistic concurrency. Provide replacement body or append text; expect_rev is required."
    )]
    async fn page_edit(
        &self,
        Extension(parts): Extension<axum::http::request::Parts>,
        Parameters(req): Parameters<PageEditReq>,
    ) -> String {
        let body_edit = req.body.is_some();
        let append_edit = req.append.is_some();
        let target = req.page.clone();
        let author = req.author.clone();
        let client_id = crate::oauth::client_identity(&parts);
        self.write_with(client_id.as_str(), "page_edit", &target, author.as_deref(), |vault, _author| {
            if body_edit && append_edit {
                return Err("pass either body or append, not both".into());
            }
            let current = find_page(vault, &req.page)?.clone();
            if current.content_rev() != req.expect_rev.trim() {
                return Err(format!(
                    "revision conflict on page {:?}: current rev is {} (you expected {}); re-read the page and retry",
                    current.display_name,
                    current.content_rev(),
                    req.expect_rev
                ));
            }
            let new_body = if let Some(text) = req.append {
                append_line(&current.body_md, &text)
            } else if let Some(body) = req.body {
                body
            } else {
                return Err("nothing to change: pass body or append".into());
            };
            let edit = PageEdit {
                id: current.id,
                display_name: current.display_name.clone(),
                body_md: new_body,
                aliases: current.aliases.clone(),
                categories: current.categories.clone(),
            };
            match vault
                .save_page_edit(edit, Some(req.expect_rev.trim()))
                .map_err(|e| e.to_string())?
            {
                PageSaveOutcome::Saved(page) => Ok((page_detail(vault, &page), Vec::new())),
                PageSaveOutcome::ConflictCopy { copy, .. } => Err(format!(
                    "revision conflict on page {:?}: the page changed; your edit was kept as page {:?}",
                    current.display_name, copy.display_name
                )),
            }
        })
        .await
    }

    #[tool(
        description = "Delete a wiki page together with its secrets and attachments. Pass expect_rev to delete only if unchanged."
    )]
    async fn page_delete(
        &self,
        Extension(parts): Extension<axum::http::request::Parts>,
        Parameters(req): Parameters<PageDeleteReq>,
    ) -> String {
        let target = req.page.clone();
        let author = req.author.clone();
        let client_id = crate::oauth::client_identity(&parts);
        self.write_with(client_id.as_str(), "page_delete", &target, author.as_deref(), |vault, _author| {
            let current = find_page(vault, &req.page)?.clone();
            if let Some(expected) = req.expect_rev.as_deref() {
                if current.content_rev() != expected.trim() {
                    return Err(format!(
                        "revision conflict on page {:?}: current rev is {} (you expected {}); nothing was deleted",
                        current.display_name,
                        current.content_rev(),
                        expected
                    ));
                }
            }
            vault.delete_page(current.id).map_err(|e| e.to_string())?;
            Ok((
                json!({ "deleted": true, "id": current.id, "title": current.display_name }),
                Vec::new(),
            ))
        })
        .await
    }

    #[tool(
        description = "Attach a photo or file to a wiki page, the same as the CLI's page attach: pictures are shrunk automatically (at most 2560 px on the long edge, aiming for under 2 MB). Give the file either as path (an absolute path on the server host) or as data_base64 with filename (up to 20 MB). Optional insert appends the Markdown reference to the page body and needs expect_rev. Returns attachment_id, the Markdown reference to insert, and the page rev. The page's attachments are listed by page_read."
    )]
    pub(crate) async fn page_attach(
        &self,
        Extension(parts): Extension<axum::http::request::Parts>,
        Parameters(req): Parameters<crate::page_attach::PageAttachReq>,
    ) -> String {
        let target = req.page.clone();
        let author = req.author.clone();
        let protected = vec![self.cfg.vault_path.clone(), self.cfg.key_file.clone()];
        let client_id = crate::oauth::client_identity(&parts);
        self.write_with(
            client_id.as_str(),
            "page_attach",
            &target,
            author.as_deref(),
            |vault, _author| {
                let current = find_page(vault, &req.page)?.clone();
                let value = crate::page_attach::attach(vault, &current, &req, &protected)?;
                Ok((value, Vec::new()))
            },
        )
        .await
    }
}

#[rmcp::tool_handler]
impl rmcp::ServerHandler for McpHandler {
    fn get_info(&self) -> rmcp::model::ServerConfig {
        let mut info = rmcp::model::ServerConfig::new(
            rmcp::model::ServerCapabilities::builder()
                .enable_tools()
                .build(),
        )
        .with_server_info(rmcp::model::Implementation::new(
            "rvaultwiki-mcp",
            env!("CARGO_PKG_VERSION"),
        ));
        if let Some(instructions) = self.instructions() {
            info = info.with_instructions(instructions);
        }
        info
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    use crate::oauth::McpClientIdentity;

    fn client() -> Extension<axum::http::request::Parts> {
        let (mut parts, _) = axum::http::Request::builder()
            .body(())
            .unwrap()
            .into_parts();
        parts
            .extensions
            .insert(McpClientIdentity("test-client".to_string()));
        Extension(parts)
    }

    use rvaultwiki_core::crypto::KdfParams;

    fn test_handler(dir: &std::path::Path) -> McpHandler {
        let vault_path = dir.join("test.vault");
        let key_path = dir.join("test.key");
        let mut vault = Vault::create_with_kdf(
            &vault_path,
            "Test Vault",
            "test-password",
            KdfParams::insecure_for_tests(),
        )
        .unwrap();
        vault.enable_outlines().unwrap();
        let key = vault.export_data_key();
        std::fs::write(&key_path, &*key).unwrap();
        drop(vault);

        let cfg = Config {
            vault_path,
            key_file: key_path,
            bind: "127.0.0.1:8791".parse().unwrap(),
            public_url: "http://127.0.0.1:8791".to_string(),
            allowed_hosts: vec!["127.0.0.1".to_string()],
            oauth_client_id: "client".to_string(),
            oauth_client_secret: "x".repeat(32),
            agent_clients: Vec::new(),
            oauth_redirect_uris: vec!["http://127.0.0.1:8787/callback".to_string()],
            operator_name: "operator".to_string(),
            operator_password_hash: "$argon2id$test".to_string(),
            oauth_db: dir.join("oauth.sqlite"),
            audit_log: None,
            author: "Grok Bot".to_string(),
            sync_read_max_age: Duration::from_secs(30),
            notify_quiet: Duration::from_secs(90),
            notify_max_hold: Duration::from_secs(600),
            notify: None,
        };
        McpHandler::new(Arc::new(cfg), Arc::new(AuditLog::new(None).unwrap()), None)
    }

    fn parse_result(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn parses_timestamps_and_status() {
        assert_eq!(parse_timestamp_ms("1970-01-01T00:00:00Z").unwrap(), 0);
        assert_eq!(parse_timestamp_ms("2026-06-11").unwrap(), 1_781_136_000_000);
        assert_eq!(parse_timestamp_ms("123456").unwrap(), 123456);
        assert_eq!(parse_status("open").unwrap(), OutlineStatus::Open);
        assert!(parse_status("nope").is_err());
    }

    #[tokio::test]
    async fn outline_and_page_tools_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let handler = test_handler(dir.path());

        let added = parse_result(
            &handler
                .outline_add(
                    client(),
                    Parameters(OutlineAddReq {
                        parent: None,
                        text: "Agent TODO".to_string(),
                        status: Some("open".to_string()),
                        links: None,
                        before: None,
                        after: None,
                        author: None,
                    }),
                )
                .await,
        );
        assert_eq!(added["ok"], true, "{added}");
        let root_id = added["data"]["node"]["id"].as_str().unwrap().to_string();
        assert_eq!(added["data"]["node"]["author"], "Grok Bot");

        let child = parse_result(
            &handler
                .outline_add(
                    client(),
                    Parameters(OutlineAddReq {
                        parent: Some(root_id.clone()),
                        text: "Task one".to_string(),
                        status: Some("open".to_string()),
                        links: Some(vec!["Docs=https://example.com".to_string()]),
                        before: None,
                        after: None,
                        author: Some("agent-comms".to_string()),
                    }),
                )
                .await,
        );
        assert_eq!(child["ok"], true, "{child}");
        assert_eq!(child["data"]["node"]["author"], "agent-comms");
        let child_id = child["data"]["node"]["id"].as_str().unwrap().to_string();
        let child_rev = child["data"]["node"]["head_rev"]
            .as_str()
            .unwrap()
            .to_string();

        let edited = parse_result(
            &handler
                .outline_edit(
                    client(),
                    Parameters(OutlineEditReq {
                        id: child_id.clone(),
                        expect_rev: child_rev.clone(),
                        text: Some("Task one updated".to_string()),
                        links: None,
                        clear_links: None,
                        author: None,
                    }),
                )
                .await,
        );
        assert_eq!(edited["ok"], true, "{edited}");
        let rev2 = edited["data"]["node"]["head_rev"]
            .as_str()
            .unwrap()
            .to_string();

        let conflict = parse_result(
            &handler
                .outline_edit(
                    client(),
                    Parameters(OutlineEditReq {
                        id: child_id.clone(),
                        expect_rev: child_rev,
                        text: Some("stale edit".to_string()),
                        links: None,
                        clear_links: None,
                        author: None,
                    }),
                )
                .await,
        );
        assert_eq!(conflict["ok"], false);
        assert!(conflict["error"]
            .as_str()
            .unwrap()
            .contains("revision conflict"));

        let status = parse_result(
            &handler
                .outline_status(
                    client(),
                    Parameters(OutlineStatusReq {
                        id: child_id.clone(),
                        status: "done".to_string(),
                        expect_rev: rev2,
                        author: None,
                    }),
                )
                .await,
        );
        assert_eq!(status["ok"], true, "{status}");

        let listed = parse_result(
            &handler
                .outline_list(Parameters(OutlineListReq {
                    outline: Some(root_id.clone()),
                    status: Some("done".to_string()),
                    include_deleted: None,
                }))
                .await,
        );
        assert_eq!(listed["ok"], true, "{listed}");
        assert_eq!(listed["data"].as_array().unwrap().len(), 1);
        assert_eq!(listed["data"][0]["text"], "Task one updated");

        let tree = parse_result(
            &handler
                .outline_read(Parameters(OutlineReadReq {
                    node: Some(root_id.clone()),
                    depth: Some(1),
                }))
                .await,
        );
        assert_eq!(tree["ok"], true, "{tree}");
        assert_eq!(
            tree["data"]["roots"][0]["children"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        let page = parse_result(
            &handler
                .page_create(
                    client(),
                    Parameters(PageCreateReq {
                        title: "Notes".to_string(),
                        body: Some("hello".to_string()),
                        author: None,
                    }),
                )
                .await,
        );
        assert_eq!(page["ok"], true, "{page}");
        let page_rev = page["data"]["rev"].as_str().unwrap().to_string();

        let edited_page = parse_result(
            &handler
                .page_edit(
                    client(),
                    Parameters(PageEditReq {
                        page: "Notes".to_string(),
                        expect_rev: page_rev,
                        body: None,
                        append: Some("world".to_string()),
                        author: None,
                    }),
                )
                .await,
        );
        assert_eq!(edited_page["ok"], true, "{edited_page}");
        assert_eq!(edited_page["data"]["body"], "hello\nworld\n");

        let read_page = parse_result(
            &handler
                .page_read(Parameters(PageReadReq {
                    page: "Notes".to_string(),
                }))
                .await,
        );
        assert_eq!(read_page["ok"], true, "{read_page}");
        assert_eq!(read_page["data"]["title"], "Notes");

        let search = parse_result(
            &handler
                .page_search(Parameters(PageSearchReq {
                    query: "hello".to_string(),
                    limit: None,
                }))
                .await,
        );
        assert_eq!(search["ok"], true, "{search}");
        assert!(!search["data"]["pages"].as_array().unwrap().is_empty());

        // MCP initialize instructions always include the short rules, then
        // the live AGENTS.md page body when present.
        let initial = rmcp::ServerHandler::get_info(&handler)
            .instructions
            .expect("built-in short rules are always present");
        assert!(initial.starts_with(&built_in_short_rules()));
        assert!(initial.contains("update every related item that same turn"));
        let rules = parse_result(
            &handler
                .page_create(
                    client(),
                    Parameters(PageCreateReq {
                        title: "AGENTS.md".to_string(),
                        body: Some("# Agent outline first\nv1".to_string()),
                        author: None,
                    }),
                )
                .await,
        );
        assert_eq!(rules["ok"], true, "{rules}");
        let v1 = format!("{}\n\n# Agent outline first\nv1", built_in_short_rules());
        assert_eq!(
            rmcp::ServerHandler::get_info(&handler)
                .instructions
                .as_deref(),
            Some(v1.as_str())
        );
        let rules_rev = rules["data"]["rev"].as_str().unwrap().to_string();
        let edited_rules = parse_result(
            &handler
                .page_edit(
                    client(),
                    Parameters(PageEditReq {
                        page: "AGENTS.md".to_string(),
                        expect_rev: rules_rev,
                        body: Some("# Agent outline first\nv2".to_string()),
                        append: None,
                        author: None,
                    }),
                )
                .await,
        );
        assert_eq!(edited_rules["ok"], true, "{edited_rules}");
        let v2 = format!("{}\n\n# Agent outline first\nv2", built_in_short_rules());
        assert_eq!(
            rmcp::ServerHandler::get_info(&handler)
                .instructions
                .as_deref(),
            Some(v2.as_str())
        );
    }

    #[tokio::test]
    async fn agent_rules_returns_page_or_built_in_rules() {
        let dir = tempfile::tempdir().unwrap();
        let handler = test_handler(dir.path());

        // Page missing -> built-in short rules, no revision.
        let missing = parse_result(&handler.agent_rules(Parameters(Empty {})).await);
        assert_eq!(missing["ok"], true, "{missing}");
        assert_eq!(missing["data"]["source"], "built_in");
        assert_eq!(missing["data"]["page"], "AGENTS.md");
        assert_eq!(missing["data"]["body"], built_in_short_rules());
        assert!(missing["data"].get("rev").is_none());

        // Page present -> live body and revision.
        let created = parse_result(
            &handler
                .page_create(
                    client(),
                    Parameters(PageCreateReq {
                        title: "AGENTS.md".to_string(),
                        body: Some("# Rules\nversion 1".to_string()),
                        author: None,
                    }),
                )
                .await,
        );
        assert_eq!(created["ok"], true, "{created}");
        let rev1 = created["data"]["rev"].as_str().unwrap().to_string();
        let present = parse_result(&handler.agent_rules(Parameters(Empty {})).await);
        assert_eq!(present["ok"], true, "{present}");
        assert_eq!(present["data"]["source"], "vault");
        assert_eq!(present["data"]["body"], "# Rules\nversion 1");
        assert_eq!(present["data"]["rev"], rev1);

        // Edits are reflected live, including the new revision.
        let edited = parse_result(
            &handler
                .page_edit(
                    client(),
                    Parameters(PageEditReq {
                        page: "AGENTS.md".to_string(),
                        expect_rev: rev1.clone(),
                        body: Some("# Rules\nversion 2".to_string()),
                        append: None,
                        author: None,
                    }),
                )
                .await,
        );
        assert_eq!(edited["ok"], true, "{edited}");
        let rev2 = edited["data"]["rev"].as_str().unwrap().to_string();
        let present2 = parse_result(&handler.agent_rules(Parameters(Empty {})).await);
        assert_eq!(present2["data"]["body"], "# Rules\nversion 2");
        assert_eq!(present2["data"]["rev"], rev2);
        assert_ne!(rev1, rev2);
    }

    #[test]
    fn write_limit_is_per_client_with_an_overall_cap() {
        let dir = tempfile::tempdir().unwrap();
        let handler = test_handler(dir.path());
        // Fixed window so the test cannot straddle a minute boundary.
        let window = 42;
        for _ in 0..WRITE_LIMIT_PER_CLIENT {
            assert!(handler.allow_write_in_window("alice", window).is_ok());
        }
        let alice = handler.allow_write_in_window("alice", window).unwrap_err();
        assert!(alice.contains("60/minute per client"), "{alice}");
        // Another client still has its own budget.
        for _ in 0..WRITE_LIMIT_PER_CLIENT {
            assert!(handler.allow_write_in_window("bob", window).is_ok());
        }
        // Remaining global budget goes to two more clients, then the overall cap stops a fifth.
        for name in ["carol", "dave"] {
            for _ in 0..WRITE_LIMIT_PER_CLIENT {
                assert!(handler.allow_write_in_window(name, window).is_ok());
            }
        }
        let global = handler.allow_write_in_window("erin", window).unwrap_err();
        assert!(global.contains("240/minute overall"), "{global}");
        // A new window resets both budgets.
        assert!(handler.allow_write_in_window("alice", window + 1).is_ok());
    }
}
