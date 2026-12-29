//! VoodooPad-style wiki features: automatic linking of page names and
//! aliases, explicit `[[Page Name]]` links, backlinks and full-text search.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, OnceLock};

use regex::Regex;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroize;

use crate::model::{page_key, OutlineNode, OutlineStatus, Page};
use crate::outline::OutlineSearchHit;
use crate::secrets;

/// Shortest page name / alias that is auto-linked (avoids linking "a", "I"…).
pub const MIN_LINK_TERM_CHARS: usize = 2;

/// One link found in page text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkSpan {
    /// Byte offsets into the text.
    pub start: usize,
    pub end: usize,
    /// UTF-16 offsets (JavaScript string indices).
    pub start_utf16: usize,
    pub end_utf16: usize,
    /// Target page, or `None` for an explicit `[[New Page]]` link to a page
    /// that doesn't exist yet.
    pub page_id: Option<Uuid>,
    /// Name of the target (the matched text, or the `[[…]]` target name).
    pub target: String,
    /// `true` for `[[explicit]]` links.
    pub explicit: bool,
    /// `true` for a CamelCase WikiWord auto-link (e.g. `MyNewPage`). When
    /// `page_id` is `None` the page doesn't exist yet.
    #[serde(default)]
    pub camel_case: bool,
}

/// Vault-wide auto-link preferences applied when finding links.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkRules {
    /// Link CamelCase WikiWords even if no page has that name yet.
    pub camelcase: bool,
    /// Words ([`page_key`]s) never auto-linked anywhere in the vault.
    pub ignored: Vec<String>,
}

impl Default for LinkRules {
    fn default() -> Self {
        Self {
            camelcase: true,
            ignored: Vec::new(),
        }
    }
}

fn is_ascii_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Is `word` a CamelCase WikiWord? ASCII only: starts with `[A-Z]`, contains
/// at least one lowercase letter, and has a lowercase letter or digit directly
/// before an uppercase letter (`MyNewPage`, `VivaldiFix`, `Server2Setup`,
/// `Oz3DBot`). All-caps acronyms (`HTTP`), plain capitalised words (`Write`)
/// and lowercase-start words (`iPhone`, `macOS`) are not.
pub fn is_camel_case_word(word: &str) -> bool {
    let b = word.as_bytes();
    if b.len() < 3 || !b[0].is_ascii_uppercase() || !b.iter().all(u8::is_ascii_alphanumeric) {
        return false;
    }
    let has_lower = b.iter().any(u8::is_ascii_lowercase);
    let hump = b
        .windows(2)
        .any(|w| (w[0].is_ascii_lowercase() || w[0].is_ascii_digit()) && w[1].is_ascii_uppercase());
    has_lower && hump
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn regexes() -> &'static (Regex, Regex, Regex, Regex) {
    static RE: OnceLock<(Regex, Regex, Regex, Regex)> = OnceLock::new();
    RE.get_or_init(|| {
        (
            // URLs, e-mail addresses and autolinks
            Regex::new(r"(?i)\b(?:[a-z][a-z0-9+.\-]*://|www\.|mailto:)[^\s<>()\[\]]*|[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+\.[A-Za-z]{2,}|<[^>\n]*>")
                .expect("valid regex"),
            // Markdown links / images: [text](dest) and reference links [text][ref]
            Regex::new(r"!?\[[^\]\n]*\]\([^)\n]*\)|!?\[[^\]\n]*\]\[[^\]\n]*\]").expect("valid regex"),
            // [[wiki link]] / [[secret:…]] / [[attachment:…]]
            Regex::new(r"\[\[([^\]\n]+)\]\]").expect("valid regex"),
            // inline code
            Regex::new(r"`+[^`\n]*`+").expect("valid regex"),
        )
    })
}

/// Byte ranges of fenced code blocks (``` or ~~~), including the fences.
pub fn fenced_code_ranges(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut open: Option<(usize, String)> = None;
    let mut pos = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let fence: String = trimmed
            .chars()
            .take_while(|&c| c == '`' || c == '~')
            .collect();
        let is_fence = fence.len() >= 3
            && fence
                .chars()
                .all(|c| c == fence.chars().next().unwrap_or('`'));
        match &open {
            None if is_fence => open = Some((pos, fence)),
            Some((start, f)) if is_fence && trimmed.starts_with(f.as_str()) => {
                out.push(*start..pos + line.len());
                open = None;
            }
            _ => {}
        }
        pos += line.len();
    }
    if let Some((start, _)) = open {
        out.push(start..text.len());
    }
    out
}

/// Ranges that must never be auto-linked.
fn skip_ranges(text: &str) -> Vec<Range<usize>> {
    let (url, mdlink, wiki, code) = regexes();
    let mut out = fenced_code_ranges(text);
    for re in [url, mdlink, wiki, code] {
        out.extend(re.find_iter(text).map(|m| m.range()));
    }
    out.sort_by_key(|r| r.start);
    out
}

fn utf16_offsets(text: &str, spans: &mut [LinkSpan]) {
    // Spans are sorted by start: walk the text once.
    let mut byte = 0;
    let mut u16 = 0;
    let mut advance = |target: usize| {
        if target >= byte {
            u16 += text[byte..target].encode_utf16().count();
        } else {
            u16 = text[..target].encode_utf16().count();
        }
        byte = target;
        u16
    };
    for s in spans.iter_mut() {
        s.start_utf16 = advance(s.start);
        s.end_utf16 = advance(s.end);
    }
}

/// A lowercase link term and the page it points to.
type Term = (Vec<char>, Uuid);

/// Matches page names and aliases inside text (case-insensitive,
/// longest-first, on word boundaries).
#[derive(Debug, Default, Clone)]
pub struct LinkMatcher {
    /// First two lowercase chars (a run of whitespace counts as one `' '`)
    /// → (lowercase term chars, page id), longest first. Every term has at
    /// least [`MIN_LINK_TERM_CHARS`] (2) chars.
    by_first: HashMap<(char, char), Vec<Term>>,
    /// Fast reject for ASCII text: `[c0 * 128 + c1]` is set when some term
    /// starts with that char pair. Empty when there are no terms.
    ascii_pairs: Vec<bool>,
    /// Link key → page id (for `[[explicit]]` links).
    keys: HashMap<String, Uuid>,
    /// Link keys that only resolve explicitly (every page answering to them
    /// has `no_autolink`). CamelCase words naming such a page stay plain.
    manual_only: HashSet<String>,
}

impl LinkMatcher {
    /// Build from every active page's display name and aliases.
    ///
    /// Pages with `no_autolink` set still resolve for explicit `[[Title]]`
    /// links but are never matched as bare words.
    pub fn new<'a>(pages: impl IntoIterator<Item = &'a Page>) -> Self {
        let mut auto: Vec<(String, Uuid)> = Vec::new();
        let mut manual: Vec<(String, Uuid)> = Vec::new();
        for p in pages {
            if p.deleted {
                continue;
            }
            for k in p.link_keys() {
                if p.no_autolink {
                    manual.push((k, p.id));
                } else {
                    auto.push((k, p.id));
                }
            }
        }
        let auto_keys: HashSet<String> = auto.iter().map(|(k, _)| page_key(k)).collect();
        let mut m = Self::from_terms(auto);
        for (term, id) in manual {
            let key = page_key(&term);
            if !key.is_empty() {
                if !auto_keys.contains(&key) {
                    m.manual_only.insert(key.clone());
                }
                m.keys.entry(key).or_insert(id);
            }
        }
        m
    }

    pub fn from_terms(terms: impl IntoIterator<Item = (String, Uuid)>) -> Self {
        let mut m = Self::default();
        for (term, id) in terms {
            let key = page_key(&term);
            if key.is_empty() {
                continue;
            }
            m.keys.entry(key.clone()).or_insert(id);
            let chars: Vec<char> = key.chars().collect();
            if chars.len() < MIN_LINK_TERM_CHARS {
                continue;
            }
            if chars[0].is_ascii() && chars[1].is_ascii() {
                if m.ascii_pairs.is_empty() {
                    m.ascii_pairs = vec![false; 128 * 128];
                }
                m.ascii_pairs[chars[0] as usize * 128 + chars[1] as usize] = true;
            }
            m.by_first
                .entry((chars[0], chars[1]))
                .or_default()
                .push((chars, id));
        }
        for v in m.by_first.values_mut() {
            v.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then(a.0.cmp(&b.0)));
            v.dedup_by(|a, b| a.0 == b.0);
        }
        m
    }

    /// Page id for a name or alias (case-insensitive).
    pub fn resolve(&self, name: &str) -> Option<Uuid> {
        self.keys.get(&page_key(name)).copied()
    }

    /// Find every link in `text`. `exclude` (usually the page being viewed)
    /// is never auto-linked to itself.
    pub fn find_links(&self, text: &str, exclude: Option<Uuid>) -> Vec<LinkSpan> {
        self.find_links_with(text, exclude, &[])
    }

    /// Like [`find_links_with`](Self::find_links_with) with the default
    /// vault-wide rules (CamelCase WikiWords on, nothing ignored).
    /// Like [`find_links`](Self::find_links), but any *automatic* match whose
    /// text (case-insensitively, whitespace-collapsed) is in `unlinked_words`
    /// is skipped. Explicit `[[links]]` are never affected.
    pub fn find_links_with(
        &self,
        text: &str,
        exclude: Option<Uuid>,
        unlinked_words: &[String],
    ) -> Vec<LinkSpan> {
        self.find_links_ruled(text, exclude, unlinked_words, &LinkRules::default())
    }

    /// Like [`find_links_with`](Self::find_links_with), plus vault-wide
    /// [`LinkRules`]: CamelCase WikiWord linking and ignored words.
    pub fn find_links_ruled(
        &self,
        text: &str,
        exclude: Option<Uuid>,
        unlinked_words: &[String],
        rules: &LinkRules,
    ) -> Vec<LinkSpan> {
        let mut unlinked: Vec<String> = unlinked_words.iter().map(|w| page_key(w)).collect();
        unlinked.extend(rules.ignored.iter().map(|w| page_key(w)));
        let self_keys: Vec<String> = match exclude {
            Some(id) => self
                .keys
                .iter()
                .filter(|(_, v)| **v == id)
                .map(|(k, _)| k.clone())
                .collect(),
            None => Vec::new(),
        };
        let mut spans = Vec::new();
        // Explicit [[links]] first.
        let (_, _, wiki, _) = regexes();
        for caps in wiki.captures_iter(text) {
            let (Some(all), Some(inner)) = (caps.get(0), caps.get(1)) else {
                continue;
            };
            let target = inner.as_str();
            let lower = target.to_ascii_lowercase();
            if lower.starts_with("secret:") || lower.starts_with("attachment:") {
                continue;
            }
            let name = target.split('|').next().unwrap_or(target).trim();
            spans.push(LinkSpan {
                start: all.start(),
                end: all.end(),
                start_utf16: 0,
                end_utf16: 0,
                page_id: self.resolve(name),
                target: name.to_string(),
                explicit: true,
                camel_case: false,
            });
        }
        let skips = skip_ranges(text);
        let chars: Vec<(usize, char)> = text.char_indices().collect();
        let mut skip_idx = 0;
        let mut k = 0;
        while k < chars.len() {
            let (i, c) = chars[k];
            // Jump over code / URLs / existing links.
            while skip_idx < skips.len() && skips[skip_idx].end <= i {
                skip_idx += 1;
            }
            if let Some(r) = skips.get(skip_idx) {
                if r.start <= i {
                    let end = r.end;
                    while k < chars.len() && chars[k].0 < end {
                        k += 1;
                    }
                    continue;
                }
            }
            let at_boundary = k == 0 || !is_word_char(chars[k - 1].1);
            let lc = if c.is_ascii() {
                c.to_ascii_lowercase()
            } else {
                c.to_lowercase().next().unwrap_or(c)
            };
            let lc2 = match chars.get(k + 1) {
                Some(&(_, n)) if n != '\n' && n.is_whitespace() => Some(' '),
                Some(&(_, n)) if n.is_ascii() => Some(n.to_ascii_lowercase()),
                Some(&(_, n)) => Some(n.to_lowercase().next().unwrap_or(n)),
                None => None,
            };
            // Cheap reject before touching the hash map (most positions).
            let rejected = match lc2 {
                None => true,
                Some(lc2) => {
                    lc.is_ascii()
                        && lc2.is_ascii()
                        && !self
                            .ascii_pairs
                            .get(lc as usize * 128 + lc2 as usize)
                            .copied()
                            .unwrap_or(false)
                }
            };
            let mut matched_end = None;
            if let Some(cands) = lc2
                .filter(|_| !rejected)
                .and_then(|lc2| self.by_first.get(&(lc, lc2)))
            {
                for (term, id) in cands {
                    if Some(*id) == exclude || (is_word_char(term[0]) && !at_boundary) {
                        continue;
                    }
                    let Some(end) = match_at(text, i, term) else {
                        continue;
                    };
                    let next = text[end..].chars().next();
                    let ends_ok = next.is_none_or(|n| !is_word_char(n))
                        || !is_word_char(*term.last().unwrap_or(&' '));
                    let crosses_skip = skips[skip_idx..]
                        .iter()
                        .take_while(|r| r.start < end)
                        .any(|r| r.end > i);
                    if ends_ok
                        && !crosses_skip
                        && !(!unlinked.is_empty() && unlinked.contains(&page_key(&text[i..end])))
                    {
                        spans.push(LinkSpan {
                            start: i,
                            end,
                            start_utf16: 0,
                            end_utf16: 0,
                            page_id: Some(*id),
                            target: text[i..end].to_string(),
                            explicit: false,
                            camel_case: false,
                        });
                        matched_end = Some(end);
                        break;
                    }
                }
            }
            if matched_end.is_none() && rules.camelcase && c.is_ascii_uppercase() && at_boundary {
                // CamelCase WikiWord that no existing page title matched.
                let mut j = k;
                while j < chars.len() && chars[j].1.is_ascii_alphanumeric() {
                    j += 1;
                }
                let end_byte = chars.get(j).map_or(text.len(), |&(o, _)| o);
                let word = &text[i..end_byte];
                let prev_ok = k == 0 || !is_ascii_word_char(chars[k - 1].1);
                let next_ok = chars.get(j).is_none_or(|&(_, n)| !is_ascii_word_char(n));
                let key = word.to_ascii_lowercase();
                if prev_ok
                    && next_ok
                    && is_camel_case_word(word)
                    && !unlinked.contains(&key)
                    && !self.manual_only.contains(&key)
                    && !self_keys.contains(&key)
                {
                    spans.push(LinkSpan {
                        start: i,
                        end: end_byte,
                        start_utf16: 0,
                        end_utf16: 0,
                        page_id: self.resolve(word),
                        target: word.to_string(),
                        explicit: false,
                        camel_case: true,
                    });
                    matched_end = Some(end_byte);
                } else if j > k + 1 {
                    // Not a link: skip the rest of this ASCII word.
                    matched_end = Some(end_byte);
                }
            }
            match matched_end {
                Some(end) => {
                    while k < chars.len() && chars[k].0 < end {
                        k += 1;
                    }
                }
                None => k += 1,
            }
        }
        spans.sort_by_key(|s| s.start);
        utf16_offsets(text, &mut spans);
        spans
    }
}

/// Case-insensitive match of `term` (lowercase chars) at byte `i`; returns the end byte.
fn match_at(text: &str, i: usize, term: &[char]) -> Option<usize> {
    let mut t = term.iter();
    let mut want = t.next();
    let mut end = i;
    // Whitespace in the text may be any run of whitespace (keys collapse it).
    let mut chars = text[i..].char_indices().peekable();
    while let Some(w) = want {
        let (off, c) = chars.next()?;
        if *w == ' ' && c.is_whitespace() && c != '\n' {
            while chars
                .peek()
                .is_some_and(|(_, c)| c.is_whitespace() && *c != '\n')
            {
                chars.next();
            }
        } else {
            let mut lower = c.to_lowercase();
            if lower.next() != Some(*w) || lower.next().is_some() {
                return None;
            }
        }
        end = i + off + c.len_utf8();
        want = t.next();
    }
    Some(end)
}

/// Does `p` link to `target` (auto-links and explicit links)?
fn links_to(matcher: &LinkMatcher, p: &Page, target: Uuid, rules: &LinkRules) -> bool {
    p.id != target
        && matcher
            .find_links_ruled(&p.body_md, Some(p.id), &p.unlinked_words, rules)
            .iter()
            .any(|l| l.page_id == Some(target) && (l.explicit || p.should_highlight_links))
}

/// Pages linking to `target` (auto-links and explicit links), sorted by name.
///
/// This scans every page, so it is O(vault). The vault itself uses
/// [`LinkCache`] instead; this is the reference implementation.
pub fn backlinks_for<'a>(
    pages: impl IntoIterator<Item = &'a Page> + Clone,
    target: Uuid,
) -> Vec<PageRef> {
    backlinks_for_ruled(pages, target, &LinkRules::default())
}

/// [`backlinks_for`] with vault-wide [`LinkRules`].
pub fn backlinks_for_ruled<'a>(
    pages: impl IntoIterator<Item = &'a Page> + Clone,
    target: Uuid,
    rules: &LinkRules,
) -> Vec<PageRef> {
    let matcher = LinkMatcher::new(pages.clone());
    let mut out: Vec<PageRef> = pages
        .into_iter()
        .filter(|p| !p.deleted && p.id != target)
        .filter(|p| links_to(&matcher, p, target, rules))
        .map(PageRef::from)
        .collect();
    out.sort_by_key(|r| r.display_name.to_lowercase());
    out
}

/// Pages that `p` links to (distinct targets, auto-links and explicit links).
fn link_targets(matcher: &LinkMatcher, p: &Page, rules: &LinkRules) -> Vec<Uuid> {
    let mut v: Vec<Uuid> = matcher
        .find_links_ruled(&p.body_md, Some(p.id), &p.unlinked_words, rules)
        .iter()
        .filter(|l| l.explicit || p.should_highlight_links)
        .filter_map(|l| l.page_id)
        .filter(|id| *id != p.id)
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// In-memory derived data that makes opening a page O(1) instead of
/// O(vault): the compiled link matcher, the backlink graph, and a per-page
/// "has detected secrets" flag.
///
/// Lives inside the unlocked [`crate::Vault`] only: never persisted, holds
/// page *titles* (in the matcher) and page ids but never secret values, and is
/// wiped when the vault locks. The matcher and graph are built lazily on first
/// use, patched incrementally when a page body changes, and dropped (rebuilt on
/// next use) when any title, alias, auto-link opt-out or page set changes.
#[derive(Default)]
pub struct LinkCache {
    matcher: Option<Arc<LinkMatcher>>,
    /// Valid only together with `matcher`.
    graph: Option<Graph>,
    secret_flags: HashMap<Uuid, bool>,
    rules: LinkRules,
}

#[derive(Default)]
struct Graph {
    out: HashMap<Uuid, Vec<Uuid>>,
    back: HashMap<Uuid, HashSet<Uuid>>,
}

impl Graph {
    fn set(&mut self, source: Uuid, targets: Vec<Uuid>) {
        self.unset(source);
        for t in &targets {
            self.back.entry(*t).or_default().insert(source);
        }
        if !targets.is_empty() {
            self.out.insert(source, targets);
        }
    }

    fn unset(&mut self, source: Uuid) {
        if let Some(old) = self.out.remove(&source) {
            for t in old {
                if let Some(set) = self.back.get_mut(&t) {
                    set.remove(&source);
                    if set.is_empty() {
                        self.back.remove(&t);
                    }
                }
            }
        }
    }
}

impl LinkCache {
    /// Current vault-wide link rules.
    pub fn rules(&self) -> &LinkRules {
        &self.rules
    }

    /// Replace the vault-wide link rules (drops the cached backlink graph
    /// when they changed).
    pub fn set_rules(&mut self, rules: LinkRules) {
        if rules != self.rules {
            self.rules = rules;
            self.graph = None;
        }
    }

    /// The matcher over all pages (built on first use).
    pub fn matcher(&mut self, pages: &HashMap<Uuid, Page>) -> Arc<LinkMatcher> {
        self.matcher
            .get_or_insert_with(|| Arc::new(LinkMatcher::new(pages.values())))
            .clone()
    }

    /// Ids of pages linking to `target`.
    pub fn backlink_ids(&mut self, pages: &HashMap<Uuid, Page>, target: Uuid) -> Vec<Uuid> {
        if self.graph.is_none() {
            let matcher = self.matcher(pages);
            let mut g = Graph::default();
            for p in pages.values().filter(|p| !p.deleted) {
                g.set(p.id, link_targets(&matcher, p, &self.rules));
            }
            self.graph = Some(g);
        }
        self.graph
            .as_ref()
            .and_then(|g| g.back.get(&target))
            .map(|s| s.iter().copied().filter(|id| *id != target).collect())
            .unwrap_or_default()
    }

    /// Whether the page has an undismissed detected secret (cached per page).
    pub fn has_detected_secrets(&mut self, p: &Page) -> bool {
        *self.secret_flags.entry(p.id).or_insert_with(|| {
            !secrets::detect_secrets_filtered(&p.body_md, &p.dismissed_secrets).is_empty()
        })
    }

    /// A page was inserted or replaced (`old` is its previous version).
    pub fn page_changed(&mut self, old: Option<&Page>, new: &Page) {
        self.secret_flags.remove(&new.id);
        let same_keys = old.is_some_and(|o| {
            o.deleted == new.deleted
                && o.no_autolink == new.no_autolink
                && o.link_keys() == new.link_keys()
        });
        if !same_keys {
            self.invalidate_links();
            return;
        }
        // Only this page's own outgoing links can have changed.
        if let (Some(m), Some(g)) = (self.matcher.as_ref(), self.graph.as_mut()) {
            g.set(new.id, link_targets(m, new, &self.rules));
        }
    }

    /// A page was removed.
    pub fn page_removed(&mut self, id: Uuid) {
        self.secret_flags.remove(&id);
        self.invalidate_links();
    }

    /// Forget the matcher and graph (rebuilt lazily).
    pub fn invalidate_links(&mut self) {
        self.wipe_links();
    }

    /// Forget everything derived from the vault contents.
    pub fn clear(&mut self) {
        self.wipe_links();
        self.secret_flags.clear();
    }

    fn wipe_links(&mut self) {
        if let Some(arc) = self.matcher.take() {
            // Best effort: scrub page titles if nobody else holds the matcher.
            if let Ok(mut m) = Arc::try_unwrap(arc) {
                m.wipe();
            }
        }
        self.graph = None;
    }
}

impl LinkMatcher {
    /// Zeroize the page names held by this matcher.
    fn wipe(&mut self) {
        self.ascii_pairs.clear();
        for (_, v) in self.by_first.drain() {
            for (mut chars, _) in v {
                chars.zeroize();
            }
        }
        for (mut k, _) in self.keys.drain() {
            k.zeroize();
        }
        for mut k in self.manual_only.drain() {
            k.zeroize();
        }
    }
}

/// Small page reference for lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageRef {
    pub id: Uuid,
    pub display_name: String,
    pub modified_at: i64,
    /// The page opted out of automatic bare-word linking.
    #[serde(default)]
    pub no_autolink: bool,
}

impl From<&Page> for PageRef {
    fn from(p: &Page) -> Self {
        Self {
            id: p.id,
            display_name: p.display_name.clone(),
            modified_at: p.modified_at,
            no_autolink: p.no_autolink,
        }
    }
}

/// Where a search term matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MatchField {
    Name,
    Alias,
    Category,
    Body,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    pub id: Uuid,
    pub display_name: String,
    pub field: MatchField,
    /// Short excerpt around the first body match, with secrets masked.
    pub snippet: String,
    pub score: u32,
    pub modified_at: i64,
}

struct Indexed {
    name: String,
    aliases: Vec<String>,
    categories: Vec<String>,
    /// Body with every unextracted secret replaced by `••••••`.
    body: String,
    modified_at: i64,
}

impl Drop for Indexed {
    fn drop(&mut self) {
        self.name.zeroize();
        self.aliases.zeroize();
        self.categories.zeroize();
        self.body.zeroize();
    }
}

/// In-memory full-text index over page names, aliases, categories and
/// bodies. Secret values ([`crate::PageSecret`]) are never added, and any
/// secret still sitting in a page body is masked before indexing.
struct IndexedOutline {
    outline_id: String,
    text: String,
    status: OutlineStatus,
    modified_at: i64,
}

impl Drop for IndexedOutline {
    fn drop(&mut self) {
        self.outline_id.zeroize();
        self.text.zeroize();
    }
}

#[derive(Default)]
pub struct SearchIndex {
    pages: HashMap<Uuid, Indexed>,
    outline_nodes: HashMap<String, IndexedOutline>,
}

impl SearchIndex {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn upsert(&mut self, p: &Page) {
        if p.deleted {
            self.pages.remove(&p.id);
            return;
        }
        self.pages.insert(
            p.id,
            Indexed {
                name: p.display_name.clone(),
                aliases: p.aliases.clone(),
                categories: p.categories.clone(),
                body: secrets::mask_secrets(&p.body_md),
                modified_at: p.modified_at,
            },
        );
    }

    pub fn remove(&mut self, id: Uuid) {
        self.pages.remove(&id);
    }

    pub fn upsert_outline_node(&mut self, n: &OutlineNode) {
        if n.deleted {
            self.outline_nodes.remove(&n.id);
            return;
        }
        self.outline_nodes.insert(
            n.id.clone(),
            IndexedOutline {
                outline_id: n.outline_id.clone(),
                text: secrets::mask_secrets(&n.text),
                status: n.status,
                modified_at: n.modified_at,
            },
        );
    }

    pub fn remove_outline_node(&mut self, id: &str) {
        self.outline_nodes.remove(id);
    }

    pub fn outline_len(&self) -> usize {
        self.outline_nodes.len()
    }

    pub fn clear(&mut self) {
        self.pages.clear();
        self.outline_nodes.clear();
    }

    pub fn len(&self) -> usize {
        self.pages.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pages.is_empty()
    }

    /// Every whitespace-separated term must match somewhere in the page.
    /// Results are ranked (name > alias > category > body), then by recency.
    pub fn search(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        let terms: Vec<Regex> = query
            .split_whitespace()
            .filter_map(|t| {
                regex::RegexBuilder::new(&regex::escape(t))
                    .case_insensitive(true)
                    .build()
                    .ok()
            })
            .collect();
        if terms.is_empty() {
            return Vec::new();
        }
        let mut hits = Vec::new();
        for (id, ix) in &self.pages {
            let mut score = 0u32;
            let mut best = MatchField::Body;
            let mut all = true;
            for t in &terms {
                let s = if let Some(m) = t.find(&ix.name) {
                    best = MatchField::Name;
                    if m.len() == ix.name.len() {
                        1000
                    } else if m.start() == 0 {
                        600
                    } else {
                        400
                    }
                } else if ix.aliases.iter().any(|a| t.is_match(a)) {
                    if best != MatchField::Name {
                        best = MatchField::Alias;
                    }
                    300
                } else if ix.categories.iter().any(|c| t.is_match(c)) {
                    if !matches!(best, MatchField::Name | MatchField::Alias) {
                        best = MatchField::Category;
                    }
                    200
                } else if t.is_match(&ix.body) {
                    let n = u32::try_from(t.find_iter(&ix.body).take(20).count()).unwrap_or(20);
                    50 + n * 5
                } else {
                    all = false;
                    break;
                };
                score += s;
            }
            if !all {
                continue;
            }
            let snippet = terms
                .iter()
                .find_map(|t| t.find(&ix.body))
                .map(|m| snippet_around(&ix.body, m.start(), m.end()))
                .unwrap_or_else(|| snippet_around(&ix.body, 0, 0));
            hits.push(SearchHit {
                id: *id,
                display_name: ix.name.clone(),
                field: best,
                snippet,
                score,
                modified_at: ix.modified_at,
            });
        }
        hits.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then(b.modified_at.cmp(&a.modified_at))
                .then(
                    a.display_name
                        .to_lowercase()
                        .cmp(&b.display_name.to_lowercase()),
                )
        });
        hits.truncate(limit);
        hits
    }

    /// Full-text search over active outline nodes (revisions are never indexed).
    pub fn search_outline(&self, query: &str, limit: usize) -> Vec<OutlineSearchHit> {
        let terms: Vec<Regex> = query
            .split_whitespace()
            .filter_map(|t| {
                regex::RegexBuilder::new(&regex::escape(t))
                    .case_insensitive(true)
                    .build()
                    .ok()
            })
            .collect();
        if terms.is_empty() {
            return Vec::new();
        }
        let mut hits = Vec::new();
        for (id, ix) in &self.outline_nodes {
            let mut score = 0u32;
            let mut all = true;
            for t in &terms {
                if let Some(m) = t.find(&ix.text) {
                    let n = u32::try_from(t.find_iter(&ix.text).take(20).count()).unwrap_or(20);
                    score += if m.start() == 0 { 400 } else { 100 } + n * 5;
                } else {
                    all = false;
                    break;
                }
            }
            if !all {
                continue;
            }
            let snippet = terms
                .iter()
                .find_map(|t| t.find(&ix.text))
                .map(|m| snippet_around(&ix.text, m.start(), m.end()))
                .unwrap_or_else(|| snippet_around(&ix.text, 0, 0));
            hits.push(OutlineSearchHit {
                node_id: id.clone(),
                outline_id: ix.outline_id.clone(),
                text: ix.text.clone(),
                status: ix.status,
                snippet,
                score,
                modified_at: ix.modified_at,
            });
        }
        hits.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then(b.modified_at.cmp(&a.modified_at))
                .then(a.node_id.cmp(&b.node_id))
        });
        hits.truncate(limit);
        hits
    }
}

/// ~140 character excerpt around `start..end` on char boundaries, one line.
fn snippet_around(text: &str, start: usize, end: usize) -> String {
    const CONTEXT: usize = 60;
    let mut s = start.saturating_sub(CONTEXT);
    while !text.is_char_boundary(s) {
        s -= 1;
    }
    let mut e = (end + CONTEXT + 20).min(text.len());
    while !text.is_char_boundary(e) {
        e += 1;
    }
    let mut out: String = text[s..e].split_whitespace().collect::<Vec<_>>().join(" ");
    if s > 0 {
        out.insert(0, '…');
    }
    if e < text.len() {
        out.push('…');
    }
    out
}

/// Convert a UTF-16 offset (from the UI) to a byte offset in `text`.
pub fn utf16_to_byte(text: &str, offset: usize) -> Option<usize> {
    let mut u = 0;
    for (b, c) in text.char_indices() {
        if u == offset {
            return Some(b);
        }
        u += c.len_utf16();
        if u > offset {
            return None;
        }
    }
    (u == offset).then_some(text.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(name: &str, body: &str) -> Page {
        Page::new(name, body)
    }

    fn linked(m: &LinkMatcher, text: &str) -> Vec<String> {
        m.find_links(text, None)
            .into_iter()
            .map(|l| text[l.start..l.end].to_string())
            .collect()
    }

    #[test]
    fn no_autolink_pages_only_resolve_explicitly() {
        let mut w = page("Write", "");
        w.no_autolink = true;
        w.aliases = vec!["Writing".into()];
        let other = page("Other Service", "");
        let m = LinkMatcher::new([&w, &other]);
        let t = "Please write about Writing and Other Service; see [[Write]] and [[writing]].";
        let links = m.find_links(t, None);
        let auto: Vec<&str> = links
            .iter()
            .filter(|l| !l.explicit)
            .map(|l| &t[l.start..l.end])
            .collect();
        assert_eq!(auto, vec!["Other Service"]);
        let explicit: Vec<Option<Uuid>> = links
            .iter()
            .filter(|l| l.explicit)
            .map(|l| l.page_id)
            .collect();
        assert_eq!(explicit, vec![Some(w.id), Some(w.id)]);
        assert_eq!(m.resolve("WRITE"), Some(w.id));
    }

    #[test]
    fn unlinked_words_skip_auto_links_on_that_page_only() {
        let w = page("Write", "");
        let s = page("Sync Tool", "");
        let m = LinkMatcher::new([&w, &s]);
        let t = "Write it in Sync  Tool. Explicit: [[write]].";
        let unlinked = vec!["WRITE".to_string()];
        let links = m.find_links_with(t, None, &unlinked);
        let auto: Vec<String> = links
            .iter()
            .filter(|l| !l.explicit)
            .map(|l| t[l.start..l.end].to_string())
            .collect();
        assert_eq!(auto, vec!["Sync  Tool"]);
        assert!(links.iter().any(|l| l.explicit && l.page_id == Some(w.id)));
        // Another page (no unlinked words) still auto-links it.
        assert_eq!(
            m.find_links(t, None).iter().filter(|l| !l.explicit).count(),
            2
        );
        // Phrases are matched whole: unlinking "sync tool" leaves "Write" linked.
        let unlinked = vec!["sync tool".to_string()];
        let auto: Vec<String> = m
            .find_links_with(t, None, &unlinked)
            .iter()
            .filter(|l| !l.explicit)
            .map(|l| t[l.start..l.end].to_string())
            .collect();
        assert_eq!(auto, vec!["Write"]);
    }

    #[test]
    fn backlinks_honour_autolink_opt_outs() {
        let mut target = page("Write", "");
        let a = page("A", "I write things");
        let mut b = page("B", "I write things");
        b.unlinked_words = vec!["write".into()];
        let c = page("C", "explicit [[Write]]");
        let pages = [target.clone(), a.clone(), b, c.clone()];
        let names = |pages: &[Page]| -> Vec<String> {
            backlinks_for(pages.iter(), target.id)
                .into_iter()
                .map(|r| r.display_name)
                .collect()
        };
        assert_eq!(names(&pages), vec!["A", "C"]);
        target.no_autolink = true;
        let pages = [target.clone(), a, page("B2", "write"), c];
        assert_eq!(names(&pages), vec!["C"]);
        assert!(PageRef::from(&target).no_autolink);
    }

    #[test]
    fn longest_first_case_insensitive_word_boundaries() {
        let pages = [
            page("Home", ""),
            page("Home Server", ""),
            page("NOTES", ""),
            page("Pop!_OS", ""),
        ];
        let m = LinkMatcher::new(pages.iter());
        assert_eq!(
            linked(
                &m,
                "My home server runs Pop!_OS; see notes. Homes and homeserver don't link."
            ),
            vec!["home server", "Pop!_OS", "notes"]
        );
        assert_eq!(linked(&m, "HOME  server"), vec!["HOME  server"]);
        assert_eq!(linked(&m, "Home\nServer"), vec!["Home"]);
    }

    #[test]
    fn camel_case_and_aliases() {
        let mut p = page("WireGuard", "");
        p.aliases = vec!["wg".into()];
        let pages = [p, page("ProxmoxBackup", "")];
        let m = LinkMatcher::new(pages.iter());
        assert_eq!(
            linked(
                &m,
                "ProxmoxBackup via WG tunnel; ProxmoxBackupServer is different"
            ),
            vec!["ProxmoxBackup", "WG", "ProxmoxBackupServer"]
        );
        // The longer CamelCase word is its own (not-yet-created) WikiWord link,
        // not a link to the shorter `ProxmoxBackup` page.
        let l = m.find_links("ProxmoxBackupServer", None);
        assert_eq!(l.len(), 1);
        assert!(l[0].camel_case && l[0].page_id.is_none());
    }

    fn camel_links(m: &LinkMatcher, text: &str) -> Vec<(String, Option<Uuid>, bool)> {
        m.find_links(text, None)
            .into_iter()
            .map(|l| (text[l.start..l.end].to_string(), l.page_id, l.camel_case))
            .collect()
    }

    #[test]
    fn camel_case_word_detection() {
        for w in [
            "MyNewPage",
            "VivaldiFix",
            "VoodooPad",
            "Server2Setup",
            "Oz3DBot",
            "HomeServerSetup",
        ] {
            assert!(is_camel_case_word(w), "{w}");
        }
        for w in [
            "HTTP", "API", "URL", "ACMECORP", "Write", "Notes", "iPhone", "eBay", "macOS", "A1B2",
            "X", "My",
        ] {
            assert!(!is_camel_case_word(w), "{w}");
        }
    }

    #[test]
    fn camel_case_wikiwords_link_even_without_a_page() {
        let existing = page("VivaldiFix", "");
        let m = LinkMatcher::new([&existing]);
        let t = "Start MyNewPage then VivaldiFix and HomeServerSetup.";
        assert_eq!(
            camel_links(&m, t),
            vec![
                ("MyNewPage".into(), None, true),
                ("VivaldiFix".into(), Some(existing.id), false),
                ("HomeServerSetup".into(), None, true),
            ]
        );
        // Last word in the text, and at the very start.
        assert_eq!(linked(&m, "MyNewPage"), vec!["MyNewPage"]);
        // Non-WikiWords stay plain.
        assert!(linked(&m, "HTTP API URL ACMECORP Write Notes iPhone eBay macOS").is_empty());
        // Boundaries and skipped regions.
        let t = "xMyNewPage MyNewPage_x _MyNewPage Mynewpagexx http://example.com/MyNewPage                  bob@MyNewPage.com `MyNewPage` [[secret:abc|MyNewPage]] [[MyNewPage|MyNewPage]]\n```\nMyNewPage\n```\n(MyNewPage)";
        let got = linked(&m, t);
        assert_eq!(got, vec!["[[MyNewPage|MyNewPage]]", "MyNewPage"], "{got:?}");
    }

    #[test]
    fn camel_case_respects_existing_links_and_opt_outs() {
        let longer = page("MyNewPage Notes", "");
        let mut off = page("OptOutPage", "");
        off.no_autolink = true;
        let me = page("MyOwnWiki", "");
        let m = LinkMatcher::new([&longer, &off, &me]);
        // Existing multi-word title wins over the CamelCase prefix.
        let l = m.find_links("see MyNewPage Notes here", None);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].page_id, Some(longer.id));
        assert!(!l[0].camel_case);
        // A page that opted out of auto-linking is not CamelCase-linked either.
        assert!(m.find_links("OptOutPage", None).is_empty());
        assert_eq!(m.find_links("[[OptOutPage]]", None).len(), 1);
        // No self-link on the page's own WikiWord.
        assert!(m.find_links("MyOwnWiki", Some(me.id)).is_empty());
        // Per-page unlink and vault-wide ignore.
        let un = vec!["MYNEWPAGE".to_string()];
        assert!(m.find_links_with("MyNewPage", None, &un).is_empty());
        let rules = LinkRules {
            camelcase: true,
            ignored: vec!["mynewpage".into()],
        };
        assert!(m
            .find_links_ruled("MyNewPage OtherWiki", None, &[], &rules)
            .iter()
            .all(|l| l.target == "OtherWiki"));
        let off_rules = LinkRules {
            camelcase: false,
            ignored: vec![],
        };
        assert!(m
            .find_links_ruled("MyNewPage", None, &[], &off_rules)
            .is_empty());
        // Missing CamelCase words never create backlinks.
        assert!(
            backlinks_for([&longer, &off, &me, &page("Src", "MyNewPage")], longer.id).is_empty()
        );
    }

    #[test]
    fn skips_code_urls_and_existing_links() {
        let pages = [page("Server", ""), page("Index", "")];
        let m = LinkMatcher::new(pages.iter());
        let text = "Server\n```\nServer in code\n```\n`Server` inline https://example.com/Server \
                    [Server](https://x.example) <Server> Index";
        let l = m.find_links(text, None);
        let words: Vec<&str> = l.iter().map(|s| &text[s.start..s.end]).collect();
        assert_eq!(words, vec!["Server", "Index"]);
    }

    #[test]
    fn explicit_links_and_new_pages() {
        let pages = [page("Server", "")];
        let m = LinkMatcher::new(pages.iter());
        let text = "see [[server]] and [[Brand New Page]] and [[secret:abc|x]]";
        let l = m.find_links(text, None);
        assert_eq!(l.len(), 2);
        assert!(l[0].explicit && l[0].page_id == Some(pages[0].id));
        assert_eq!(l[1].page_id, None);
        assert_eq!(l[1].target, "Brand New Page");
    }

    #[test]
    fn excludes_self_and_reports_utf16() {
        let pages = [page("Café", ""), page("Notes", "")];
        let m = LinkMatcher::new(pages.iter());
        let text = "🔑 Café Notes";
        let l = m.find_links(text, Some(pages[1].id));
        assert_eq!(l.len(), 1);
        let u: Vec<u16> = text.encode_utf16().collect();
        assert_eq!(
            String::from_utf16(&u[l[0].start_utf16..l[0].end_utf16]).unwrap(),
            "Café"
        );
        assert_eq!(utf16_to_byte(text, l[0].start_utf16), Some(l[0].start));
        assert_eq!(utf16_to_byte(text, 1), None, "inside a surrogate pair");
        assert_eq!(utf16_to_byte(text, u.len()), Some(text.len()));
    }

    #[test]
    fn link_cache_is_incremental_and_clears() {
        let mut pages: HashMap<Uuid, Page> = HashMap::new();
        let target = page("Target", "");
        let src = page("Source", "see Target here");
        for p in [&target, &src] {
            pages.insert(p.id, p.clone());
        }
        let mut c = LinkCache::default();
        assert_eq!(c.backlink_ids(&pages, target.id), vec![src.id]);
        // Body-only edit: patched in place, graph kept.
        let mut edited = src.clone();
        edited.body_md = "nothing to see".into();
        c.page_changed(Some(&src), &edited);
        pages.insert(edited.id, edited.clone());
        assert!(c.graph.is_some() && c.matcher.is_some());
        assert!(c.backlink_ids(&pages, target.id).is_empty());
        // Rename: matcher + graph dropped, rebuilt on demand.
        let mut renamed = target.clone();
        renamed.display_name = "Goal".into();
        c.page_changed(Some(&target), &renamed);
        assert!(c.graph.is_none() && c.matcher.is_none());
        // Locking wipes everything.
        let _ = c.backlink_ids(&pages, target.id);
        c.has_detected_secrets(&edited);
        c.clear();
        assert!(c.graph.is_none() && c.matcher.is_none() && c.secret_flags.is_empty());
    }

    #[test]
    fn backlinks() {
        let a = page("Alpha", "links to Beta");
        let b = page("Beta", "nothing");
        let mut c = page("Gamma", "mentions beta but highlighting is off");
        c.should_highlight_links = false;
        let d = page("Delta", "explicit [[Beta]]");
        let pages = [a.clone(), b.clone(), c, d.clone()];
        let refs = backlinks_for(pages.iter(), b.id);
        let names: Vec<&str> = refs.iter().map(|r| r.display_name.as_str()).collect();
        assert_eq!(names, vec!["Alpha", "Delta"]);
    }

    #[test]
    fn search_ranks_and_masks_secrets() {
        let mut ix = SearchIndex::new();
        let mut a = page(
            "Router",
            "admin password: Sup3rSecret! on the router config page",
        );
        a.categories = vec!["network".into()];
        let mut b = page("Network Notes", "the router lives in the cupboard");
        b.aliases = vec!["LAN".into()];
        ix.upsert(&a);
        ix.upsert(&b);
        let hits = ix.search("router", 10);
        assert_eq!(hits[0].display_name, "Router");
        assert_eq!(hits.len(), 2);
        let hits = ix.search("password", 10);
        assert_eq!(hits.len(), 1);
        assert!(
            hits[0].snippet.contains(secrets::MASK),
            "{}",
            hits[0].snippet
        );
        assert!(!hits[0].snippet.contains("Sup3r"));
        assert!(
            ix.search("Sup3rSecret", 10).is_empty(),
            "secret values are not searchable"
        );
        assert_eq!(ix.search("lan", 10)[0].field, MatchField::Alias);
        assert_eq!(ix.search("network router", 10).len(), 2);
        assert!(ix.search("   ", 10).is_empty());
        ix.remove(a.id);
        assert_eq!(ix.len(), 1);
    }

    #[test]
    fn fences() {
        let t = "a\n```rust\nx\n```\nb\n~~~\nunterminated";
        let r = fenced_code_ranges(t);
        assert_eq!(r.len(), 2);
        assert_eq!(&t[r[0].clone()], "```rust\nx\n```\n");
        assert!(t[r[1].clone()].starts_with("~~~"));
    }
}
