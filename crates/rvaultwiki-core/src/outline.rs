//! Encrypted outline helpers: fractional lexicographic order keys,
//! cycle/orphan-safe tree building, STE-inspired concision warnings,
//! compact word-diff formatting, and operation types.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::model::{OutlineNode, OutlineRev, OutlineStatus, Page};

/// 62-character ASCII alphabet in strict byte order (`0-9`, `A-Z`, `a-z`).
const ALPHABET: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
const MID_IDX: usize = 31; // 'V'
const MAX_IDX: usize = 61; // 'z'

fn digit_of(b: u8) -> usize {
    match b {
        b'0'..=b'9' => (b - b'0') as usize,
        b'A'..=b'Z' => (b - b'A') as usize + 10,
        b'a'..=b'z' => (b - b'a') as usize + 36,
        _ if b < b'0' => 0,
        _ => MAX_IDX,
    }
}

/// Generate a fractional lexicographic order key strictly between `prev` and
/// `next` (compared byte-by-byte).
///
/// Generated keys never end with `'0'`, ensuring there is always space to
/// prepend or bisect without rewriting neighbour nodes.
pub fn order_key_between(prev: Option<&str>, next: Option<&str>) -> String {
    match (prev.filter(|s| !s.is_empty()), next.filter(|s| !s.is_empty())) {
        (None, None) => (ALPHABET[MID_IDX] as char).to_string(),
        (Some(a), None) => key_after(a),
        (None, Some(b)) => key_before(b),
        (Some(a), Some(b)) => {
            if a.as_bytes() >= b.as_bytes() {
                return key_after(a);
            }
            key_between(a.as_bytes(), b.as_bytes())
        }
    }
}

fn key_after(a: &str) -> String {
    let bytes = a.as_bytes();
    let last = digit_of(*bytes.last().unwrap_or(&ALPHABET[MID_IDX]));
    if last < MAX_IDX {
        let mut out = String::with_capacity(bytes.len());
        out.push_str(&a[..a.len() - 1]);
        out.push(ALPHABET[last + 1] as char);
        out
    } else {
        let mut out = String::with_capacity(bytes.len() + 1);
        out.push_str(a);
        out.push(ALPHABET[MID_IDX] as char);
        out
    }
}

fn key_before(b: &str) -> String {
    let bytes = b.as_bytes();
    for (i, &ch) in bytes.iter().enumerate() {
        let d = digit_of(ch);
        if d > 1 {
            let mut out = String::with_capacity(i + 1);
            out.push_str(&b[..i]);
            out.push(ALPHABET[d - 1] as char);
            return out;
        } else if d == 1 {
            let mut out = String::with_capacity(i + 2);
            out.push_str(&b[..i]);
            out.push(ALPHABET[0] as char);
            out.push(ALPHABET[MID_IDX] as char);
            return out;
        }
    }
    let mut out = String::with_capacity(bytes.len() + 1);
    out.push_str(b);
    out.push(ALPHABET[MID_IDX] as char);
    out
}

fn key_between(a: &[u8], b: &[u8]) -> String {
    let mut out = String::with_capacity(a.len().max(b.len()) + 2);
    let mut i = 0usize;
    while i < a.len() && i < b.len() {
        let da = digit_of(a[i]);
        let db = digit_of(b[i]);
        if da == db {
            out.push(ALPHABET[da] as char);
            i += 1;
            continue;
        }
        if db > da + 1 {
            out.push(ALPHABET[(da + db) / 2] as char);
            return out;
        }
        out.push(ALPHABET[da] as char);
        let mut j = i + 1;
        loop {
            if j >= a.len() {
                out.push(ALPHABET[MID_IDX] as char);
                return out;
            }
            let dj = digit_of(a[j]);
            if dj < MAX_IDX {
                out.push(ALPHABET[(dj + MAX_IDX).div_ceil(2)] as char);
                return out;
            }
            out.push(ALPHABET[MAX_IDX] as char);
            j += 1;
        }
    }
    let mut j = i;
    while j < b.len() {
        let db = digit_of(b[j]);
        if db > 1 {
            out.push(ALPHABET[db / 2] as char);
            return out;
        }
        if db == 1 {
            out.push(ALPHABET[0] as char);
            out.push(ALPHABET[MID_IDX] as char);
            return out;
        }
        out.push(ALPHABET[0] as char);
        j += 1;
    }
    out.push(ALPHABET[MID_IDX] as char);
    out
}

/// Compare two sibling nodes deterministically by `(order_key, id)`.
pub fn cmp_outline_siblings(a: &OutlineNode, b: &OutlineNode) -> std::cmp::Ordering {
    a.order_key
        .as_bytes()
        .cmp(b.order_key.as_bytes())
        .then_with(|| a.id.cmp(&b.id))
}

/// One node in a materialized outline tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutlineTreeNode {
    pub node: OutlineNode,
    pub children: Vec<OutlineTreeNode>,
}

/// Materialized outline forest, with a top-level recovery group for orphans or
/// cycle members created by concurrent offline moves.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutlineTree {
    pub roots: Vec<OutlineTreeNode>,
    /// Nodes whose parent is missing/deleted or part of a cycle.
    pub recovered: Vec<OutlineTreeNode>,
}

/// Build a cycle- and orphan-safe tree from flat outline nodes.
pub fn build_outline_tree(
    nodes: &[&OutlineNode],
    outline_id: Option<&str>,
    include_deleted: bool,
) -> OutlineTree {
    let mut by_id: HashMap<&str, &OutlineNode> = HashMap::new();
    for &n in nodes {
        if !include_deleted && n.deleted {
            continue;
        }
        if let Some(oid) = outline_id {
            if n.outline_id != oid {
                continue;
            }
        }
        by_id.insert(n.id.as_str(), n);
    }

    let mut children_map: HashMap<Option<&str>, Vec<&OutlineNode>> = HashMap::new();
    for &n in by_id.values() {
        let parent_key = n
            .parent_id
            .as_deref()
            .filter(|pid| by_id.contains_key(pid));
        if n.parent_id.is_none() {
            children_map.entry(None).or_default().push(n);
        } else if let Some(pid) = parent_key {
            children_map.entry(Some(pid)).or_default().push(n);
        }
    }
    for list in children_map.values_mut() {
        list.sort_by(|a, b| cmp_outline_siblings(a, b));
    }

    let mut visited: HashSet<&str> = HashSet::new();

    fn build_branch<'a>(
        node: &'a OutlineNode,
        children_map: &HashMap<Option<&'a str>, Vec<&'a OutlineNode>>,
        visited: &mut HashSet<&'a str>,
    ) -> OutlineTreeNode {
        visited.insert(node.id.as_str());
        let mut children = Vec::new();
        if let Some(kids) = children_map.get(&Some(node.id.as_str())) {
            for &kid in kids {
                if !visited.contains(kid.id.as_str()) {
                    children.push(build_branch(kid, children_map, visited));
                }
            }
        }
        OutlineTreeNode {
            node: node.clone(),
            children,
        }
    }

    let mut roots = Vec::new();
    if let Some(root_list) = children_map.get(&None) {
        for &r in root_list {
            if !visited.contains(r.id.as_str()) {
                roots.push(build_branch(r, &children_map, &mut visited));
            }
        }
    }

    let mut remaining: Vec<&OutlineNode> = by_id
        .values()
        .copied()
        .filter(|n| !visited.contains(n.id.as_str()))
        .collect();
    remaining.sort_by(|a, b| cmp_outline_siblings(a, b));

    let mut recovered = Vec::new();
    for n in remaining {
        if !visited.contains(n.id.as_str()) {
            recovered.push(build_branch(n, &children_map, &mut visited));
        }
    }

    OutlineTree { roots, recovered }
}

/// Render an outline branch rooted at `root_id` into a Markdown document.
pub fn render_outline_markdown(
    nodes: &[&OutlineNode],
    root_id: &str,
) -> Option<(String, Vec<String>)> {
    let mut by_id: HashMap<&str, &OutlineNode> = HashMap::new();
    for &n in nodes {
        if !n.deleted {
            by_id.insert(n.id.as_str(), n);
        }
    }
    let root = *by_id.get(root_id)?;
    let mut children_map: HashMap<&str, Vec<&OutlineNode>> = HashMap::new();
    for &n in by_id.values() {
        if let Some(pid) = n.parent_id.as_deref() {
            if by_id.contains_key(pid) {
                children_map.entry(pid).or_default().push(n);
            }
        }
    }
    for list in children_map.values_mut() {
        list.sort_by(|a, b| cmp_outline_siblings(a, b));
    }

    let mut out = String::new();
    let mut visited: HashSet<&str> = HashSet::new();
    let mut ids = Vec::new();

    out.push_str("# ");
    out.push_str(root.text.trim());
    out.push('\n');
    if root.status != OutlineStatus::Open {
        out.push_str(&format!("\n_Status: {}_\n", root.status));
    }
    if !root.links.is_empty() {
        out.push('\n');
        for l in &root.links {
            out.push_str(&format!("- [{}]({})\n", l.label, l.target));
        }
    }
    visited.insert(root.id.as_str());
    ids.push(root.id.clone());

    fn render_children<'a>(
        parent_id: &'a str,
        depth: usize,
        children_map: &HashMap<&'a str, Vec<&'a OutlineNode>>,
        visited: &mut HashSet<&'a str>,
        ids: &mut Vec<String>,
        out: &mut String,
    ) {
        let Some(kids) = children_map.get(parent_id) else {
            return;
        };
        if depth == 0 && !kids.is_empty() {
            out.push('\n');
        }
        let indent = "  ".repeat(depth);
        for &kid in kids {
            if !visited.insert(kid.id.as_str()) {
                continue;
            }
            ids.push(kid.id.clone());
            out.push_str(&format!("{indent}- [{}] {}", kid.status, kid.text.trim()));
            if !kid.links.is_empty() {
                for l in &kid.links {
                    out.push_str(&format!(" ([{}]({}))", l.label, l.target));
                }
            }
            out.push('\n');
            render_children(&kid.id, depth + 1, children_map, visited, ids, out);
        }
    }

    render_children(&root.id, 0, &children_map, &mut visited, &mut ids, &mut out);
    Some((out, ids))
}

const FILLER_PHRASES: &[&str] = &[
    "in order to",
    "basically",
    "actually",
    "just wanted to",
    "it should be noted",
    "at this point in time",
    "due to the fact",
    "please note that",
    "as a matter of fact",
];

/// Soft STE-inspired concision warnings for outline bullets. Never blocks a write.
pub fn concision_warnings(text: &str) -> Vec<String> {
    let mut warnings = Vec::new();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return warnings;
    }

    let word_count = trimmed.split_whitespace().count();
    if word_count > 25 {
        warnings.push(format!(
            "concision: node has {word_count} words (recommended <= 25)"
        ));
    }

    let bytes = trimmed.as_bytes();
    let mut multi_sentence = false;
    for i in 0..bytes.len().saturating_sub(2) {
        if matches!(bytes[i], b'.' | b'!' | b'?') && bytes[i + 1].is_ascii_whitespace() {
            let rest = trimmed[i + 1..].trim_start();
            if !rest.is_empty() {
                multi_sentence = true;
                break;
            }
        }
    }
    if multi_sentence {
        warnings.push(
            "concision: multiple sentences in one node (prefer one fact, action, or question per node)"
                .into(),
        );
    }

    let lower = trimmed.to_ascii_lowercase();
    for &phrase in FILLER_PHRASES {
        if contains_phrase(&lower, phrase) {
            warnings.push(format!("concision: avoid filler phrase \"{phrase}\""));
        }
    }

    warnings
}

fn contains_phrase(haystack: &str, phrase: &str) -> bool {
    let mut start = 0usize;
    while let Some(pos) = haystack[start..].find(phrase) {
        let abs = start + pos;
        let end = abs + phrase.len();
        let before_ok = abs == 0
            || !haystack[..abs]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric());
        let after_ok = end == haystack.len()
            || !haystack[end..]
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

/// Produce a compact human-readable word diff between `prev` and `next`.
pub fn word_diff(prev: &str, next: &str) -> String {
    let a: Vec<&str> = prev.split_whitespace().collect();
    let b: Vec<&str> = next.split_whitespace().collect();
    let m = a.len();
    let n = b.len();

    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }

    let mut tokens: Vec<String> = Vec::new();
    let mut i = 0;
    let mut j = 0;
    while i < m || j < n {
        if i < m && j < n && a[i] == b[j] {
            tokens.push(a[i].to_string());
            i += 1;
            j += 1;
        } else if i < m && (j == n || dp[i + 1][j] >= dp[i][j + 1]) {
            let mut removed = vec![a[i]];
            i += 1;
            while i < m && (j == n || (a[i] != b[j] && dp[i + 1][j] >= dp[i][j + 1])) {
                removed.push(a[i]);
                i += 1;
            }
            tokens.push(format!("[-{}-]", removed.join(" ")));
        } else {
            let mut added = vec![b[j]];
            j += 1;
            while j < n && (i == m || (a[i] != b[j] && dp[i][j + 1] > dp[i + 1][j])) {
                added.push(b[j]);
                j += 1;
            }
            tokens.push(format!("[+{}+]", added.join(" ")));
        }
    }
    tokens.join(" ")
}

/// Outcome of an outline mutation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum OutlineMutationOutcome {
    Saved {
        node: OutlineNode,
        rev: OutlineRev,
        warnings: Vec<String>,
    },
    NoOp {
        node: OutlineNode,
    },
    Conflict {
        current: OutlineNode,
        conflict_rev: OutlineRev,
    },
}

/// Query filter for lazy outline revision / timeline loading.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutlineTimelineFilter {
    pub node_id: Option<String>,
    pub outline_id: Option<String>,
    pub author: Option<String>,
    pub since: Option<i64>,
    pub conflicts_only: bool,
    pub limit: Option<usize>,
    pub offset: usize,
}

/// Preview or result of manual outline revision pruning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutlinePruneReport {
    pub candidate_count: usize,
    pub protected_count: usize,
    pub pruned_ids: Vec<String>,
    pub applied: bool,
}

/// Result of `Vault::outline_changes_since`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutlineChangesResult {
    pub changes: Vec<OutlineRev>,
    pub cursor: u64,
}

/// Result of `Vault::archive_outline_branch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutlineArchiveResult {
    pub page: Page,
    pub archived_node_ids: Vec<String>,
    pub rev: OutlineRev,
    #[serde(default)]
    pub uncollected_secret_ids: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// One full-text search hit from an active outline node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutlineSearchHit {
    pub node_id: String,
    pub outline_id: String,
    pub text: String,
    pub status: OutlineStatus,
    pub snippet: String,
    pub score: u32,
    pub modified_at: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_keys_insert_prepend_append_and_bisect() {
        let mid = order_key_between(None, None);
        assert!(!mid.is_empty());

        let mut cur = mid.clone();
        for _ in 0..100 {
            let next = order_key_between(Some(&cur), None);
            assert!(cur.as_bytes() < next.as_bytes(), "{cur} < {next}");
            assert!(!next.ends_with('0'), "{next}");
            cur = next;
        }

        let mut cur = mid.clone();
        for _ in 0..100 {
            let prev = order_key_between(None, Some(&cur));
            assert!(prev.as_bytes() < cur.as_bytes(), "{prev} < {cur}");
            assert!(!prev.ends_with('0'), "{prev}");
            cur = prev;
        }

        let mut left = order_key_between(None, Some(&mid));
        let right = mid;
        for _ in 0..200 {
            let between = order_key_between(Some(&left), Some(&right));
            assert!(
                left.as_bytes() < between.as_bytes() && between.as_bytes() < right.as_bytes(),
                "expected {left} < {between} < {right}"
            );
            assert!(!between.ends_with('0'), "{between}");
            left = between;
        }
    }

    #[test]
    fn concision_warnings_detect_long_multi_sentence_and_filler() {
        assert!(concision_warnings("Verify backup checksums weekly").is_empty());
        let long = "one ".repeat(26);
        assert!(concision_warnings(&long)
            .iter()
            .any(|w| w.contains("26 words")));
        assert!(concision_warnings("Check status. Restart service.")
            .iter()
            .any(|w| w.contains("multiple sentences")));
        assert!(concision_warnings("Basically run this in order to test")
            .iter()
            .any(|w| w.contains("in order to")));
    }

    #[test]
    fn word_diff_formats_compact_changes() {
        assert_eq!(
            word_diff("Check backup weekly", "Check backup daily"),
            "Check backup [-weekly-] [+daily+]"
        );
        assert_eq!(word_diff("Same text", "Same text"), "Same text");
    }
}
