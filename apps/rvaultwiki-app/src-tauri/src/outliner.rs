//! Outline and write-only sealed secret Tauri commands.
//!
//! All outline commands accept an optional `vault_id`:
//! - `None` (or matching the primary vault's ID) targets the unlocked primary vault.
//! - `Some(vid)` targets the mounted shared vault with `shared_vault_id == vid`.
//!
//! Sealed secret commands unwrap the owner's X25519 private key in Rust (stored
//! passphrase-wrapped in the primary vault's `VaultMeta::sealed_private_key`)
//! and never send plaintext to the web view except on explicit **Show**.

use rvaultwiki_core::crypto::KdfParams;
use rvaultwiki_core::model::{
    OutlineLink, OutlineOp, OutlineRev, OutlineStatus, SealedSecretSummary, SecretKind,
};
use rvaultwiki_core::outline::{
    word_diff, OutlineArchiveResult, OutlineMutationOutcome, OutlinePruneReport, OutlineSearchHit,
    OutlineTimelineFilter, OutlineTree,
};
use rvaultwiki_core::sealed::SealedKeypair;
use rvaultwiki_core::sync::{self, SyncClient};
use rvaultwiki_core::Vault;
use serde::Serialize;
use tauri::{AppHandle, State};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{friendly, put_secret_on_clipboard, require_secret_access, AppState, CmdResult};

/// Summary of one root outline page inside a vault.
#[derive(Debug, Clone, Serialize)]
pub struct OutlineSummary {
    pub id: String,
    pub title: String,
    pub created_at: i64,
    pub node_count: usize,
    pub modified_at: i64,
    pub pending_sealed_secrets: usize,
    /// Latest change made by the local user, on any device.
    pub latest_local_change_at: Option<i64>,
    /// Latest change made by a different author: an agent or another person.
    pub latest_other_change_at: Option<i64>,
    /// Author of that latest change by someone else.
    pub latest_other_author: Option<String>,
    /// Author name this device writes as in this vault.
    pub local_author: Option<String>,
    /// Wiki page that files dropped on this outline go to, stored as a
    /// page:<uuid> link on the outline's root node so it syncs with the vault.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_id: Option<String>,
}

/// Prefix of the root-node link that remembers an outline's wiki page by ID.
pub const OUTLINE_PAGE_LINK_PREFIX: &str = "page:";
/// Label of that link, as shown by the command line tools.
pub const OUTLINE_PAGE_LINK_LABEL: &str = "Wiki page";

/// The wiki page ID remembered on an outline's root node, if any.
pub fn outline_page_id(links: &[OutlineLink]) -> Option<Uuid> {
    links.iter().find_map(|l| {
        l.target
            .strip_prefix(OUTLINE_PAGE_LINK_PREFIX)
            .and_then(|s| Uuid::parse_str(s.trim()).ok())
    })
}

/// Root-node links with the remembered wiki page replaced by page_id.
/// Other links are kept in order.
pub fn with_outline_page_link(links: &[OutlineLink], page_id: Uuid) -> Vec<OutlineLink> {
    let mut out: Vec<OutlineLink> = links
        .iter()
        .filter(|l| {
            !l.target
                .strip_prefix(OUTLINE_PAGE_LINK_PREFIX)
                .is_some_and(|s| Uuid::parse_str(s.trim()).is_ok())
        })
        .cloned()
        .collect();
    out.push(OutlineLink {
        label: OUTLINE_PAGE_LINK_LABEL.to_string(),
        target: format!("{OUTLINE_PAGE_LINK_PREFIX}{page_id}"),
    });
    out
}

/// Only the author matters: the local user editing on another device is still the local user.
fn is_other_author(author: &str, local_author: &str) -> bool {
    let author = author.trim();
    !author.is_empty() && author.to_lowercase() != local_author.trim().to_lowercase()
}

pub fn summaries_for_vault(v: &Vault) -> Vec<OutlineSummary> {
    let local_author = v.outline_author();
    let secrets = v.list_sealed_secrets(None).unwrap_or_default();
    let mut roots = v.outline_roots(false);
    roots.sort_by_key(|a| std::cmp::Reverse(a.modified_at));
    roots
        .into_iter()
        .map(|root| {
            let mut count = 0usize;
            let mut latest = root.modified_at;
            for n in v.outline_nodes() {
                if !n.deleted && n.outline_id == root.id {
                    count += 1;
                    if n.modified_at > latest {
                        latest = n.modified_at;
                    }
                }
            }
            let pending = secrets.iter().filter(|s| s.outline_id == root.id).count();
            let mut latest_local: Option<i64> = None;
            let mut latest_other: Option<i64> = None;
            let mut latest_other_author: Option<String> = None;
            for n in v.outline_nodes() {
                if n.outline_id != root.id {
                    continue;
                }
                let other_author = is_other_author(&n.modified_by, &local_author);
                if other_author {
                    if latest_other.is_none_or(|t| n.modified_at > t) {
                        latest_other = Some(n.modified_at);
                        latest_other_author = Some(n.modified_by.clone());
                    }
                } else if latest_local.is_none_or(|t| n.modified_at > t) {
                    latest_local = Some(n.modified_at);
                }
            }
            OutlineSummary {
                id: root.id.clone(),
                created_at: root.created_at,
                title: root.text.clone(),
                node_count: count,
                modified_at: latest,
                pending_sealed_secrets: pending,
                latest_local_change_at: latest_local,
                latest_other_change_at: latest_other,
                latest_other_author,
                local_author: Some(local_author.clone()),
                page_id: outline_page_id(&root.links).map(|id| id.to_string()),
            }
        })
        .collect()
}

/// Execute a closure against either the primary vault or a mounted shared vault.
async fn with_target_vault<T>(
    state: &AppState,
    vault_id: Option<&str>,
    f: impl FnOnce(&mut Vault) -> CmdResult<T>,
) -> CmdResult<T> {
    state.touch();
    let target_is_primary = match vault_id {
        None => true,
        Some(vid) => {
            let guard = state.vault.lock().await;
            let primary = guard.as_ref().ok_or("Vault is locked")?;
            primary.vault_id() == vid
        }
    };
    if target_is_primary {
        let mut guard = state.vault.lock().await;
        let v = guard.as_mut().ok_or("Vault is locked")?;
        return f(v);
    }
    let vid = vault_id.unwrap();
    let mut map = state.mounted_vaults.lock().await;
    let st = map
        .get_mut(vid)
        .ok_or_else(|| "Mounted vault not found".to_string())?;
    let v = st.vault.as_mut().ok_or_else(|| {
        st.error
            .clone()
            .unwrap_or_else(|| "Mounted vault is not open".into())
    })?;
    f(v)
}

#[tauri::command]
pub async fn list_outlines(
    state: State<'_, AppState>,
    vault_id: Option<String>,
) -> CmdResult<Vec<OutlineSummary>> {
    with_target_vault(&state, vault_id.as_deref(), |v| Ok(summaries_for_vault(v))).await
}

#[tauri::command]
pub async fn get_outline_tree(
    state: State<'_, AppState>,
    vault_id: Option<String>,
    outline_id: Option<String>,
    include_deleted: Option<bool>,
) -> CmdResult<OutlineTree> {
    with_target_vault(&state, vault_id.as_deref(), |v| {
        Ok(v.outline_tree(outline_id.as_deref(), include_deleted.unwrap_or(false)))
    })
    .await
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn add_outline_node(
    state: State<'_, AppState>,
    vault_id: Option<String>,
    parent_id: Option<String>,
    text: String,
    status: Option<OutlineStatus>,
    author: Option<String>,
    links: Option<Vec<OutlineLink>>,
    before_id: Option<String>,
    after_id: Option<String>,
) -> CmdResult<OutlineMutationOutcome> {
    with_target_vault(&state, vault_id.as_deref(), |v| {
        let who = author.unwrap_or_else(|| v.outline_author());
        v.add_outline_node(
            parent_id.as_deref(),
            &text,
            status.unwrap_or(OutlineStatus::Open),
            &who,
            links.unwrap_or_default(),
            before_id.as_deref(),
            after_id.as_deref(),
        )
        .map_err(friendly)
    })
    .await
}

/// Mark an outline as being edited on this device (or refresh that marker).
/// Writes only this device's editing marker: no outline revision, no change dots.
#[tauri::command]
pub async fn set_outline_editing(
    state: State<'_, AppState>,
    vault_id: Option<String>,
    outline_id: String,
) -> CmdResult<rvaultwiki_core::OutlineEditingMarker> {
    with_target_vault(&state, vault_id.as_deref(), |v| {
        v.set_outline_editing(&outline_id, None).map_err(friendly)
    })
    .await
}

/// Clear this device's editing marker for an outline. Returns true if a marker was cleared.
#[tauri::command]
pub async fn clear_outline_editing(
    state: State<'_, AppState>,
    vault_id: Option<String>,
    outline_id: String,
) -> CmdResult<bool> {
    with_target_vault(&state, vault_id.as_deref(), |v| {
        v.clear_outline_editing(&outline_id).map_err(friendly)
    })
    .await
}

#[tauri::command]
pub async fn edit_outline_node(
    state: State<'_, AppState>,
    vault_id: Option<String>,
    id: String,
    text: String,
    author: Option<String>,
    expect_rev: Option<String>,
    links: Option<Vec<OutlineLink>>,
) -> CmdResult<OutlineMutationOutcome> {
    with_target_vault(&state, vault_id.as_deref(), |v| {
        let who = author.unwrap_or_else(|| v.outline_author());
        match links {
            // Saving text together with the item's links, e.g. @ tag links.
            Some(links) => v
                .set_outline_links(&id, Some(&text), links, &who, expect_rev.as_deref())
                .map_err(friendly),
            None => v
                .edit_outline_node(&id, &text, &who, expect_rev.as_deref())
                .map_err(friendly),
        }
    })
    .await
}

/// Add a dropped file to an item without changing its text or existing links.
#[tauri::command]
pub async fn add_outline_attachment_link(
    state: State<'_, AppState>,
    vault_id: Option<String>,
    outline_id: String,
    id: String,
    link: OutlineLink,
) -> CmdResult<OutlineMutationOutcome> {
    with_target_vault(&state, vault_id.as_deref(), |v| {
        let unavailable = || "This outline item is no longer available.".to_string();
        let current = v.outline_node(&id).ok_or_else(unavailable)?;
        if current.outline_id != outline_id {
            return Err(unavailable());
        }
        let mut cursor = Some(id.as_str());
        let mut seen = std::collections::HashSet::new();
        while let Some(node_id) = cursor {
            if !seen.insert(node_id) {
                return Err(unavailable());
            }
            let node = v.outline_node(node_id).ok_or_else(unavailable)?;
            if node.deleted {
                return Err(unavailable());
            }
            cursor = node.parent_id.as_deref();
        }
        let attachment = link
            .target
            .strip_prefix("attachment:")
            .and_then(|s| Uuid::parse_str(s).ok());
        let web_link = link.target.starts_with("https://") || link.target.starts_with("http://");
        if !web_link && !attachment.is_some_and(|attachment| v.attachment(attachment).is_some()) {
            return Err("Attachment not found".to_string());
        }
        let mut links = current.links.clone();
        links.push(link);
        let who = v.outline_author();
        v.set_outline_links(&id, None, links, &who, None)
            .map_err(friendly)
    })
    .await
}

/// Remember which wiki page files dropped on an outline go to, by page ID.
/// Stored as a link on the outline's root node, so it syncs with the vault and
/// survives renaming the outline or the page. Does not rename anything.
#[tauri::command]
pub async fn set_outline_page(
    state: State<'_, AppState>,
    vault_id: Option<String>,
    outline_id: String,
    page_id: String,
) -> CmdResult<OutlineMutationOutcome> {
    with_target_vault(&state, vault_id.as_deref(), |v| {
        let unavailable = || "This outline is no longer available.".to_string();
        let root = v.outline_node(&outline_id).ok_or_else(unavailable)?.clone();
        if !root.is_root() || root.deleted {
            return Err(unavailable());
        }
        let page_id = Uuid::parse_str(page_id.trim()).map_err(|_| "Page not found".to_string())?;
        if !v.page(page_id).is_some_and(|p| !p.deleted) {
            return Err("Page not found".to_string());
        }
        if outline_page_id(&root.links) == Some(page_id) {
            return Ok(OutlineMutationOutcome::NoOp { node: root });
        }
        let links = with_outline_page_link(&root.links, page_id);
        let who = v.outline_author();
        v.set_outline_links(&root.id, None, links, &who, None)
            .map_err(friendly)
    })
    .await
}

#[tauri::command]
pub async fn set_outline_status(
    state: State<'_, AppState>,
    vault_id: Option<String>,
    id: String,
    status: OutlineStatus,
    author: Option<String>,
    expect_rev: Option<String>,
) -> CmdResult<OutlineMutationOutcome> {
    with_target_vault(&state, vault_id.as_deref(), |v| {
        let who = author.unwrap_or_else(|| v.outline_author());
        v.set_outline_status(&id, status, &who, expect_rev.as_deref())
            .map_err(friendly)
    })
    .await
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn move_outline_node(
    state: State<'_, AppState>,
    vault_id: Option<String>,
    id: String,
    new_parent_id: String,
    before_id: Option<String>,
    after_id: Option<String>,
    author: Option<String>,
    expect_rev: Option<String>,
) -> CmdResult<OutlineMutationOutcome> {
    with_target_vault(&state, vault_id.as_deref(), |v| {
        let who = author.unwrap_or_else(|| v.outline_author());
        v.move_outline_node(
            &id,
            &new_parent_id,
            before_id.as_deref(),
            after_id.as_deref(),
            &who,
            expect_rev.as_deref(),
        )
        .map_err(friendly)
    })
    .await
}

#[tauri::command]
pub async fn delete_outline_node(
    state: State<'_, AppState>,
    vault_id: Option<String>,
    id: String,
    author: Option<String>,
) -> CmdResult<OutlineMutationOutcome> {
    with_target_vault(&state, vault_id.as_deref(), |v| {
        let who = author.unwrap_or_else(|| v.outline_author());
        v.delete_outline_node(&id, &who).map_err(friendly)
    })
    .await
}

#[tauri::command]
pub async fn restore_outline_node(
    state: State<'_, AppState>,
    vault_id: Option<String>,
    id: String,
    restore_text: Option<String>,
    author: Option<String>,
) -> CmdResult<OutlineMutationOutcome> {
    with_target_vault(&state, vault_id.as_deref(), |v| {
        let who_owned = author.unwrap_or_else(|| v.outline_author());
        let who = who_owned.as_str();
        if let Some(ref text) = restore_text {
            // If deleted, undelete first, then apply the restored text as a new revision.
            if v.outline_node(&id).map(|n| n.deleted).unwrap_or(false) {
                let _ = v.restore_outline_node(&id, who).map_err(friendly)?;
            }
            v.edit_outline_node(&id, text, who, None).map_err(friendly)
        } else {
            v.restore_outline_node(&id, who).map_err(friendly)
        }
    })
    .await
}

#[tauri::command]
pub async fn archive_outline_branch(
    state: State<'_, AppState>,
    vault_id: Option<String>,
    node_id: String,
    page_name: Option<String>,
    author: Option<String>,
) -> CmdResult<OutlineArchiveResult> {
    with_target_vault(&state, vault_id.as_deref(), |v| {
        let who = author.unwrap_or_else(|| v.outline_author());
        v.archive_outline_branch(&node_id, page_name.as_deref(), &who)
            .map_err(friendly)
    })
    .await
}

#[derive(Debug, Clone, Serialize)]
pub struct TimelineEntryView {
    pub rev: OutlineRev,
    pub node_text: Option<String>,
    pub diff: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TimelinePageView {
    pub entries: Vec<TimelineEntryView>,
    pub has_more: bool,
    pub authors: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn get_outline_timeline(
    state: State<'_, AppState>,
    vault_id: Option<String>,
    outline_id: Option<String>,
    node_id: Option<String>,
    author: Option<String>,
    since_ms: Option<i64>,
    conflicts_only: Option<bool>,
    limit: Option<usize>,
    offset: Option<usize>,
) -> CmdResult<TimelinePageView> {
    with_target_vault(&state, vault_id.as_deref(), |v| {
        let page_limit = limit.unwrap_or(50).clamp(1, 200);
        let page_offset = offset.unwrap_or(0);
        // Fetch one extra item to determine has_more without scanning twice.
        let filter = OutlineTimelineFilter {
            node_id,
            outline_id: outline_id.clone(),
            author,
            since: since_ms,
            conflicts_only: conflicts_only.unwrap_or(false),
            limit: Some(page_limit + 1),
            offset: page_offset,
        };
        let mut revs = v.outline_timeline(&filter).map_err(friendly)?;
        let has_more = revs.len() > page_limit;
        if has_more {
            revs.truncate(page_limit);
        }

        // Collect known authors for this outline so the UI filter dropdown works.
        let mut authors_set: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for n in v.outline_nodes() {
            if outline_id.as_deref().is_none_or(|oid| n.outline_id == oid)
                && !n.modified_by.is_empty()
            {
                authors_set.insert(n.modified_by.clone());
            }
        }
        for r in &revs {
            if !r.author.is_empty() {
                authors_set.insert(r.author.clone());
            }
        }

        let entries = revs
            .into_iter()
            .map(|rev| {
                let node_text = v.outline_node(&rev.node_id).map(|n| n.text.clone());
                let diff = match (&rev.prev_text, &rev.new_text) {
                    (Some(prev), Some(next))
                        if matches!(rev.op, OutlineOp::Edit | OutlineOp::Conflict) =>
                    {
                        Some(word_diff(prev, next))
                    }
                    _ => None,
                };
                TimelineEntryView {
                    rev,
                    node_text,
                    diff,
                }
            })
            .collect();

        Ok(TimelinePageView {
            entries,
            has_more,
            authors: authors_set.into_iter().collect(),
        })
    })
    .await
}

#[tauri::command]
pub async fn prune_outline_revisions(
    state: State<'_, AppState>,
    vault_id: Option<String>,
    before_ms: Option<i64>,
    keep_per_node: Option<usize>,
    apply: Option<bool>,
) -> CmdResult<OutlinePruneReport> {
    with_target_vault(&state, vault_id.as_deref(), |v| {
        v.prune_outline_revisions(before_ms, keep_per_node, apply.unwrap_or(false))
            .map_err(friendly)
    })
    .await
}

#[tauri::command]
pub async fn search_outline(
    state: State<'_, AppState>,
    vault_id: Option<String>,
    query: String,
    limit: Option<usize>,
) -> CmdResult<Vec<OutlineSearchHit>> {
    with_target_vault(&state, vault_id.as_deref(), |v| {
        Ok(v.search_outline(&query, limit.unwrap_or(50).min(200)))
    })
    .await
}

// ------------------------------------------------------------------ sealed secrets

#[derive(Debug, Clone, Serialize)]
pub struct SealedKeyStatus {
    pub has_private_key: bool,
    pub key_id: Option<String>,
    pub public_key: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SealedSecretItem {
    #[serde(flatten)]
    pub summary: SealedSecretSummary,
    pub vault_id: String,
    pub vault_name: String,
    pub node_text: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UnsealedSecretView {
    pub id: String,
    pub label: String,
    pub kind: SecretKind,
    pub value: String,
    pub username: Option<String>,
    pub url: Option<String>,
    pub notes: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct MoveSealedSecretResult {
    pub target_page_id: Uuid,
    pub target_page_name: String,
    pub secret_id: Uuid,
    pub already_moved: bool,
}

#[tauri::command]
pub async fn sealed_secret_key_status(state: State<'_, AppState>) -> CmdResult<SealedKeyStatus> {
    state.touch();
    let guard = state.vault.lock().await;
    let primary = guard.as_ref().ok_or("Vault is locked")?;
    match primary.sealed_private_key() {
        Some(w) => Ok(SealedKeyStatus {
            has_private_key: true,
            key_id: Some(w.key_id.clone()),
            public_key: Some(w.public_key.clone()),
        }),
        None => Ok(SealedKeyStatus {
            has_private_key: false,
            key_id: None,
            public_key: None,
        }),
    }
}

#[tauri::command]
pub async fn init_sealed_secret_key(
    state: State<'_, AppState>,
    passphrase: String,
    publish_to_vault_id: Option<String>,
) -> CmdResult<SealedKeyStatus> {
    state.touch();
    let passphrase = Zeroizing::new(passphrase);
    if passphrase.is_empty() {
        return Err("Enter your passphrase to wrap the sealed secret keypair.".into());
    }

    // Lock order: primary first, then mounted_vaults.
    let (pub_meta, status) = {
        let mut guard = state.vault.lock().await;
        let primary = guard.as_mut().ok_or("Vault is locked")?;
        if let Some(existing) = primary.sealed_private_key().cloned() {
            // Verify the passphrase can unwrap the existing key and cache it.
            let kp = SealedKeypair::unwrap(&existing, &passphrase).map_err(friendly)?;
            let pub_meta = kp.to_meta();
            if let Ok(mut cache) = state.sealed_keypair.lock() {
                *cache = Some(kp);
            }
            (
                pub_meta,
                SealedKeyStatus {
                    has_private_key: true,
                    key_id: Some(existing.key_id),
                    public_key: Some(existing.public_key),
                },
            )
        } else {
            let kp = SealedKeypair::generate();
            let wrapped = kp
                .wrap(&passphrase, KdfParams::recommended())
                .map_err(friendly)?;
            let pub_meta = kp.to_meta();
            primary
                .set_sealed_private_key(Some(wrapped))
                .map_err(friendly)?;
            if let Ok(mut cache) = state.sealed_keypair.lock() {
                *cache = Some(kp);
            }
            (
                pub_meta.clone(),
                SealedKeyStatus {
                    has_private_key: true,
                    key_id: Some(pub_meta.key_id),
                    public_key: Some(pub_meta.public_key),
                },
            )
        }
    };

    if let Some(target_vid) = publish_to_vault_id {
        let mut map = state.mounted_vaults.lock().await;
        if let Some(st) = map.get_mut(&target_vid) {
            if let Some(v) = st.vault.as_mut() {
                v.set_sealed_secret_public_key(pub_meta).map_err(friendly)?;
            }
        }
    }

    Ok(status)
}

#[tauri::command]
pub async fn publish_sealed_secret_key(
    state: State<'_, AppState>,
    target_vault_id: String,
) -> CmdResult<SealedKeyStatus> {
    state.touch();
    let pub_meta = {
        let guard = state.vault.lock().await;
        let primary = guard.as_ref().ok_or("Vault is locked")?;
        let wrapped = primary
            .sealed_private_key()
            .ok_or("Initialize your sealed secret keypair first in Settings.")?;
        rvaultwiki_core::model::SealedSecretKeyMeta {
            public_key: wrapped.public_key.clone(),
            key_id: wrapped.key_id.clone(),
            version: wrapped.version,
        }
    };
    let status = SealedKeyStatus {
        has_private_key: true,
        key_id: Some(pub_meta.key_id.clone()),
        public_key: Some(pub_meta.public_key.clone()),
    };
    let mut map = state.mounted_vaults.lock().await;
    let st = map
        .get_mut(&target_vault_id)
        .ok_or("Mounted vault not found")?;
    let v = st.vault.as_mut().ok_or_else(|| {
        st.error
            .clone()
            .unwrap_or_else(|| "Mounted vault is not open".into())
    })?;
    v.set_sealed_secret_public_key(pub_meta).map_err(friendly)?;
    Ok(status)
}

#[tauri::command]
pub async fn list_sealed_secrets(
    state: State<'_, AppState>,
    vault_id: Option<String>,
    node_id: Option<String>,
) -> CmdResult<Vec<SealedSecretItem>> {
    state.touch();
    if let Some(vid) = vault_id {
        return with_target_vault(&state, Some(&vid), |v| {
            let vname = v.meta().vault_name.clone();
            let list = v
                .list_sealed_secrets(node_id.as_deref())
                .map_err(friendly)?;
            Ok(list
                .into_iter()
                .map(|summary| {
                    let node_text = v.outline_node(&summary.node_id).map(|n| n.text.clone());
                    SealedSecretItem {
                        summary,
                        vault_id: v.vault_id().to_string(),
                        vault_name: vname.clone(),
                        node_text,
                    }
                })
                .collect())
        })
        .await;
    }

    // List across primary + all open mounted vaults (lock order: primary first, then mounted).
    let mut items = Vec::new();
    {
        let guard = state.vault.lock().await;
        let primary = guard.as_ref().ok_or("Vault is locked")?;
        let vname = primary.meta().vault_name.clone();
        if let Ok(list) = primary.list_sealed_secrets(node_id.as_deref()) {
            for summary in list {
                let node_text = primary
                    .outline_node(&summary.node_id)
                    .map(|n| n.text.clone());
                items.push(SealedSecretItem {
                    summary,
                    vault_id: primary.vault_id().to_string(),
                    vault_name: vname.clone(),
                    node_text,
                });
            }
        }
    }
    {
        let map = state.mounted_vaults.lock().await;
        for st in map.values() {
            if let Some(v) = st.vault.as_ref() {
                if let Ok(list) = v.list_sealed_secrets(node_id.as_deref()) {
                    for summary in list {
                        let node_text = v.outline_node(&summary.node_id).map(|n| n.text.clone());
                        items.push(SealedSecretItem {
                            summary,
                            vault_id: v.vault_id().to_string(),
                            vault_name: st.mount.display_name.clone(),
                            node_text,
                        });
                    }
                }
            }
        }
    }
    items.sort_by_key(|a| std::cmp::Reverse(a.summary.created_at));
    Ok(items)
}

/// Ensure the owner's X25519 keypair is unwrapped in memory (unwrapping with
/// `passphrase` if provided, or failing with `SEALED_KEY_LOCKED` so the UI
/// prompts for the passphrase).
async fn ensure_unwrapped_keypair(state: &AppState, passphrase: Option<&str>) -> CmdResult<()> {
    if state
        .sealed_keypair
        .lock()
        .map(|g| g.is_some())
        .unwrap_or(false)
    {
        return Ok(());
    }
    let wrapped = {
        let guard = state.vault.lock().await;
        let primary = guard.as_ref().ok_or("Vault is locked")?;
        primary
            .sealed_private_key()
            .cloned()
            .ok_or("No sealed secret private key is stored in your primary vault.")?
    };
    let Some(pw) = passphrase.filter(|p| !p.is_empty()) else {
        return Err("SEALED_KEY_LOCKED".into());
    };
    let kp = SealedKeypair::unwrap(&wrapped, pw).map_err(|_| {
        "Could not unlock your sealed secret key — check the passphrase and try again.".to_string()
    })?;
    if let Ok(mut cache) = state.sealed_keypair.lock() {
        *cache = Some(kp);
    }
    Ok(())
}

fn secret_auth_uuid(secret_id: &str) -> Uuid {
    // Derive a stable UUID from the ssec_<uuid> string for SecretAuth permits.
    let stripped = secret_id.strip_prefix("ssec_").unwrap_or(secret_id);
    Uuid::parse_str(stripped).unwrap_or_else(|_| Uuid::nil())
}

#[tauri::command]
pub async fn reveal_sealed_secret(
    app: AppHandle,
    state: State<'_, AppState>,
    vault_id: Option<String>,
    secret_id: String,
    passphrase: Option<String>,
) -> CmdResult<UnsealedSecretView> {
    let pw = passphrase.map(Zeroizing::new);
    if pw.as_deref().map(|s| s.is_empty()).unwrap_or(true) {
        require_secret_access(&app, &state, secret_auth_uuid(&secret_id)).await?;
    }
    ensure_unwrapped_keypair(&state, pw.as_deref().map(|s| s.as_str())).await?;

    with_target_vault(&state, vault_id.as_deref(), |v| {
        let kp_guard = state
            .sealed_keypair
            .lock()
            .map_err(|_| "Sealed key lock poisoned".to_string())?;
        let kp = kp_guard
            .as_ref()
            .ok_or_else(|| "SEALED_KEY_LOCKED".to_string())?;
        let (rec, payload) = v.unseal_sealed_secret(&secret_id, kp).map_err(friendly)?;
        Ok(UnsealedSecretView {
            id: rec.id,
            label: rec.label,
            kind: payload.kind,
            value: payload.value.to_string(),
            username: payload.username.clone(),
            url: payload.url.clone(),
            notes: payload.notes.clone(),
        })
    })
    .await
}

#[tauri::command]
pub async fn copy_sealed_secret(
    app: AppHandle,
    state: State<'_, AppState>,
    vault_id: Option<String>,
    secret_id: String,
    passphrase: Option<String>,
    clear_after_secs: Option<u64>,
) -> CmdResult<()> {
    let pw = passphrase.map(Zeroizing::new);
    if pw.as_deref().map(|s| s.is_empty()).unwrap_or(true) {
        require_secret_access(&app, &state, secret_auth_uuid(&secret_id)).await?;
    }
    ensure_unwrapped_keypair(&state, pw.as_deref().map(|s| s.as_str())).await?;

    let value = with_target_vault(&state, vault_id.as_deref(), |v| {
        let kp_guard = state
            .sealed_keypair
            .lock()
            .map_err(|_| "Sealed key lock poisoned".to_string())?;
        let kp = kp_guard
            .as_ref()
            .ok_or_else(|| "SEALED_KEY_LOCKED".to_string())?;
        let (_rec, payload) = v.unseal_sealed_secret(&secret_id, kp).map_err(friendly)?;
        Ok(payload.value.clone())
    })
    .await?;

    put_secret_on_clipboard(&app, &state, value, clear_after_secs)
}

/// Delete a pending sealed secret (owner only). Writes a tombstone, so the
/// deletion syncs and a stale offline copy cannot bring the secret back.
#[tauri::command]
pub async fn delete_sealed_secret(
    state: State<'_, AppState>,
    vault_id: Option<String>,
    secret_id: String,
    author: Option<String>,
) -> CmdResult<()> {
    state.touch();
    let target_is_primary = match vault_id.as_deref() {
        None => true,
        Some(vid) => {
            let guard = state.vault.lock().await;
            guard.as_ref().map(|v| v.vault_id() == vid).unwrap_or(false)
        }
    };
    let role = if target_is_primary {
        let guard = state.vault.lock().await;
        guard
            .as_ref()
            .and_then(|v| v.membership().ok())
            .and_then(|m| m.role)
    } else {
        let map = state.mounted_vaults.lock().await;
        vault_id
            .as_deref()
            .and_then(|vid| map.get(vid))
            .and_then(|st| st.vault.as_ref())
            .and_then(|v| v.membership().ok())
            .and_then(|m| m.role)
    };
    if role.map(|r| r.as_str()) == Some("member") {
        return Err("Only the vault owner can delete sealed secrets.".into());
    }
    let who = author.unwrap_or_else(|| "Owner".to_string());
    with_target_vault(&state, vault_id.as_deref(), |v| {
        v.consume_sealed_secret(&secret_id, &who).map_err(friendly)
    })
    .await
}

#[tauri::command]
pub async fn move_sealed_secret_to_primary(
    app: AppHandle,
    state: State<'_, AppState>,
    vault_id: Option<String>,
    secret_id: String,
    target_page_name: Option<String>,
    passphrase: Option<String>,
    author: Option<String>,
) -> CmdResult<MoveSealedSecretResult> {
    let pw = passphrase.map(Zeroizing::new);
    if pw.as_deref().map(|s| s.is_empty()).unwrap_or(true) {
        require_secret_access(&app, &state, secret_auth_uuid(&secret_id)).await?;
    }
    ensure_unwrapped_keypair(&state, pw.as_deref().map(|s| s.as_str())).await?;

    // 1. Unseal from source vault.
    let (rec, payload) = with_target_vault(&state, vault_id.as_deref(), |v| {
        let kp_guard = state
            .sealed_keypair
            .lock()
            .map_err(|_| "Sealed key lock poisoned".to_string())?;
        let kp = kp_guard
            .as_ref()
            .ok_or_else(|| "SEALED_KEY_LOCKED".to_string())?;
        v.unseal_sealed_secret(&secret_id, kp).map_err(friendly)
    })
    .await?;

    let page_name = target_page_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Collected secrets")
        .to_string();
    let idempotency_tag = format!("[sealed:{secret_id}]");

    // 2. Save in primary vault (idempotent if already moved in a previous interrupted attempt).
    let (target_page_id, created_secret_id, already_moved, sync_cfg) = {
        let mut guard = state.vault.lock().await;
        let primary = guard.as_mut().ok_or("Vault is locked")?;
        let page_id = if let Some(p) = primary.page_by_name(&page_name) {
            p.id
        } else {
            primary
                .create_page(
                    &page_name,
                    "# Collected secrets\n\nSecrets collected from shared coordination outlines.\n",
                )
                .map_err(friendly)?
                .id
        };

        let existing = primary
            .secrets_for(page_id)
            .into_iter()
            .find(|s| s.notes.contains(&idempotency_tag))
            .map(|s| s.id);

        let (sid, already) = if let Some(eid) = existing {
            (eid, true)
        } else {
            let notes = if payload.notes.trim().is_empty() {
                format!("Collected from {} {idempotency_tag}", rec.author)
            } else {
                format!(
                    "{}\nCollected from {} {idempotency_tag}",
                    payload.notes.trim(),
                    rec.author
                )
            };
            let s = primary
                .add_secret_full(
                    page_id,
                    &rec.label,
                    payload.kind,
                    &payload.value,
                    &notes,
                    payload.username.as_deref(),
                    payload.url.as_deref(),
                )
                .map_err(friendly)?;
            (s.id, false)
        };
        let cfg = primary.sync_config().ok().flatten();
        (page_id, sid, already, cfg)
    };

    // Best-effort sync of primary vault before consuming source sealed secret.
    if let Some(cfg) = sync_cfg {
        if let Ok(client) = SyncClient::from_config(&cfg) {
            let mut guard = state.vault.lock().await;
            if let Some(primary) = guard.as_mut() {
                let _ = sync::sync_vault(primary, &client).await;
            }
        }
    }

    // 3. Consume (tombstone) the sealed secret in the source vault.
    let who = author.as_deref().unwrap_or("Owner");
    with_target_vault(&state, vault_id.as_deref(), |v| {
        v.consume_sealed_secret(&secret_id, who).map_err(friendly)
    })
    .await?;

    Ok(MoveSealedSecretResult {
        target_page_id,
        target_page_name: page_name,
        secret_id: created_secret_id,
        already_moved,
    })
}

#[cfg(test)]
mod changed_author_tests {
    use super::*;

    #[test]
    fn only_a_different_author_marks_an_outline_as_changed() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::create(dir.path().join("demo.vault"), "Demo", "pw-12345678").unwrap();
        v.enable_outlines().unwrap();
        v.add_outline_node(
            None,
            "Demo outline",
            OutlineStatus::Open,
            "Owner",
            vec![],
            None,
            None,
        )
        .unwrap();
        let mine = summaries_for_vault(&v);
        assert_eq!(mine[0].latest_other_change_at, None);

        v.add_outline_node(
            Some(&mine[0].id),
            "Agent note",
            OutlineStatus::Open,
            "Agent A",
            vec![],
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            summaries_for_vault(&v)[0].latest_other_author.as_deref(),
            Some("Agent A")
        );

        v.set_membership(&rvaultwiki_core::membership::Membership {
            role: Some(rvaultwiki_core::membership::SyncRole::Member),
            ..Default::default()
        })
        .unwrap();
        v.set_member_label("Alex").unwrap();
        assert_eq!(v.outline_author(), "Alex");
        assert!(!is_other_author("alex", &v.outline_author()));
        assert!(is_other_author("Owner", &v.outline_author()));
    }
}

#[cfg(test)]
mod outline_page_link_tests {
    use super::*;

    fn link(label: &str, target: &str) -> OutlineLink {
        OutlineLink {
            label: label.into(),
            target: target.into(),
        }
    }

    #[test]
    fn reads_the_remembered_page() {
        let id = Uuid::new_v4();
        assert_eq!(outline_page_id(&[]), None);
        assert_eq!(
            outline_page_id(&[link("Docs", "https://example.com")]),
            None
        );
        assert_eq!(outline_page_id(&[link("x", "page:not-a-uuid")]), None);
        assert_eq!(
            outline_page_id(&[
                link("Docs", "Design"),
                link("Wiki page", &format!("page:{id}"))
            ]),
            Some(id)
        );
    }

    #[test]
    fn replaces_only_the_page_link() {
        let old = Uuid::new_v4();
        let new = Uuid::new_v4();
        let links = vec![
            link("Docs", "https://example.com"),
            link("Wiki page", &format!("page:{old}")),
            link("Spec", "Design Notes"),
        ];
        let out = with_outline_page_link(&links, new);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0], links[0]);
        assert_eq!(out[1], links[2]);
        assert_eq!(outline_page_id(&out), Some(new));
        assert_eq!(out[2].target, format!("page:{new}"));
    }
}
