//! Automatic secret / token detector.
//!
//! Scans page Markdown for things that look like credentials — provider API
//! keys, JWTs, `Authorization: Bearer` headers, PEM private keys, connection
//! strings with embedded passwords, `password = …` style assignments and
//! lone `user - password` / `user: password` account lines — so
//! the app can offer to move them into the page's encrypted Secrets drawer.
//!
//! The detector only ever returns byte ranges plus a **masked** preview; raw
//! values are never logged or included in [`SecretCandidate`].

use std::ops::Range;
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::model::{Page, PageSecret, SecretKind};
use crate::{Error, Result};

/// Mask used in previews and search snippets.
pub const MASK: &str = "••••••";

/// A detected, not-yet-extracted secret inside a page body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretCandidate {
    /// Byte offsets into the scanned text.
    pub start: usize,
    pub end: usize,
    /// The same span in UTF-16 code units (what JavaScript string indices use).
    pub start_utf16: usize,
    pub end_utf16: usize,
    pub kind: SecretKind,
    /// Smart label inferred from the surrounding lines (a heading such as
    /// `Example Billing`, or the `Service:` prefix), else the rule's label.
    pub suggested_label: String,
    pub masked_preview: String,
    /// Account name / e-mail found next to the secret.
    #[serde(default)]
    pub suggested_username: Option<String>,
    /// URL found next to the secret.
    #[serde(default)]
    pub suggested_url: Option<String>,
    /// SHA-256 hex of the secret value. Used for per-page "not a secret"
    /// dismissals so the value itself is never stored as metadata.
    #[serde(default)]
    pub fingerprint: String,
}

/// SHA-256 hex digest of a (secret) value.
pub fn fingerprint(value: &str) -> String {
    use std::fmt::Write as _;
    let digest = Sha256::digest(value.as_bytes());
    let mut out = String::with_capacity(64);
    for b in digest {
        let _ = write!(out, "{b:02x}");
    }
    out
}

struct Rule {
    priority: u8,
    re: Regex,
    /// Capture group holding the secret value (0 = whole match).
    group: usize,
    kind: SecretKind,
    label: &'static str,
    /// Use the assignment key as the label (`DB_PASSWORD = …`).
    key_group: Option<usize>,
}

fn rules() -> &'static [Rule] {
    static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
    RULES.get_or_init(|| {
        let r = |p: &str| Regex::new(p).expect("valid secret regex");
        vec![
            Rule {
                priority: 0,
                re: r(r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----.*?-----END [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----"),
                group: 0,
                kind: SecretKind::PrivateKey,
                label: "Private key",
                key_group: None,
            },
            Rule {
                priority: 1,
                re: r(r"(?i)\b(?:postgres(?:ql)?|mysql|mariadb|mongodb(?:\+srv)?|redis|rediss|amqps?|mssql|sqlserver|https?|ftps?|sftp|smtps?|ldaps?)://[^\s:/@]+:([^\s@/]+)@[^\s<>()\[\]]+"),
                group: 0,
                kind: SecretKind::ConnectionString,
                label: "Connection string",
                key_group: None,
            },
            Rule {
                priority: 2,
                re: r(r"\bsk-ant-[A-Za-z0-9_\-]{20,}"),
                group: 0,
                kind: SecretKind::ApiKey,
                label: "Anthropic API key",
                key_group: None,
            },
            Rule {
                priority: 2,
                re: r(r"\bsk-(?:proj-|svcacct-|admin-)?[A-Za-z0-9_\-]{20,}"),
                group: 0,
                kind: SecretKind::ApiKey,
                label: "OpenAI API key",
                key_group: None,
            },
            Rule {
                priority: 2,
                re: r(r"\b(?:sk|rk)_(?:live|test)_[0-9A-Za-z]{16,}"),
                group: 0,
                kind: SecretKind::ApiKey,
                label: "Stripe secret key",
                key_group: None,
            },
            Rule {
                priority: 2,
                re: r(r"\bgithub_pat_[A-Za-z0-9_]{22,}"),
                group: 0,
                kind: SecretKind::ApiKey,
                label: "GitHub token",
                key_group: None,
            },
            Rule {
                priority: 2,
                re: r(r"\bgh[pousr]_[A-Za-z0-9]{20,}"),
                group: 0,
                kind: SecretKind::ApiKey,
                label: "GitHub token",
                key_group: None,
            },
            Rule {
                priority: 2,
                re: r(r"\bxox[abposr]-[A-Za-z0-9\-]{10,}"),
                group: 0,
                kind: SecretKind::ApiKey,
                label: "Slack token",
                key_group: None,
            },
            Rule {
                priority: 2,
                re: r(r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b"),
                group: 0,
                kind: SecretKind::ApiKey,
                label: "AWS access key",
                key_group: None,
            },
            Rule {
                priority: 3,
                re: r(r"\beyJ[A-Za-z0-9_\-]{5,}\.eyJ[A-Za-z0-9_\-]{5,}\.[A-Za-z0-9_\-]*"),
                group: 0,
                kind: SecretKind::BearerToken,
                label: "JWT",
                key_group: None,
            },
            Rule {
                priority: 4,
                re: r(r"(?i)\bauthorization\s*:\s*bearer\s+([A-Za-z0-9\-._~+/]{8,}=*)"),
                group: 1,
                kind: SecretKind::BearerToken,
                label: "Bearer token",
                key_group: None,
            },
            Rule {
                priority: 5,
                re: r(concat!(
                    r"(?im)(?:^|[^A-Za-z0-9])(",
                    r"(?:[A-Za-z0-9]+[_.\-])*",
                    r"(?:password|passwd|passphrase|pwd|pass|secret|secret[_.\-]?key|client[_.\-]?secret",
                    r"|api[_.\-]?key|apikey|access[_.\-]?key|auth[_.\-]?token|access[_.\-]?token",
                    r"|refresh[_.\-]?token|token|private[_.\-]?key)",
                    r"(?:[_.\-][A-Za-z0-9]+)*",
                    r#")["']?\s*[:=]\s*("[^"\n]{4,}"|'[^'\n]{4,}'|[^\s"'`]{4,})"#
                )),
                group: 2,
                kind: SecretKind::GenericSecret,
                label: "Secret",
                key_group: Some(1),
            },
        ]
    })
}

/// `Service: user/password` on one line.
fn inline_creds_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?m)^[ \t]*(?:[-*+>][ \t]+)?[*_#]*([A-Za-z0-9][^\n:/@]{0,59}?)[ \t]*:[ \t]*([A-Za-z0-9_.@+\-]{2,64})/([^\s/]{8,128})",
        )
        .expect("valid regex")
    })
}

fn explicit_user_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:^|[^A-Za-z0-9])(?:user[ _-]?name|user|login|e-?mail|account|acct)[ \t]*[:=][ \t]*([^\s,;][^,;\n]*)")
            .expect("valid regex")
    })
}

fn email_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+\.[A-Za-z]{2,}").expect("valid regex")
    })
}

fn url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)https?://[^\s<>\]"'`)]+"#).expect("valid regex"))
}

/// Does `user/pass` from an inline `Service: user/pass` line look real?
fn plausible_inline_creds(user: &str, pass: &str) -> bool {
    // `docs: example.com/path-1234` or `date: 2026-12-11/abcd` are not credentials.
    if user.contains('.') && !user.contains('@') {
        return false;
    }
    if !user.chars().any(|c| c.is_alphabetic()) {
        return false;
    }
    let has_digit = pass.chars().any(|c| c.is_ascii_digit());
    let has_symbol = pass.chars().any(|c| "!@#$%^&*+=?~".contains(c));
    (has_digit || has_symbol) && pass.chars().any(|c| c.is_alphabetic()) && !is_placeholder(pass)
}

/// `Service: user - password` (dash separated, whitespace around the dash).
fn dash_creds_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?m)^[ \t]*(?:[-*+>][ \t]+)?[*_#]*([A-Za-z0-9][^\n:/@]{0,59}?)[ \t]*:[ \t]*([A-Za-z0-9_.@+\-]{2,64})[ \t]+[-–—][ \t]+(\S{6,128})",
        )
        .expect("valid regex")
    })
}

/// `Service - user - password` (no colon).
fn dash_label_creds_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?m)^[ \t]*(?:[-*+>][ \t]+)?[*_#]*([A-Za-z][^\n:/@\-–—]{0,59}?)[ \t]+[-–—][ \t]+([A-Za-z0-9_.@+]{2,64})[ \t]+[-–—][ \t]+(\S{6,128})",
        )
        .expect("valid regex")
    })
}

/// `user - password`, `user: password` or `user = password` alone on a line.
/// Groups: 1 = account, 2 = separator, 3 = password token.
fn account_line_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?m)^[ \t]*(?:[-*+>][ \t]+)?([A-Za-z0-9_.@+/\-]{1,64}?)([ \t]+[-–—][ \t]+|[ \t]*[:=][ \t]*)(\S{6,128})",
        )
        .expect("valid regex")
    })
}

/// Account names that are almost always followed by a password.
fn is_known_account(user: &str) -> bool {
    matches!(
        user.to_ascii_lowercase().as_str(),
        "admin"
            | "administrator"
            | "root"
            | "user"
            | "guest"
            | "support"
            | "sa"
            | "postgres"
            | "mysql"
            | "oracle"
            | "ubuntu"
            | "pi"
            | "ec2-user"
            | "centos"
            | "debian"
            | "sysadmin"
            | "superuser"
            | "operator"
            | "ops"
            | "ubnt"
            | "manager"
            | "backup"
            | "ftp"
            | "dbadmin"
            | "webadmin"
    )
}

/// Left-hand words that introduce ordinary values, never an account name.
fn is_non_account_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    is_generic_key(&k)
        || is_location_key(&k)
        || matches!(
            k.as_str(),
            "username"
                | "login"
                | "email"
                | "e-mail"
                | "account"
                | "note"
                | "notes"
                | "status"
                | "date"
                | "time"
                | "url"
                | "uri"
                | "link"
                | "server"
                | "host"
                | "hostname"
                | "ip"
                | "ipv4"
                | "ipv6"
                | "mac"
                | "port"
                | "version"
                | "ver"
                | "build"
                | "release"
                | "tag"
                | "commit"
                | "branch"
                | "ticket"
                | "issue"
                | "ref"
                | "meeting"
                | "file"
                | "path"
                | "dir"
                | "folder"
                | "phone"
                | "mobile"
                | "tel"
                | "fax"
                | "model"
                | "serial"
                | "sku"
                | "id"
                | "uuid"
                | "color"
                | "colour"
                | "title"
                | "subject"
                | "location"
                | "address"
                | "firmware"
                | "price"
                | "cost"
                | "total"
                | "size"
                | "type"
                | "name"
        )
}

fn shape_res() -> &'static [Regex] {
    static RES: OnceLock<Vec<Regex>> = OnceLock::new();
    RES.get_or_init(|| {
        [
            // Dates and ISO date-times.
            r"^\d{1,4}[-/.]\d{1,2}[-/.]\d{1,4}(?:[T ]\d{1,2}:\d{2}(?::\d{2})?(?:\.\d+)?(?:Z|[+-]\d{2}:?\d{2})?)?$",
            // Times and time ranges.
            r"^\d{1,2}:\d{2}",
            // Version numbers.
            r"^[vV]?\d+(?:\.\d+)+(?:[-+][0-9A-Za-z.\-]+)?$",
            // IPv4 (with port / prefix).
            r"^\d{1,3}(?:\.\d{1,3}){3}(?::\d+)?(?:/\d{1,2})?$",
            // IPv6.
            r"^[0-9A-Fa-f]{0,4}(?::[0-9A-Fa-f]{0,4}){2,7}$",
            // MAC address.
            r"^(?:[0-9A-Fa-f]{2}[:-]){5}[0-9A-Fa-f]{2}$",
            // UUID.
            r"^[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}$",
            // Hex colour.
            r"^#(?:[0-9A-Fa-f]{3}|[0-9A-Fa-f]{6}|[0-9A-Fa-f]{8})$",
            // Phone number.
            r"^\+?[\d().\-]{7,}$",
            // Ticket / issue keys such as ABC-1234.
            r"^[A-Z][A-Z0-9]{1,9}-\d+$",
            // A bare e-mail address.
            r"^[^@\s]+@[^@\s]+\.[A-Za-z]{2,}$",
            // A lower-case host / domain name.
            r"^(?:www\.)?(?:[a-z0-9-]+\.)+[a-z]{2,6}$",
        ]
        .iter()
        .map(|p| Regex::new(p).expect("valid regex"))
        .collect()
    })
}

/// Tokens that look like data rather than a password: dates, versions, IPs,
/// MAC addresses, UUIDs, URLs, paths, phone numbers, colours, ticket keys,
/// e-mail addresses, host names and existing `[[secret:…]]` references.
fn not_a_password_shape(token: &str) -> bool {
    // A quoted value (`"/var/www/html/"`) is judged by what is inside the quotes.
    let token = token.trim_matches(|c| c == '"' || c == '\'' || c == '`');
    token.contains("://")
        || looks_like_path(token)
        || token.contains("[[")
        || token.contains('\\')
        || token.starts_with(['/', '~'])
        || token.starts_with("./")
        || is_placeholder(token)
        || !token.chars().any(|c| c.is_alphabetic())
        || shape_res().iter().any(|re| re.is_match(token))
}

/// File-system paths: `/opt/…`, `~/…`, `./…`, `../…`, `C:\…` / `C:/…`, or a
/// relative path ending in `/` (`www/html/`).
fn looks_like_path(token: &str) -> bool {
    let b = token.as_bytes();
    token.starts_with(['/', '~'])
        || token.starts_with("./")
        || token.starts_with("../")
        || (b.len() >= 3
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && matches!(b[2], b'\\' | b'/'))
        || (token.len() > 1 && token.ends_with('/') && token.contains(|c: char| c.is_alphabetic()))
}

/// Config keys that name a directory or file location (`server.document-root`,
/// `document_root`, `webroot`, `root-dir`, `log.path`…), never an account. A
/// bare `root` is still an account name.
fn is_location_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    let parts: Vec<&str> = k
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|p| !p.is_empty())
        .collect();
    let compact: String = parts.concat();
    const LOCATION_WORDS: &[&str] = &["dir", "directory", "path", "folder", "file", "prefix"];
    const LOCATION_COMPOUNDS: &[&str] = &[
        "documentroot",
        "docroot",
        "webroot",
        "wwwroot",
        "serverroot",
        "siteroot",
        "approot",
        "rootdir",
        "rootpath",
        "basedir",
        "basepath",
        "homedir",
        "workdir",
        "datadir",
    ];
    if compact == "root" {
        return false;
    }
    LOCATION_COMPOUNDS.iter().any(|c| compact.ends_with(c))
        || parts.last().is_some_and(|last| {
            LOCATION_WORDS.contains(last) || (*last == "root" && parts.len() > 1)
        })
}

/// Character classes in a token: lower, upper, digit, symbol.
fn char_classes(token: &str) -> usize {
    let lower = token.chars().any(|c| c.is_lowercase());
    let upper = token.chars().any(|c| c.is_uppercase());
    let digit = token.chars().any(|c| c.is_ascii_digit());
    let symbol = token.chars().any(|c| !c.is_alphanumeric());
    [lower, upper, digit, symbol].iter().filter(|b| **b).count()
}

/// A password-like token: 8+ characters with 3+ character classes, or 10+
/// characters that keep switching between letters and digits/symbols.
fn strong_password(token: &str) -> bool {
    let n = token.chars().count();
    if n < 8 || not_a_password_shape(token) {
        return false;
    }
    let classes = char_classes(token);
    if classes >= 3 {
        return true;
    }
    let switches = token
        .chars()
        .map(char::is_alphabetic)
        .collect::<Vec<_>>()
        .windows(2)
        .filter(|w| w[0] != w[1])
        .count();
    classes == 2 && n >= 10 && switches >= 3
}

/// Contains a "real" symbol (not just the `-`, `_` and `.` found in names).
fn has_real_symbol(token: &str) -> bool {
    token
        .chars()
        .any(|c| !c.is_alphanumeric() && !matches!(c, '-' | '_' | '.'))
}

/// After a lone `user - password` token only an aside such as `(lab)` may follow.
fn account_tail_ok(rest: &str) -> bool {
    let line_end = rest.find('\n').unwrap_or(rest.len());
    let r = rest[..line_end]
        .trim_start_matches(['.', ',', ';', ')', ']'])
        .trim();
    r.is_empty() || r.starts_with(['(', '[', '<', '#'])
}

/// Lines skipped when looking for the heading above a credential: other
/// credentials, `[[secret:…]]` references, `key: value` details, URLs
/// and e-mail addresses.
fn is_detail_line(line: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"^[ \t]*(?:[-*+>][ \t]+)?[^\s:=]{1,40}(?:[ \t]+[-–—][ \t]+|[ \t]*[:=][ \t]*)\S")
            .expect("valid regex")
    });
    let bare = trim_md(line.trim_start_matches(['-', '*', '+', ' ', '\t']));
    line.contains("[[secret:")
        || re.is_match(line)
        || url_re().find(bare).is_some_and(|m| m.as_str() == bare)
        || email_re().find(bare).is_some_and(|m| m.as_str() == bare)
}

/// The heading a credential line belongs to: the nearest clean heading above
/// it in the same block, looking past other credential / detail lines.
fn heading_above(text: &str, line_start: usize) -> Option<String> {
    for (seen, line) in text[..line_start].lines().rev().enumerate() {
        if line.trim().is_empty() || seen >= 6 {
            return None;
        }
        if is_detail_line(line) {
            continue;
        }
        return clean_heading(line);
    }
    None
}

/// A neighbouring line (same block) already holds a `[[secret:…]]` reference.
fn secret_ref_nearby(text: &str, line_start: usize) -> bool {
    let above = text[..line_start]
        .lines()
        .rev()
        .take_while(|l| !l.trim().is_empty())
        .take(2)
        .any(|l| l.contains("[[secret:"));
    let below = text[line_start..]
        .lines()
        .skip(1)
        .take_while(|l| !l.trim().is_empty())
        .take(1)
        .any(|l| l.contains("[[secret:"));
    above || below
}

/// Does a password token from a `user - password` line look like a real
/// password rather than a word, number, date or URL?
fn plausible_dash_password(pass: &str) -> bool {
    if pass.chars().count() < 6 || is_placeholder(pass) || pass.contains("://") {
        return false;
    }
    let has_alpha = pass.chars().any(|c| c.is_alphabetic());
    let has_digit = pass.chars().any(|c| c.is_ascii_digit());
    let has_symbol = pass
        .chars()
        .any(|c| !c.is_alphanumeric() && !c.is_whitespace() && c != '-' && c != '_');
    // Plain words ("completed") and numbers ("2025", "12-11") are not passwords.
    has_alpha && (has_digit || has_symbol)
}

/// Is the username part sane (not a date / bare dash-joined number range)?
fn plausible_dash_user(user: &str) -> bool {
    let bytes_ok = user.chars().any(|c| c.is_alphanumeric());
    let is_date = user.split('-').count() == 3
        && user
            .split('-')
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
    bytes_ok && !is_date && !is_placeholder(user)
}

/// Labels that are really field names (`Password: a - b`), not a service.
fn is_field_label(label: &str) -> bool {
    let l = label.trim().to_ascii_lowercase();
    is_generic_key(&l)
        || matches!(
            l.as_str(),
            "user"
                | "username"
                | "user name"
                | "login"
                | "email"
                | "e-mail"
                | "account"
                | "note"
                | "notes"
                | "status"
                | "date"
                | "time"
                | "url"
                | "link"
        )
}

/// The text after the password must be empty or an aside like `(lab box)`,
/// so `Build: v1 - release2026 candidate` style prose is not picked up.
fn dash_tail_ok(rest: &str) -> bool {
    let r = rest
        .trim_start_matches(['.', ',', ';', ')', ']'])
        .trim_start_matches([' ', '\t']);
    let line_end = r.find('\n').unwrap_or(r.len());
    let r = r[..line_end].trim();
    r.is_empty()
        || r.starts_with(['(', '[', '<', '#'])
        || r.starts_with("- ")
        || r.starts_with("– ")
        || r.starts_with("— ")
}

/// Trim trailing sentence punctuation from a password token ending at `end`.
fn trimmed_pass_range(m: &regex::Match<'_>) -> Range<usize> {
    let trimmed = m.as_str().trim_end_matches(['.', ',', ';', ')', ']']);
    m.start()..m.start() + trimmed.len()
}

/// Context inferred from the lines around a secret.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Context {
    label: Option<String>,
    username: Option<String>,
    url: Option<String>,
}

fn trim_md(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || matches!(c, '*' | '_' | '`' | '<' | '>'))
}

fn clean_url(s: &str) -> String {
    s.trim_end_matches(['.', ',', ';', ':', '!', '?'])
        .to_string()
}

fn clean_username(v: &str) -> Option<String> {
    let raw = v.trim();
    if is_placeholder(raw)
        || matches!(
            raw.to_lowercase().as_str(),
            "user" | "username" | "email" | "login" | "account"
        )
    {
        return None;
    }
    let v = trim_md(raw).trim_matches(['"', '\'']).trim();
    if v.is_empty()
        || v.chars().count() > 100
        || v.contains("[[")
        || v.contains("://")
        || is_placeholder(v)
    {
        return None;
    }
    Some(v.to_string())
}

/// A short, clean heading/title line: `# Example Billing`, `**Example Billing**:`…
fn clean_heading(line: &str) -> Option<String> {
    let mut s = line.trim();
    s = s.trim_start_matches(['#', '>']).trim();
    for m in ["- ", "* ", "+ "] {
        if let Some(rest) = s.strip_prefix(m) {
            s = rest.trim();
        }
    }
    let s = trim_md(s).trim_end_matches(':');
    let s = trim_md(s).trim_end_matches(':').trim();
    if s.is_empty()
        || s.chars().count() > 60
        || s.split_whitespace().count() > 8
        || s.contains("://")
        || s.contains('@')
        || s.contains(':')
        || s.contains('=')
        || s.contains("[[")
        || s.ends_with(['.', ',', ';', '?', '!'])
        || !s.chars().any(|c| c.is_alphanumeric())
    {
        return None;
    }
    const GENERIC: &[&str] = &[
        "password",
        "passwords",
        "username",
        "user",
        "login",
        "email",
        "notes",
        "note",
        "secret",
        "secrets",
        "account",
        "credentials",
        "details",
    ];
    if GENERIC.contains(&s.to_lowercase().as_str()) {
        return None;
    }
    Some(s.to_string())
}

/// Mine the lines around the secret that starts at byte `start` of `text`:
/// the same line before the secret, then up to three non-blank lines above
/// it (a blank line ends the block so unrelated paragraphs never bleed in).
fn context_for(text: &str, start: usize) -> Context {
    let line_start = text[..start].rfind('\n').map_or(0, |i| i + 1);
    let prefix = &text[line_start..start];
    let mut explicit_user: Option<String> = None;
    let mut email_user: Option<String> = None;
    let mut url: Option<String> = None;
    let mut label: Option<String> = None;

    let mut scan = |line: &str, same_line: bool| {
        if url.is_none() {
            if let Some(m) = url_re().find_iter(line).last() {
                url = Some(clean_url(m.as_str()));
            }
        }
        if explicit_user.is_none() {
            if let Some(c) = explicit_user_re().captures_iter(line).last() {
                explicit_user = c.get(1).and_then(|m| clean_username(m.as_str()));
            }
        }
        let bare = trim_md(line.trim_start_matches(['-', '*', '+', ' ', '\t']));
        if email_user.is_none() {
            if same_line {
                email_user = email_re()
                    .find_iter(line)
                    .last()
                    .map(|m| m.as_str().to_string());
            } else if email_re().find(bare).is_some_and(|m| m.as_str() == bare) {
                email_user = Some(bare.to_string());
            }
        }
        if !same_line && label.is_none() {
            label = clean_heading(line);
        }
    };
    scan(prefix, true);
    let mut seen = 0;
    for line in text[..line_start].lines().rev() {
        if line.trim().is_empty() {
            break;
        }
        scan(line, false);
        seen += 1;
        if seen == 3 {
            break;
        }
    }
    Context {
        label,
        username: explicit_user.or(email_user),
        url,
    }
}

/// Keys that say nothing about *which* account a secret belongs to.
fn is_generic_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "password" | "passwd" | "pass" | "pwd" | "passphrase" | "secret" | "token" | "pin"
    )
}

fn cap_label(s: &str) -> String {
    s.chars().take(60).collect()
}

fn placeholder_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[\[secret:[^\]\n]*\]\]").expect("valid regex"))
}

/// Key suffixes that describe *metadata about* a secret, not the secret.
const NON_SECRET_SUFFIXES: &[&str] = &[
    "hint", "file", "path", "length", "len", "policy", "url", "uri", "name", "id", "type",
    "expiry", "expires", "ttl", "field", "prompt", "reset", "manager", "count", "min", "max",
];

fn kind_for_key(key: &str) -> SecretKind {
    let k = key.to_ascii_lowercase();
    if k.contains("private") {
        SecretKind::PrivateKey
    } else if k.contains("api") || k.contains("access_key") || k.contains("access-key") {
        SecretKind::ApiKey
    } else if k.contains("token") {
        SecretKind::BearerToken
    } else if k.contains("pass") || k.contains("pwd") {
        SecretKind::Password
    } else {
        SecretKind::GenericSecret
    }
}

/// `true` for obvious dummy values (`changeme`, `<token>`, `${API_KEY}`, `xxxx`…).
pub fn is_placeholder(value: &str) -> bool {
    let v = value
        .trim()
        .trim_matches(|c| c == '"' || c == '\'' || c == '`')
        .to_lowercase();
    if v.chars().count() < 4 {
        return true;
    }
    const WORDS: &[&str] = &[
        "changeme",
        "change_me",
        "change-me",
        "password",
        "passwd",
        "pass",
        "secret",
        "token",
        "example",
        "placeholder",
        "redacted",
        "none",
        "null",
        "nil",
        "true",
        "false",
        "todo",
        "tbd",
        "test",
        "dummy",
        "sample",
        "required",
        "optional",
        "string",
        "undefined",
        "hidden",
        "unknown",
        "your-key",
        "apikey",
        "api_key",
        "mypassword",
        "n/a",
    ];
    if WORDS.contains(&v.as_str()) {
        return true;
    }
    if (v.starts_with('<') && v.ends_with('>'))
        || v.starts_with("${")
        || v.starts_with("{{")
        || v.starts_with('$')
        || v.starts_with('%')
        || v.starts_with("[[secret:")
        || v.contains("environ")
        || v.contains("env.")
        || v.contains("getenv")
        || v.contains("...")
        || v.contains('…')
    {
        return true;
    }
    if v.contains("your")
        && (v.contains("here")
            || v.contains("token")
            || v.contains("key")
            || v.contains("password"))
    {
        return true;
    }
    if v.starts_with("example") || v.ends_with("_here") || v.ends_with("-here") {
        return true;
    }
    // xxxx, ****, ••••, ----, 0000
    let mut chars = v.chars();
    if let Some(first) = chars.next() {
        if chars.all(|c| c == first) {
            return true;
        }
    }
    v.chars().all(|c| "x*•.-_#".contains(c))
}

/// Masked preview of a secret value (never the full value).
pub fn mask_value(value: &str, kind: SecretKind) -> String {
    match kind {
        SecretKind::PrivateKey => format!("-----BEGIN PRIVATE KEY----- {MASK}"),
        SecretKind::ConnectionString => match value.find("://") {
            Some(i) => format!("{}://{MASK}", &value[..i]),
            None => MASK.to_string(),
        },
        _ => {
            let n = value.chars().count();
            if n >= 16 {
                let head: String = value.chars().take(4).collect();
                let tail: String = value.chars().skip(n - 2).collect();
                format!("{head}{MASK}{tail}")
            } else if n >= 10 {
                let head: String = value.chars().take(2).collect();
                format!("{head}{MASK}")
            } else {
                MASK.to_string()
            }
        }
    }
}

/// Ranges of already-extracted `[[secret:…]]` placeholders.
pub fn placeholder_ranges(text: &str) -> Vec<Range<usize>> {
    placeholder_re()
        .find_iter(text)
        .map(|m| m.range())
        .collect()
}

/// `(range, secret id, label)` for every `[[secret:<id>|<label>]]` placeholder.
pub fn secret_placeholders(text: &str) -> Vec<(Range<usize>, Uuid, String)> {
    placeholder_re()
        .find_iter(text)
        .filter_map(|m| {
            let inner = &text[m.start() + 9..m.end() - 2];
            let (id, label) = inner.split_once('|').unwrap_or((inner, ""));
            Uuid::parse_str(id.trim())
                .ok()
                .map(|u| (m.range(), u, label.to_string()))
        })
        .collect()
}

/// Build the placeholder token that replaces an extracted secret.
pub fn placeholder(id: Uuid, label: &str) -> String {
    format!("[[secret:{id}|{}]]", sanitize_label(label))
}

/// Labels live inside `[[secret:…|label]]`, so strip brackets, pipes and newlines.
pub fn sanitize_label(label: &str) -> String {
    let cleaned: String = label
        .chars()
        .map(|c| match c {
            '[' | ']' | '|' | '\n' | '\r' | '\t' => ' ',
            c => c,
        })
        .collect();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let cleaned: String = cleaned.chars().take(60).collect();
    if cleaned.is_empty() {
        "Secret".to_string()
    } else {
        cleaned
    }
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// One raw detection before context is attached.
struct Found {
    priority: u8,
    range: Range<usize>,
    kind: SecretKind,
    label: String,
    /// The label came from an assignment key (`DB_PASSWORD = …`).
    from_key: bool,
    /// `(service, username)` from an inline `Service: user/pass` line.
    inline: Option<(String, String)>,
    /// No heading was found: label it with the page title when there is one.
    needs_title: bool,
}

/// Scan `text` for secrets. Results are sorted by position and never overlap.
pub fn detect_secrets(text: &str) -> Vec<SecretCandidate> {
    detect_secrets_filtered(text, &[])
}

/// [`detect_secrets`], leaving out candidates whose SHA-256 fingerprint is in
/// `dismissed` (a page's "not a secret" list).
pub fn detect_secrets_filtered(text: &str, dismissed: &[String]) -> Vec<SecretCandidate> {
    detect_impl(text, dismissed, None)
}

/// [`detect_secrets_filtered`] for a page: a lone `user - password` line
/// with no heading above it is labelled with the page `title`.
pub fn detect_secrets_titled(
    text: &str,
    dismissed: &[String],
    title: &str,
) -> Vec<SecretCandidate> {
    detect_impl(text, dismissed, Some(title))
}

fn detect_impl(text: &str, dismissed: &[String], title: Option<&str>) -> Vec<SecretCandidate> {
    let placeholders = placeholder_ranges(text);
    let overlaps = |a: &Range<usize>, b: &Range<usize>| a.start < b.end && b.start < a.end;
    let mut found: Vec<Found> = Vec::new();
    for rule in rules() {
        for caps in rule.re.captures_iter(text) {
            let Some(m) = caps.get(rule.group) else {
                continue;
            };
            let mut range = m.range();
            let mut value = m.as_str();
            // Strip surrounding quotes from assignment values.
            if value.len() >= 2
                && ((value.starts_with('"') && value.ends_with('"'))
                    || (value.starts_with('\'') && value.ends_with('\'')))
            {
                range = range.start + 1..range.end - 1;
                value = &text[range.clone()];
            } else if rule.key_group.is_some() {
                // Unquoted assignment: drop trailing list punctuation.
                let trimmed = value.trim_end_matches([',', ';']);
                range = range.start..range.start + trimmed.len();
                value = trimmed;
            }
            let (kind, label) = match rule.key_group.and_then(|g| caps.get(g)) {
                Some(key) => {
                    let k = key.as_str();
                    let lower = k.to_ascii_lowercase();
                    let last = lower.rsplit(['_', '-', '.']).next().unwrap_or("");
                    if lower.len() != last.len() && NON_SECRET_SUFFIXES.contains(&last) {
                        continue;
                    }
                    (kind_for_key(k), k.to_string())
                }
                None => (rule.kind, rule.label.to_string()),
            };
            if rule.kind == SecretKind::ConnectionString {
                let pw = caps.get(1).map(|p| p.as_str()).unwrap_or("");
                if is_placeholder(pw) {
                    continue;
                }
            } else if rule.key_group.is_some() && is_placeholder(value) {
                continue;
            }
            if value.trim().is_empty() || placeholders.iter().any(|p| overlaps(p, &range)) {
                continue;
            }
            found.push(Found {
                priority: rule.priority,
                range,
                kind,
                label,
                from_key: rule.key_group.is_some(),
                inline: None,
                needs_title: false,
            });
        }
    }
    // `Service: user/password` (lowest priority: explicit keys win).
    for caps in inline_creds_re().captures_iter(text) {
        let (Some(svc), Some(user), Some(pass)) = (caps.get(1), caps.get(2), caps.get(3)) else {
            continue;
        };
        let mut range = pass.range();
        let trimmed = pass.as_str().trim_end_matches(['.', ',', ';', ')', ']']);
        range.end = range.start + trimmed.len();
        if text[range.end..].starts_with('/')
            || trimmed.chars().count() < 8
            || !plausible_inline_creds(user.as_str(), trimmed)
            || placeholders.iter().any(|p| overlaps(p, &range))
        {
            continue;
        }
        let service = trim_md(svc.as_str()).trim_end_matches(':').trim();
        if service.is_empty() {
            continue;
        }
        found.push(Found {
            priority: 6,
            range,
            kind: SecretKind::Password,
            label: service.to_string(),
            from_key: false,
            inline: Some((service.to_string(), user.as_str().to_string())),
            needs_title: false,
        });
    }
    // `Service: user - password`, `Service - user - password`, and
    // `user - password` under a label line (lowest priority).
    {
        let push_dash = |found: &mut Vec<Found>, service: &str, user: &str, range: Range<usize>| {
            found.push(Found {
                priority: 7,
                range,
                kind: SecretKind::Password,
                label: service.to_string(),
                from_key: false,
                inline: Some((service.to_string(), user.to_string())),
                needs_title: false,
            });
        };
        let ok = |range: &Range<usize>, user: &str, service: &str| {
            let pass = &text[range.clone()];
            plausible_dash_password(pass)
                && plausible_dash_user(user)
                && !service.is_empty()
                && !is_field_label(service)
                && dash_tail_ok(&text[range.end..])
                && !placeholders.iter().any(|p| overlaps(p, range))
        };
        for caps in dash_creds_re().captures_iter(text) {
            let (Some(svc), Some(user), Some(pass)) = (caps.get(1), caps.get(2), caps.get(3))
            else {
                continue;
            };
            let range = trimmed_pass_range(&pass);
            let service = trim_md(svc.as_str()).trim_end_matches(':').trim();
            if ok(&range, user.as_str(), service) {
                push_dash(&mut found, service, user.as_str(), range);
            }
        }
        for caps in dash_label_creds_re().captures_iter(text) {
            let (Some(svc), Some(user), Some(pass)) = (caps.get(1), caps.get(2), caps.get(3))
            else {
                continue;
            };
            let range = trimmed_pass_range(&pass);
            let service = trim_md(svc.as_str()).trim();
            if ok(&range, user.as_str(), service) {
                push_dash(&mut found, service, user.as_str(), range);
            }
        }
        // `user - password` / `user: password` on its own line. The label is
        // the heading above it (looking past sibling credential lines), else
        // the page title.
        for caps in account_line_re().captures_iter(text) {
            let (Some(user), Some(sep), Some(pass)) = (caps.get(1), caps.get(2), caps.get(3))
            else {
                continue;
            };
            let range = trimmed_pass_range(&pass);
            let token = &text[range.clone()];
            let user = user.as_str();
            if placeholders.iter().any(|p| overlaps(p, &range))
                || !account_tail_ok(&text[range.end..])
                || !(plausible_dash_user(user)
                    || (user.chars().count() < 4 && user.chars().all(char::is_alphanumeric)))
                || is_non_account_key(user)
                || not_a_password_shape(token)
            {
                continue;
            }
            let line_start = caps.get(0).map_or(0, |m| m.start());
            let is_dash = sep.as_str().trim().starts_with(['-', '–', '—']);
            let heading = heading_above(text, line_start);
            // `service/user`: the service names the secret when nothing else does.
            let (service, account) = match user.split_once('/') {
                Some((s, u)) if !s.is_empty() && !u.is_empty() && !user.contains('@') => {
                    (Some(s.to_string()), u)
                }
                _ => (None, user),
            };
            let known = is_known_account(account);
            let near = secret_ref_nearby(text, line_start);
            let strong = strong_password(token);
            let weak = plausible_dash_password(token);
            let accept = (strong && has_real_symbol(token))
                || (strong && (known || near))
                || (weak && known)
                || (is_dash && weak && heading.is_some());
            if !accept {
                continue;
            }
            let label = heading.clone().or(service);
            found.push(Found {
                priority: 7,
                range,
                kind: SecretKind::Password,
                label: label.clone().unwrap_or_else(|| "Password".to_string()),
                from_key: false,
                inline: Some((
                    label.clone().unwrap_or_else(|| "Password".to_string()),
                    account.to_string(),
                )),
                needs_title: label.is_none(),
            });
        }
    }
    found.sort_by_key(|f| (f.priority, f.range.start));
    let mut accepted: Vec<Found> = Vec::new();
    for f in found {
        if accepted.iter().all(|a| !overlaps(&a.range, &f.range)) {
            accepted.push(f);
        }
    }
    accepted.sort_by_key(|f| f.range.start);
    // Whatever rule produced a span, an already-extracted `[[secret:…]]`
    // placeholder (or any part of one) is never a new secret.
    accepted.retain(|f| !placeholders.iter().any(|p| overlaps(p, &f.range)));
    accepted
        .into_iter()
        .filter_map(|f| {
            let value = &text[f.range.clone()];
            let fp = fingerprint(value);
            if dismissed.iter().any(|d| d.eq_ignore_ascii_case(&fp)) {
                return None;
            }
            let ctx = context_for(text, f.range.start);
            let title = title
                .map(|s| sanitize_label(s.trim()))
                .filter(|s| f.needs_title && !s.is_empty() && s != "Secret");
            let (label, username) = match f.inline {
                Some((service, user)) => (title.unwrap_or(service), Some(user)),
                None => {
                    let label = match (f.from_key, ctx.label.as_deref()) {
                        (true, Some(h)) if is_generic_key(&f.label) => h.to_string(),
                        (true, Some(h)) => format!("{h} – {}", f.label),
                        _ => f.label.clone(),
                    };
                    (label, ctx.username.clone())
                }
            };
            Some(SecretCandidate {
                start_utf16: utf16_len(&text[..f.range.start]),
                end_utf16: utf16_len(&text[..f.range.end]),
                masked_preview: mask_value(value, f.kind),
                start: f.range.start,
                end: f.range.end,
                kind: f.kind,
                suggested_label: cap_label(&label),
                suggested_username: username,
                suggested_url: ctx.url,
                fingerprint: fp,
            })
        })
        .collect()
}

/// `text` with every detected (unextracted) secret replaced by [`MASK`].
pub fn mask_secrets(text: &str) -> String {
    let cands = detect_secrets(text);
    if cands.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    for c in cands {
        out.push_str(&text[pos..c.start]);
        out.push_str(MASK);
        pos = c.end;
    }
    out.push_str(&text[pos..]);
    out
}

/// User-edited details for a secret being moved out of a page. Anything left
/// `None` falls back to the candidate's suggestion.
#[derive(Default, Deserialize)]
pub struct SecretMeta {
    pub label: Option<String>,
    pub kind: Option<SecretKind>,
    pub username: Option<String>,
    pub url: Option<String>,
    pub notes: Option<String>,
    /// Edited secret value (defaults to the text span in the page).
    pub value: Option<Zeroizing<String>>,
}

fn non_empty(s: Option<&str>) -> Option<String> {
    s.map(str::trim).filter(|v| !v.is_empty()).map(String::from)
}

/// Move `candidate` out of `page.body_md` into a new [`PageSecret`], leaving a
/// `[[secret:<id>|<label>]]` placeholder in place of *only* the secret value;
/// the surrounding service name / username lines stay in the note. Fails if
/// the page text changed since the scan (the candidate must still be detected
/// at the same span).
pub fn extract_from_page(
    page: &mut Page,
    candidate: &SecretCandidate,
    label: &str,
) -> Result<PageSecret> {
    extract_from_page_with(page, candidate, &SecretMeta::default(), label)
}

/// [`extract_from_page`] with user-edited metadata (label, username, URL,
/// notes, kind and value).
pub fn extract_from_page_with(
    page: &mut Page,
    candidate: &SecretCandidate,
    meta: &SecretMeta,
    label: &str,
) -> Result<PageSecret> {
    let current = detect_secrets(&page.body_md);
    let still_there = current
        .iter()
        .any(|c| c.start == candidate.start && c.end == candidate.end && c.kind == candidate.kind);
    if !still_there {
        return Err(Error::Invalid(
            "the page changed since it was scanned — please scan again".into(),
        ));
    }
    let label = non_empty(meta.label.as_deref())
        .or_else(|| non_empty(Some(label)))
        .unwrap_or_else(|| candidate.suggested_label.clone());
    let label = sanitize_label(&label);
    let original = Zeroizing::new(page.body_md[candidate.start..candidate.end].to_string());
    let value = meta
        .value
        .as_ref()
        .filter(|v| !v.is_empty())
        .unwrap_or(&original);
    let mut secret = PageSecret::new(page.id, &label, meta.kind.unwrap_or(candidate.kind), value);
    secret.username = non_empty(meta.username.as_deref()).or_else(|| {
        if meta.username.is_none() {
            candidate.suggested_username.clone()
        } else {
            None
        }
    });
    secret.url = non_empty(meta.url.as_deref()).or_else(|| {
        if meta.url.is_none() {
            candidate.suggested_url.clone()
        } else {
            None
        }
    });
    secret.notes = meta.notes.clone().unwrap_or_default();
    page.body_md.replace_range(
        candidate.start..candidate.end,
        &placeholder(secret.id, &label),
    );
    Ok(secret)
}

/// Whether `body` holds a `[[secret:<id>|label]]` reference to secret `id`.
pub fn body_links_secret(body: &str, id: Uuid) -> bool {
    placeholder_re().find_iter(body).any(|m| {
        m.as_str()
            .strip_prefix("[[secret:")
            .and_then(|r| r.split('|').next())
            .and_then(|r| r.trim_end_matches("]]").parse::<Uuid>().ok())
            == Some(id)
    })
}

/// What the Secrets drawer pre-fills when the user moves a highlighted
/// block of text to Secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SelectionSuggestion {
    pub label: String,
    pub kind: SecretKind,
    pub username: Option<String>,
    pub url: Option<String>,
    /// The part of the selection that is the secret.
    pub value: String,
    /// UTF-16 offsets of `value` inside the selection.
    pub value_start_utf16: usize,
    pub value_end_utf16: usize,
}

/// Interpret selected text for "Move selection to Secret".
///
/// The secret is always the *whole* selection, trimmed only of leading and
/// trailing whitespace: a multi-word passphrase or a block of lines is one
/// value, never just its last word. The detector and the surrounding lines
/// are used only to pre-fill the label, username, URL and kind. Offsets
/// (UTF-16) are relative to `selection` as given.
pub fn suggest_from_selection(selection: &str) -> SelectionSuggestion {
    let mut s = suggest_parts(selection);
    let lead = selection.len() - selection.trim_start().len();
    let value = selection.trim();
    s.value = value.to_string();
    s.value_start_utf16 = utf16_len(&selection[..lead]);
    s.value_end_utf16 = utf16_len(&selection[..lead + value.len()]);
    s
}

/// Label, kind, username and URL hints for a selection (the `value` fields
/// describe only the narrowed token and are overridden by the caller).
fn suggest_parts(selection: &str) -> SelectionSuggestion {
    let text = selection.trim_matches(|c: char| c == '\n' || c == '\r');
    let build = |range: Range<usize>, kind: SecretKind, label: String| {
        let ctx = context_for(text, range.start);
        let generic = label.is_empty() || is_generic_key(&label);
        SelectionSuggestion {
            label: match (generic, ctx.label) {
                (true, Some(h)) => h,
                (true, None) if label.is_empty() => "Secret".to_string(),
                _ => label,
            },
            kind,
            username: ctx.username,
            url: ctx.url,
            value: text[range.clone()].to_string(),
            value_start_utf16: utf16_len(&text[..range.start]),
            value_end_utf16: utf16_len(&text[..range.end]),
        }
    };
    if let Some(c) = detect_secrets(text).into_iter().next() {
        let mut s = build(c.start..c.end, c.kind, c.suggested_label.clone());
        s.label = c.suggested_label;
        s.username = c.suggested_username;
        s.url = c.suggested_url;
        return s;
    }
    // Fallback: the last non-empty line.
    let mut line_start = 0;
    let mut last = (0, text.len());
    for line in text.split('\n') {
        if !line.trim().is_empty() {
            last = (line_start, line_start + line.len());
        }
        line_start += line.len() + 1;
    }
    let line = &text[last.0..last.1];
    // `key: value` / `key = value`
    let mut label = String::new();
    let mut value_from = last.0 + (line.len() - line.trim_start().len());
    if let Some(i) = line.find([':', '=']) {
        let key = trim_md(&line[..i]);
        let rest_off = i + 1 + (line[i + 1..].len() - line[i + 1..].trim_start().len());
        if !key.is_empty() && key.chars().count() <= 40 && rest_off < line.len() {
            label = key.to_string();
            value_from = last.0 + rest_off;
        }
    }
    let rest = text[value_from..last.1].trim_end();
    // Inside `user/pass`, the secret is what follows the slash.
    let token_start = rest.rfind(|c: char| c.is_whitespace()).map_or(0, |i| i + 1);
    let token = &rest[token_start..];
    let token_start = if let Some(slash) = token.find('/').filter(|_| !token.contains("://")) {
        token_start + slash + 1
    } else {
        token_start
    };
    let (vs, ve) = if value_from + token_start < last.1 && label.is_empty() {
        (value_from + token_start, value_from + rest.len())
    } else {
        (value_from, value_from + rest.len())
    };
    let kind = if label.to_lowercase().contains("pass") || label.is_empty() {
        SecretKind::Password
    } else {
        kind_for_key(&label)
    };
    build(vs..ve, kind, label)
}

#[cfg(test)]
mod label_tests {
    use super::*;

    /// A label is copied from the text as written: the first character is
    /// never trimmed, whichever way the key is formatted.
    #[test]
    fn labels_keep_their_first_character() {
        for text in [
            "APPLE_CERTIFICATE_PASSWORD: hunter2xyz!",
            "APPLE_CERTIFICATE_PASSWORD=hunter2xyz!",
            "- APPLE_CERTIFICATE_PASSWORD: hunter2xyz!",
            "**APPLE_CERTIFICATE_PASSWORD**: hunter2xyz!",
            "\"APPLE_CERTIFICATE_PASSWORD\": \"hunter2xyz!\"",
            "\nAPPLE_CERTIFICATE_PASSWORD: hunter2xyz!\n",
            "Developer ID\nAPPLE_CERTIFICATE_PASSWORD\nhunter2xyz!",
        ] {
            assert_eq!(
                suggest_from_selection(text).label,
                "APPLE_CERTIFICATE_PASSWORD",
                "{text:?}"
            );
        }
        assert_eq!(
            detect_secrets("APPLE_CERTIFICATE_PASSWORD: hunter2xyz!")[0].suggested_label,
            "APPLE_CERTIFICATE_PASSWORD"
        );
        // A selection that starts one character late yields a label that starts late: the text decides.
        assert_eq!(
            suggest_from_selection("PPLE_CERTIFICATE_PASSWORD: hunter2xyz!").label,
            "PPLE_CERTIFICATE_PASSWORD"
        );
        assert_eq!(
            sanitize_label("APPLE_CERTIFICATE_PASSWORD"),
            "APPLE_CERTIFICATE_PASSWORD"
        );
        assert_eq!(
            placeholder(Uuid::nil(), " A [b]|c "),
            "[[secret:00000000-0000-0000-0000-000000000000|A b c]]"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(text: &str) -> Vec<SecretKind> {
        detect_secrets(text).into_iter().map(|c| c.kind).collect()
    }

    fn values(text: &str) -> Vec<String> {
        detect_secrets(text)
            .into_iter()
            .map(|c| text[c.start..c.end].to_string())
            .collect()
    }

    #[test]
    fn provider_keys() {
        let t = "openai sk-proj-abcdefghijklmnopqrstuvwx1234 and anthropic sk-ant-api03-abcdefghijklmnopqrstuv";
        let c = detect_secrets(t);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].suggested_label, "OpenAI API key");
        assert_eq!(c[1].suggested_label, "Anthropic API key");
        assert_eq!(
            kinds("ghp_abcdefghijklmnopqrstuvwxyz0123456789"),
            vec![SecretKind::ApiKey]
        );
        assert_eq!(
            kinds("github_pat_11ABCDEFG0123456789_abcdefghijklmnop"),
            vec![SecretKind::ApiKey]
        );
        assert_eq!(
            kinds("gho_abcdefghijklmnopqrstuvwx"),
            vec![SecretKind::ApiKey]
        );
        assert_eq!(
            kinds("slack xoxb-1234567890-abcdefghij"),
            vec![SecretKind::ApiKey]
        );
        assert_eq!(
            kinds("xoxp-1234567890-abcdefghij"),
            vec![SecretKind::ApiKey]
        );
        assert_eq!(
            values("aws AKIAABCDEFGHIJKLMNOP done"),
            vec!["AKIAABCDEFGHIJKLMNOP"]
        );
        assert_eq!(
            kinds("stripe sk_live_abcdefghijklmnop1234"),
            vec![SecretKind::ApiKey]
        );
        assert!(detect_secrets("AKIA123 is too short, sk-short too").is_empty());
    }

    #[test]
    fn jwt_and_bearer() {
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0In0.c2lnbmF0dXJlX2hlcmU";
        assert_eq!(values(&format!("token {jwt} end")), vec![jwt.to_string()]);
        let t = "curl -H 'Authorization: Bearer abc123def456ghi789' https://api.example";
        let c = detect_secrets(t);
        assert_eq!(c.len(), 1);
        assert_eq!(&t[c[0].start..c[0].end], "abc123def456ghi789");
        assert_eq!(c[0].kind, SecretKind::BearerToken);
        // JWT inside a bearer header is reported once.
        assert_eq!(
            detect_secrets(&format!("Authorization: Bearer {jwt}")).len(),
            1
        );
    }

    #[test]
    fn pem_private_keys() {
        let t = "key:\n-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAA\nAAAA\n-----END OPENSSH PRIVATE KEY-----\nafter";
        let c = detect_secrets(t);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].kind, SecretKind::PrivateKey);
        assert!(t[c[0].start..c[0].end].ends_with("PRIVATE KEY-----"));
        assert!(!c[0].masked_preview.contains("b3Bl"));
        assert!(
            detect_secrets("-----BEGIN PUBLIC KEY-----\nabc\n-----END PUBLIC KEY-----").is_empty()
        );
    }

    #[test]
    fn connection_strings() {
        assert_eq!(
            values("db postgres://app:S3cretPw@db.local:5432/app now"),
            vec!["postgres://app:S3cretPw@db.local:5432/app"]
        );
        assert_eq!(
            kinds("mysql://root:hunter22@10.0.0.2/x"),
            vec![SecretKind::ConnectionString]
        );
        assert_eq!(
            kinds("redis://default:abcd1234@cache:6379"),
            vec![SecretKind::ConnectionString]
        );
        assert_eq!(
            kinds("https://bob:pa55word1@git.example.com/repo"),
            vec![SecretKind::ConnectionString]
        );
        assert!(detect_secrets("postgres://user:password@localhost/db").is_empty());
        assert!(detect_secrets("https://example.com/path").is_empty());
        let c = detect_secrets("postgres://app:S3cretPw@db.local/app");
        assert_eq!(c[0].masked_preview, format!("postgres://{MASK}"));
    }

    #[test]
    fn key_value_assignments() {
        let t = "DB_PASSWORD=Tr0ub4dor&3x\napi_key: 'abcd1234efgh'\nsecret_key = \"q9w8e7r6\"\ntoken=zzz111yyy222\nMyGov password: Hunter2!";
        let c = detect_secrets(t);
        let vals: Vec<&str> = c.iter().map(|c| &t[c.start..c.end]).collect();
        assert_eq!(
            vals,
            vec![
                "Tr0ub4dor&3x",
                "abcd1234efgh",
                "q9w8e7r6",
                "zzz111yyy222",
                "Hunter2!"
            ]
        );
        assert_eq!(c[0].suggested_label, "DB_PASSWORD");
        assert_eq!(c[0].kind, SecretKind::Password);
        assert_eq!(c[1].kind, SecretKind::ApiKey);
        assert_eq!(c[3].kind, SecretKind::BearerToken);
    }

    #[test]
    fn placeholders_are_ignored() {
        for t in [
            "password = changeme",
            "api_key: your_token_here",
            "token=xxx",
            "token=xxxxxxxx",
            "token: <token>",
            "password: ${DB_PASSWORD}",
            "secret_key = os.environ['X']",
            "password: ********",
            "password_hint: my dog's name",
            "Password Manager: Bitwarden",
            "bypass: enabled-for-all",
            "token=YOUR-API-KEY-HERE",
        ] {
            assert!(
                detect_secrets(t).is_empty(),
                "{t:?} -> {:?}",
                detect_secrets(t)
            );
        }
    }

    #[test]
    fn extracted_placeholders_are_skipped() {
        let id = Uuid::new_v4();
        let t = format!("see [[secret:{id}|DB password]] and token=abcd9876zz");
        let c = detect_secrets(&t);
        assert_eq!(c.len(), 1);
        assert_eq!(&t[c[0].start..c[0].end], "abcd9876zz");
        let ph = secret_placeholders(&t);
        assert_eq!(ph.len(), 1);
        assert_eq!(ph[0].1, id);
        assert_eq!(ph[0].2, "DB password");
    }

    #[test]
    fn utf16_offsets_and_masking() {
        let t = "🔑 café token=abcd1234wxyz";
        let c = &detect_secrets(t)[0];
        let u16: Vec<u16> = t.encode_utf16().collect();
        assert_eq!(
            String::from_utf16(&u16[c.start_utf16..c.end_utf16]).unwrap(),
            "abcd1234wxyz"
        );
        assert_eq!(mask_secrets(t), format!("🔑 café token={MASK}"));
        assert!(!c.masked_preview.contains("1234wx"));
        assert_eq!(
            mask_value("abcdefghijklmnopqrstuv", SecretKind::ApiKey),
            format!("abcd{MASK}uv")
        );
        assert_eq!(mask_value("short", SecretKind::Password), MASK);
    }

    #[test]
    fn extraction_replaces_span() {
        let mut p = Page::new("Server", "root password: Sup3rSecret!\nmore text");
        let c = detect_secrets(&p.body_md)[0].clone();
        let s = extract_from_page(&mut p, &c, "Root pw | [x]").unwrap();
        assert_eq!(s.value.as_str(), "Sup3rSecret!");
        assert_eq!(s.label, "Root pw x");
        assert_eq!(s.page_id, p.id);
        assert_eq!(
            p.body_md,
            format!("root password: [[secret:{}|Root pw x]]\nmore text", s.id)
        );
        assert!(detect_secrets(&p.body_md).is_empty());
        // Stale candidate is refused.
        assert!(extract_from_page(&mut p, &c, "again").is_err());
    }

    fn only(text: &str) -> SecretCandidate {
        let c = detect_secrets(text);
        assert_eq!(c.len(), 1, "{text:?} -> {c:?}");
        c.into_iter().next().unwrap()
    }

    #[test]
    fn context_heading_email_and_password_block() {
        let t = "Example Billing\nbilling@example.com\npassword: fake-pass-1234\n";
        let c = only(t);
        assert_eq!(&t[c.start..c.end], "fake-pass-1234");
        assert_eq!(c.suggested_label, "Example Billing");
        assert_eq!(c.suggested_username.as_deref(), Some("billing@example.com"));
        assert_eq!(c.suggested_url, None);
        assert_eq!(c.fingerprint, fingerprint("fake-pass-1234"));
        assert_eq!(c.fingerprint.len(), 64);
    }

    #[test]
    fn context_markdown_heading_url_and_explicit_user() {
        let t = "# Example Portal\nURL: https://portal.example.com/login.\nUsername: demo-user\nPassword: fake-pass-1234";
        let c = only(t);
        assert_eq!(c.suggested_label, "Example Portal");
        assert_eq!(c.suggested_username.as_deref(), Some("demo-user"));
        assert_eq!(
            c.suggested_url.as_deref(),
            Some("https://portal.example.com/login")
        );
        // An explicit key beats a bare e-mail line, nearest heading wins.
        let t = "**Example Mail**\nother@example.com\nlogin: explicit@example.com\npass: fake-pass-1234";
        let c = only(t);
        assert_eq!(c.suggested_label, "Example Mail");
        assert_eq!(
            c.suggested_username.as_deref(),
            Some("explicit@example.com")
        );
    }

    #[test]
    fn context_inline_service_user_pass() {
        let t = "- SyncTool: admin/fake-pass-9999 (lab box)";
        let c = only(t);
        assert_eq!(&t[c.start..c.end], "fake-pass-9999");
        assert_eq!(c.suggested_label, "SyncTool");
        assert_eq!(c.suggested_username.as_deref(), Some("admin"));
        assert_eq!(c.kind, SecretKind::Password);
        // Explicit password keys still win over the inline form.
        let t = "Example Router: password: admin/fake-pass-9999";
        let c = only(t);
        assert_eq!(&t[c.start..c.end], "admin/fake-pass-9999");
        // Paths, dates and short values are not credentials.
        for t in [
            "Docs: example.com/getting-started-1",
            "Date: 2026-12-11/abcd1234",
            "Layout: src/components",
            "Ratio: 3/4",
            "Link: https://example.com/path-12345678",
            "Notes: foo/barbazqux",
        ] {
            assert!(detect_secrets(t).is_empty(), "{t:?}");
        }
    }

    #[test]
    fn dash_separated_service_user_pass() {
        // Colon form with wide spacing around the dash.
        let t = "ExampleTelco: 0400123456  -  Zq3Fake8";
        let c = only(t);
        assert_eq!(&t[c.start..c.end], "Zq3Fake8");
        assert_eq!(c.suggested_label, "ExampleTelco");
        assert_eq!(c.suggested_username.as_deref(), Some("0400123456"));
        assert_eq!(c.kind, SecretKind::Password);
        assert!(!c.masked_preview.contains("Zq3Fake8"));
        // Single spaces, en/em dashes, bullets and trailing asides.
        for (t, pass) in [
            ("ExampleTelco: 0400123456 - Zq3Fake8", "Zq3Fake8"),
            ("- ExampleTelco: 0400123456 – Zq3Fake8", "Zq3Fake8"),
            (
                "* **ExampleTelco**: 0400123456 — Zq3Fake8 (phone)",
                "Zq3Fake8",
            ),
            ("Router: admin - Xy7#kLm2", "Xy7#kLm2"),
            ("Mail: me@example.com - Tq-Pass_77x.", "Tq-Pass_77x"),
        ] {
            let c = only(t);
            assert_eq!(&t[c.start..c.end], pass, "{t:?}");
        }
        // Several lines each yield one candidate, replacing only the password.
        let t = "ExampleTelco: 0400123456  -  Zq3Fake8\nOther: 0400123457  -  7zQwEr4T\n";
        let v = detect_secrets(t);
        assert_eq!(v.len(), 2);
        assert_eq!(&t[v[1].start..v[1].end], "7zQwEr4T");
        assert_eq!(v[1].suggested_label, "Other");
        // UTF-16 offsets stay correct after non-ASCII text.
        let t = "Café ExampleTelco: 0400123456 - Zq3Fake8";
        let c = only(t);
        assert_eq!(c.start_utf16, t[..c.start].encode_utf16().count());
    }

    #[test]
    fn dash_label_and_label_above_forms() {
        let t = "ExampleTelco - 0400123456 - Zq3Fake8";
        let c = only(t);
        assert_eq!(&t[c.start..c.end], "Zq3Fake8");
        assert_eq!(c.suggested_label, "ExampleTelco");
        assert_eq!(c.suggested_username.as_deref(), Some("0400123456"));

        let t = "ExampleTelco:\n0400123456 - Zq3Fake8";
        let c = only(t);
        assert_eq!(&t[c.start..c.end], "Zq3Fake8");
        assert_eq!(c.suggested_label, "ExampleTelco");
        assert_eq!(c.suggested_username.as_deref(), Some("0400123456"));

        // A blank line breaks the link to the label.
        assert!(detect_secrets("ExampleTelco:\n\n0400123456 - Zq3Fake8").is_empty());
        // No label above at all.
        assert!(detect_secrets("0400123456 - Zq3Fake8").is_empty());
    }

    #[test]
    fn dash_prose_is_not_a_secret() {
        for t in [
            "Note: apples - oranges",
            "Status: John - completed",
            "2026-12-11 - meeting notes",
            "Meeting: 2026-12-11 - agenda",
            "Date: 2026-12-11 - 2026-12-18",
            "Hours: 9 - 5pm",
            "Range: 100 - 2025",
            "Ticket: ABC-123 - Fix",
            "Link: example.com - https://example.com/a1b2c3d4",
            "Summary:\nJohn - Completed",
            "Build: v1 - release2026 candidate for review",
            "apples - oranges\nJohn - completed",
        ] {
            assert!(detect_secrets(t).is_empty(), "{t:?}");
        }
    }

    #[test]
    fn dash_form_does_not_override_explicit_keys() {
        let t = "Router: password = Xy7#kLm2";
        let c = only(t);
        assert_eq!(&t[c.start..c.end], "Xy7#kLm2");
        let t = "Password: admin - Xy7#kLm2";
        // Field-name labels are not services; nothing extra is invented.
        assert!(detect_secrets(t)
            .iter()
            .all(|c| c.suggested_label != "Password" || &t[c.start..c.end] != "Xy7#kLm2"));
    }

    #[test]
    fn extracted_placeholders_are_never_redetected() {
        for t in [
            "10.0.0.1: root - [[secret:00000000-0000-0000-0000-000000000001|10.0.0.1]]",
            "ExampleTelco: 0400123456 - [[secret:00000000-0000-0000-0000-000000000002|ExampleTelco]]",
            "ExampleTelco: 0400123456  -  [[secret:00000000-0000-0000-0000-000000000002|Example Telco]]",
            "ExampleTelco - 0400123456 - [[secret:00000000-0000-0000-0000-000000000002|ExampleTelco]]",
            "ExampleTelco\n0400123456 - [[secret:00000000-0000-0000-0000-000000000002|ExampleTelco]]",
            "ExampleTelco: user/[[secret:00000000-0000-0000-0000-000000000002|ExampleTelco]]",
            "password: [[secret:00000000-0000-0000-0000-000000000002|x]]",
        ] {
            assert!(detect_secrets(t).is_empty(), "re-detected in {t:?}");
        }
    }

    #[test]
    fn context_stops_at_blank_lines_and_three_lines() {
        let t = "Unrelated Heading\nstray@example.com\n\npassword: fake-pass-1234";
        let c = only(t);
        assert_eq!(c.suggested_label, "password");
        assert_eq!(c.suggested_username, None);
        // Only three non-blank lines above are inspected.
        let t = "Far Heading\nk1: v1\nk2: v2\nk3: v3\npassword: fake-pass-1234";
        assert_eq!(only(t).suggested_label, "password");
        let t = "Near Heading\nk2: v2\nk3: v3\npassword: fake-pass-1234";
        assert_eq!(only(t).suggested_label, "Near Heading");
        // Sentences, key/value lines and URLs are not headings.
        let t = "This is a long sentence about things.\npassword: fake-pass-1234";
        assert_eq!(only(t).suggested_label, "password");
    }

    #[test]
    fn context_label_for_specific_keys_and_provider_rules() {
        let t = "Example Prod\nDB_PASSWORD=fake-pass-1234";
        assert_eq!(only(t).suggested_label, "Example Prod – DB_PASSWORD");
        let t = "Example Prod\nsk-proj-abcdefghijklmnopqrstuvwx1234\nhttps://api.example.com";
        let c = only(t);
        assert_eq!(c.suggested_label, "OpenAI API key");
        let t = "https://api.example.com\nuser@example.com sk-proj-abcdefghijklmnopqrstuvwx1234";
        let c = only(t);
        assert_eq!(c.suggested_url.as_deref(), Some("https://api.example.com"));
        assert_eq!(c.suggested_username.as_deref(), Some("user@example.com"));
        // Placeholders / generic words are not usernames or headings.
        let t = "Password\nuser: <username>\npassword: fake-pass-1234";
        let c = only(t);
        assert_eq!(c.suggested_username, None);
        assert_eq!(c.suggested_label, "password");
    }

    #[test]
    fn dismissed_fingerprints_are_filtered() {
        let t = "Example Billing\npassword: fake-pass-1234\ntoken=abcd9876zz";
        let all = detect_secrets(t);
        assert_eq!(all.len(), 2);
        let dismissed = vec![all[0].fingerprint.clone()];
        let left = detect_secrets_filtered(t, &dismissed);
        assert_eq!(left.len(), 1);
        assert_eq!(&t[left[0].start..left[0].end], "abcd9876zz");
        assert!(detect_secrets_filtered(
            t,
            &[
                all[0].fingerprint.to_uppercase(),
                all[1].fingerprint.clone()
            ]
        )
        .is_empty());
    }

    #[test]
    fn extraction_keeps_context_and_stores_metadata() {
        let mut p = Page::new(
            "Billing",
            "Example Billing\nbilling@example.com\npassword: fake-pass-1234\nafter",
        );
        let c = detect_secrets(&p.body_md).remove(0);
        let s = extract_from_page(&mut p, &c, "").unwrap();
        assert_eq!(s.label, "Example Billing");
        assert_eq!(s.username.as_deref(), Some("billing@example.com"));
        assert_eq!(s.value.as_str(), "fake-pass-1234");
        assert_eq!(
            p.body_md,
            format!(
                "Example Billing\nbilling@example.com\npassword: [[secret:{}|Example Billing]]\nafter",
                s.id
            )
        );
        // Edited metadata and value override the suggestions.
        let mut p = Page::new(
            "Billing",
            "Example Billing\nbilling@example.com\npassword: fake-pass-1234",
        );
        let c = detect_secrets(&p.body_md).remove(0);
        let meta = SecretMeta {
            label: Some("Billing portal".into()),
            username: Some(" ".into()),
            url: Some("https://billing.example.com".into()),
            notes: Some("synthetic".into()),
            value: Some(Zeroizing::new("fake-pass-5678".into())),
            kind: Some(SecretKind::GenericSecret),
        };
        let s = extract_from_page_with(&mut p, &c, &meta, "").unwrap();
        assert_eq!(s.label, "Billing portal");
        assert_eq!(s.username, None, "blank means cleared");
        assert_eq!(s.url.as_deref(), Some("https://billing.example.com"));
        assert_eq!(s.notes, "synthetic");
        assert_eq!(s.value.as_str(), "fake-pass-5678");
        assert_eq!(s.kind, SecretKind::GenericSecret);
        assert!(p
            .body_md
            .starts_with("Example Billing\nbilling@example.com\npassword: [[secret:"));
    }

    #[test]
    fn lone_account_lines_with_password_like_tokens() {
        for (t, user, pass) in [
            ("admin - x9k#mP2!qW", "admin", "x9k#mP2!qW"),
            ("root: aB3$kL9!", "root", "aB3$kL9!"),
            ("jdoe - p4s$w0rd!", "jdoe", "p4s$w0rd!"),
            ("ops@example.com - 9k!mP2xQ", "ops@example.com", "9k!mP2xQ"),
            ("- support = tR7$vN3@kQ", "support", "tR7$vN3@kQ"),
            ("* ubuntu – Lm4%zQ8&w (lab)", "ubuntu", "Lm4%zQ8&w"),
            ("admin:x9k#mP2!qW", "admin", "x9k#mP2!qW"),
            // Known account names accept a token without symbols.
            ("root: Zq3Fake8x", "root", "Zq3Fake8x"),
            ("postgres - fakepass42", "postgres", "fakepass42"),
        ] {
            let c = only(t);
            assert_eq!(&t[c.start..c.end], pass, "{t:?}");
            assert_eq!(c.suggested_username.as_deref(), Some(user), "{t:?}");
            assert_eq!(c.kind, SecretKind::Password);
            assert!(!c.masked_preview.contains(pass));
        }
    }

    #[test]
    fn account_line_label_comes_from_heading_or_title() {
        // A sibling line already moved to Secrets does not hide the heading.
        let t = "Test Router\nops - [[secret:00000000-0000-0000-0000-000000000001|Test Router]]\nadmin - x9k#mP2!qW\n";
        let c = only(t);
        assert_eq!(&t[c.start..c.end], "x9k#mP2!qW");
        assert_eq!(c.suggested_label, "Test Router");
        assert_eq!(c.suggested_username.as_deref(), Some("admin"));
        // Detail lines between the heading and the credential are skipped.
        let t = "Test Router\nhttps://router.example.com\nops - tR7$vN3@kQ\nadmin - x9k#mP2!qW";
        let v = detect_secrets(t);
        assert_eq!(v.len(), 2, "{v:?}");
        assert!(v.iter().all(|c| c.suggested_label == "Test Router"));
        assert_eq!(
            v[0].suggested_url.as_deref(),
            Some("https://router.example.com")
        );
        // No heading: the page title, else a generic label.
        let c = detect_secrets_titled("admin - x9k#mP2!qW", &[], "Lab Notes").remove(0);
        assert_eq!(c.suggested_label, "Lab Notes");
        assert_eq!(only("admin - x9k#mP2!qW").suggested_label, "Password");
        // A heading still beats the title.
        let c =
            detect_secrets_titled("Test Router\nadmin - x9k#mP2!qW", &[], "Lab Notes").remove(0);
        assert_eq!(c.suggested_label, "Test Router");
        // `service/user` names the service.
        let c = only("backup/admin - x9k#mP2!qW");
        assert_eq!(c.suggested_label, "backup");
        assert_eq!(c.suggested_username.as_deref(), Some("admin"));
        // A known account next to an existing secret reference.
        let t =
            "ops - [[secret:00000000-0000-0000-0000-000000000001|Test Router]]\njdoe - Zq3Fake8x";
        assert_eq!(&t[only(t).start..only(t).end], "Zq3Fake8x");
    }

    #[test]
    fn moving_an_account_line_keeps_the_username() {
        let body = "Test Router\nops - [[secret:00000000-0000-0000-0000-000000000001|Test Router]]\nadmin - x9k#mP2!qW\nafter";
        let mut p = Page::new("Lab Notes", body);
        let c = detect_secrets(&p.body_md).remove(0);
        let s = extract_from_page(&mut p, &c, "").unwrap();
        assert_eq!(s.label, "Test Router");
        assert_eq!(s.username.as_deref(), Some("admin"));
        assert_eq!(s.value.as_str(), "x9k#mP2!qW");
        assert_eq!(
            p.body_md,
            format!(
                "Test Router\nops - [[secret:00000000-0000-0000-0000-000000000001|Test Router]]\nadmin - [[secret:{}|Test Router]]\nafter",
                s.id
            )
        );
        assert!(detect_secrets(&p.body_md).is_empty());
    }

    #[test]
    fn filesystem_paths_and_location_keys_are_not_secrets() {
        for text in [
            "edit /etc/app/app.conf change\nserver.document-root = \"/opt/app/www/html/\"\n",
            "server.document-root = \"/opt/app/www/html/\"",
            "server.document-root = /opt/app/www/html/",
            "document_root = '/var/www/html/'",
            "document-root: /var/www/html",
            "webroot = \"/srv/site/public\"",
            "root = /var/www/html/",
            "root = \"/var/www/html/\"",
            "root: ~/sites/example",
            "base_dir = ./data/cache",
            "log.path = \"../logs/app.log\"",
            "root = C:\\inetpub\\wwwroot",
            "root = \"C:/inetpub/wwwroot\"",
            "root = www/html/",
        ] {
            assert!(
                detect_secrets(text).is_empty(),
                "{text:?} -> {:?}",
                detect_secrets(text)
            );
        }
    }

    #[test]
    fn real_root_passwords_are_still_detected() {
        assert_eq!(values("root_password = Zq3Fake8x!"), vec!["Zq3Fake8x!"]);
        assert_eq!(values("root = Zq3Fake8x!"), vec!["Zq3Fake8x!"]);
        assert_eq!(values("root: aB3$kL9!"), vec!["aB3$kL9!"]);
        // Quoted values keep their quotes in the span (existing behaviour).
        assert_eq!(values("admin = \"Zq3Fake8x!\""), vec!["\"Zq3Fake8x!\""]);
        assert!(is_location_key("server.document-root"));
        assert!(is_location_key("DocumentRoot"));
        assert!(!is_location_key("root"));
        assert!(!is_location_key("admin"));
    }

    #[test]
    fn account_line_false_positives() {
        for t in [
            "Server - production notes",
            "meeting - 2026-12-12",
            "version - v0.1.7",
            "ip - 192.168.1.1",
            "link - https://example.com/a-b",
            "ticket - CASR-1234",
            "file - /usr/local/bin/foo",
            "ops - [[secret:00000000-0000-0000-0000-000000000001|Test Router]]",
            "Server: production",
            "model: RT2600ac",
            "Test Router\nmodel: RT2600ac",
            "mac - 00:1A:2B:3C:4D:5E",
            "id - 123e4567-e89b-12d3-a456-426614174000",
            "colour - #a1b2c3",
            "phone: +61-400-123-456",
            "date: 2026-12-12T10:30:00",
            "release - release2026",
            "time: 10:30am-11:00",
            "host - db01.example.com",
            "email: ops@example.com",
            "build: v1.2.3-rc1",
            "Test Router\nstatus - Deployed2Prod",
            "Wi-Fi - see the label (back of box)",
            "Upgrade - done today",
            "jdoe - completed",
            "Example Office\nnotes - Call4Help",
        ] {
            assert!(
                detect_secrets(t).is_empty(),
                "{t:?} -> {:?}",
                detect_secrets(t)
            );
        }
    }

    fn utf16_slice(text: &str, from: usize, to: usize) -> String {
        let u: Vec<u16> = text.encode_utf16().collect();
        String::from_utf16(&u[from..to]).unwrap()
    }

    #[test]
    fn selection_suggestions() {
        // The whole selection is the value; the lines above only pre-fill the hints.
        let sel = "Example Billing\nbilling@example.com\npassword: fake-pass-1234";
        let s = suggest_from_selection(sel);
        assert_eq!(s.value, sel);
        assert_eq!(s.label, "Example Billing");
        assert_eq!(s.username.as_deref(), Some("billing@example.com"));
        assert_eq!(
            utf16_slice(sel, s.value_start_utf16, s.value_end_utf16),
            s.value
        );
        let s = suggest_from_selection("Example Wifi\nguest-net  Xk9-example-77");
        assert_eq!(s.value, "Example Wifi\nguest-net  Xk9-example-77");
        assert_eq!(s.label, "Example Wifi");
        // `key: value` keeps its label; the value is still the whole selection.
        let s = suggest_from_selection("pin: 4821");
        assert_eq!(s.value, "pin: 4821");
        assert_eq!(s.label, "pin");
        // A single token, surrounded by whitespace.
        let sel = "  example-token-xyz \n";
        let s = suggest_from_selection(sel);
        assert_eq!(s.value, "example-token-xyz");
        assert_eq!(s.label, "Secret");
        assert_eq!(s.kind, SecretKind::Password);
        assert_eq!((s.value_start_utf16, s.value_end_utf16), (2, 19));
        assert_eq!(utf16_slice(sel, 2, 19), "example-token-xyz");
    }

    const PHRASE: &str =
        "apple river candle frost meadow piano tiger velvet orbit lantern summit willow";

    /// A multi-word passphrase is one secret: no word is left behind.
    #[test]
    fn selection_keeps_every_word_of_a_passphrase() {
        let s = suggest_from_selection(PHRASE);
        assert_eq!(s.value, PHRASE);
        assert_eq!(s.value_start_utf16, 0);
        assert_eq!(s.value_end_utf16, PHRASE.encode_utf16().count());
        assert_eq!(s.label, "Secret");
        assert_eq!(s.username, None);
        assert_eq!(s.url, None);
        assert_eq!(s.kind, SecretKind::Password);
    }

    #[test]
    fn selection_trims_only_outer_whitespace() {
        // Leading blank lines, indentation and trailing spaces are not part of the value.
        let sel = format!("\n\r\n   {PHRASE}  \t\n");
        let s = suggest_from_selection(&sel);
        assert_eq!(s.value, PHRASE);
        assert_eq!(
            utf16_slice(&sel, s.value_start_utf16, s.value_end_utf16),
            PHRASE
        );
        // Internal spaces and line breaks survive, and offsets count UTF-16 units.
        let sel = "\n  ünï cödé 🔒 one two\nthree four  five\n";
        let s = suggest_from_selection(sel);
        assert_eq!(s.value, "ünï cödé 🔒 one two\nthree four  five");
        assert_eq!(
            utf16_slice(sel, s.value_start_utf16, s.value_end_utf16),
            s.value
        );
    }

    #[test]
    fn selection_phrase_with_context_label() {
        // A heading and a login above a phrase still pre-fill hints, never shrink the value.
        let sel = format!("Example Wallet\nuser: jdoe\nrecovery: {PHRASE}");
        let s = suggest_from_selection(&sel);
        assert_eq!(s.value, sel);
        assert_eq!(
            (s.value_start_utf16, s.value_end_utf16),
            (0, sel.encode_utf16().count())
        );
        // A phrase on two lines is one value too.
        let two = "apple river candle frost meadow piano\ntiger velvet orbit lantern summit willow";
        assert_eq!(suggest_from_selection(two).value, two);
    }
}
