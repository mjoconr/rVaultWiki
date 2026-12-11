//! One-step **server invite codes** from an rVaultSync admin:
//! `rvault-invite:v1:<base64url(json)>`.
//!
//! The admin runs `rvault-sync-server invite create --app rVaultWiki` and
//! sends the person one pasteable string holding the public server URL, a
//! fresh `vault_id` and a bearer token bound to that vault:
//!
//! ```json
//! {"v":1,"url":"https://sync.example.com","vault_id":"…","token":"…","app":"rVaultWiki","label":"Brother"}
//! ```
//!
//! `app` and `label` are optional. An invite **never** contains a master
//! password or an encryption key — the person connecting uses their own — so
//! the server stays zero-knowledge. The token it carries *is* a credential:
//! [`SyncInvite`] redacts it in `Debug` and zeroizes itself on drop.
//!
//! This is different from a device *setup code* (`rvaultwiki://pair?…`, see
//! [`crate::pairing`]): a setup code points at a vault that already exists on
//! the server, an invite points at a brand-new empty one that an existing
//! local vault adopts ([`crate::Vault::adopt_sync_invite`]).
//!
//! Everything is validated; a pasted or scanned code is untrusted input.

use base64::Engine as _;
use serde::Deserialize;
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::pairing::PairingPayload;
use crate::vault::SyncConfig;
use crate::{Error, Result};

/// Prefix shared by every v1 invite code.
pub const INVITE_PREFIX: &str = "rvault-invite:v1:";
/// Payload version understood by this build.
pub const INVITE_VERSION: u32 = 1;
/// The app name an invite's `app` field is checked against (case-insensitive).
pub const APP_NAME: &str = "rVaultWiki";

const MAX_INVITE_CHARS: usize = 4096;
const MAX_LABEL_CHARS: usize = 100;

#[derive(Deserialize)]
struct InviteWire {
    v: u32,
    #[serde(default)]
    url: String,
    #[serde(default)]
    vault_id: String,
    #[serde(default)]
    token: String,
    #[serde(default)]
    app: Option<String>,
    #[serde(default)]
    label: Option<String>,
}

/// A parsed, validated invite: the server URL, the server-minted vault id and
/// the token for that vault. Contains a secret token — never log it.
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct SyncInvite {
    pub server_url: String,
    pub vault_id: String,
    pub token: String,
    /// Optional friendly name from the admin (e.g. "Brother"); display only.
    pub label: Option<String>,
}

impl std::fmt::Debug for SyncInvite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyncInvite")
            .field("server_url", &self.server_url)
            .field("vault_id", &self.vault_id)
            .field("token", &"<redacted>")
            .field("label", &self.label)
            .finish()
    }
}

impl SyncInvite {
    /// The sync settings this invite stands for.
    pub fn sync_config(&self) -> SyncConfig {
        SyncConfig {
            server_url: self.server_url.clone(),
            token: self.token.clone(),
        }
    }
}

fn invalid(msg: &str) -> Error {
    Error::Invalid(msg.into())
}

/// `true` when `code` is meant to be an invite (any version), so callers can
/// route it here and give invite-specific errors instead of "not a setup code".
pub fn looks_like_invite(code: &str) -> bool {
    code.trim_start()
        .get(..14)
        .is_some_and(|p| p.eq_ignore_ascii_case("rvault-invite:"))
}

/// Parse and strictly validate an invite code. Surrounding whitespace and any
/// line-wrapping inside the code (chat apps, terminals) are ignored.
pub fn parse_sync_invite(raw: &str) -> Result<SyncInvite> {
    let compact: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return Err(invalid("no invite code entered"));
    }
    if compact.len() > MAX_INVITE_CHARS {
        return Err(invalid("that invite code is too long"));
    }
    let Some(body) = compact.strip_prefix(INVITE_PREFIX) else {
        return Err(if looks_like_invite(&compact) {
            invalid("this invite uses a newer format — update rVaultWiki and try again")
        } else {
            invalid("that isn't an invite code (it should start with rvault-invite:v1:)")
        });
    };
    let damaged = || invalid("that invite code is damaged — copy it again in full");
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(body.trim_end_matches('='))
        .map_err(|_| damaged())?;
    let wire: InviteWire = serde_json::from_slice(&bytes).map_err(|_| damaged())?;
    if wire.v != INVITE_VERSION {
        return Err(invalid(
            "this invite uses a newer format — update rVaultWiki and try again",
        ));
    }
    if let Some(app) = wire.app.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
        if !app.eq_ignore_ascii_case(APP_NAME) {
            let shown: String = app.chars().filter(|c| !c.is_control()).take(40).collect();
            return Err(Error::Invalid(format!(
                "This invite is for {shown}, not {APP_NAME}. Ask for one created with --app {APP_NAME}."
            )));
        }
    }
    if wire.url.trim().is_empty() || wire.vault_id.trim().is_empty() || wire.token.trim().is_empty()
    {
        return Err(invalid("the invite is incomplete"));
    }
    // Same URL / vault-id / token rules as device setup codes.
    let checked = PairingPayload::new(&wire.url, &wire.vault_id, "", &wire.token)?;
    let label = wire
        .label
        .as_deref()
        .map(|l| {
            l.chars()
                .filter(|c| !c.is_control())
                .take(MAX_LABEL_CHARS)
                .collect::<String>()
                .trim()
                .to_string()
        })
        .filter(|l| !l.is_empty());
    Ok(SyncInvite {
        server_url: checked.server_url.clone(),
        vault_id: checked.vault_id.clone(),
        token: checked.token.clone(),
        label,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const VAULT: &str = "3f2b6c1e-0000-4000-8000-000000000001";
    const TOKEN: &str = "tok_0123456789abcdef";

    fn code_from_json(json: &str) -> String {
        format!(
            "{INVITE_PREFIX}{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json)
        )
    }

    fn good_json(app: &str, label: &str) -> String {
        let mut j = format!(
            r#"{{"v":1,"url":"https://sync.example.com","vault_id":"{VAULT}","token":"{TOKEN}""#
        );
        if !app.is_empty() {
            j.push_str(&format!(r#","app":"{app}""#));
        }
        if !label.is_empty() {
            j.push_str(&format!(r#","label":"{label}""#));
        }
        j.push('}');
        j
    }

    fn err_text(r: Result<SyncInvite>) -> String {
        r.expect_err("should be rejected").to_string()
    }

    #[test]
    fn valid_invite_parses() {
        let i = parse_sync_invite(&code_from_json(&good_json("rVaultWiki", "Brother"))).unwrap();
        assert_eq!(i.server_url, "https://sync.example.com");
        assert_eq!(i.vault_id, VAULT);
        assert_eq!(i.token, TOKEN);
        assert_eq!(i.label.as_deref(), Some("Brother"));
        let cfg = i.sync_config();
        assert_eq!(
            (cfg.server_url.as_str(), cfg.token.as_str()),
            ("https://sync.example.com", TOKEN)
        );
    }

    #[test]
    fn app_and_label_are_optional() {
        let i = parse_sync_invite(&code_from_json(&good_json("", ""))).unwrap();
        assert_eq!(i.label, None);
        // blank / whitespace-only values count as absent
        let j = format!(
            r#"{{"v":1,"url":"https://sync.example.com","vault_id":"{VAULT}","token":"{TOKEN}","app":"  ","label":"  "}}"#
        );
        let i = parse_sync_invite(&code_from_json(&j)).unwrap();
        assert_eq!(i.label, None);
    }

    #[test]
    fn app_check_is_case_insensitive_and_names_the_expected_app() {
        for app in ["rvaultwiki", "RVAULTWIKI", "rVaultWiki", " rVaultWiki "] {
            assert!(
                parse_sync_invite(&code_from_json(&good_json(app, ""))).is_ok(),
                "{app:?}"
            );
        }
        let e = err_text(parse_sync_invite(&code_from_json(&good_json(
            "rcontact", "",
        ))));
        assert!(e.contains("rcontact") && e.contains("rVaultWiki"), "{e}");
        assert!(e.contains("--app rVaultWiki"), "{e}");
    }

    #[test]
    fn wrong_app_name_is_sanitised_in_the_message() {
        let j = good_json("x\\u0007\\nBAD", "");
        let e = err_text(parse_sync_invite(&code_from_json(&j)));
        assert!(!e.chars().any(|c| c.is_control()), "{e:?}");
    }

    #[test]
    fn whitespace_and_line_wrapping_are_ignored() {
        let code = code_from_json(&good_json("rVaultWiki", "Mum"));
        let want = parse_sync_invite(&code).unwrap();
        let (a, b) = code.split_at(30);
        let messy = format!("  \n{a}\r\n  {b}\t\n");
        assert_eq!(parse_sync_invite(&messy).unwrap(), want);
    }

    #[test]
    fn padding_is_tolerated() {
        let json = good_json("", "");
        let padded = format!(
            "{INVITE_PREFIX}{}",
            base64::engine::general_purpose::URL_SAFE.encode(&json)
        );
        assert!(parse_sync_invite(&padded).is_ok());
    }

    #[test]
    fn url_is_normalised() {
        let j = good_json("", "").replace("sync.example.com", "sync.example.com/");
        let i = parse_sync_invite(&code_from_json(&j)).unwrap();
        assert_eq!(i.server_url, "https://sync.example.com");
    }

    #[test]
    fn bad_version_is_rejected() {
        let e = err_text(parse_sync_invite(&code_from_json(
            &good_json("", "").replace(r#""v":1"#, r#""v":2"#),
        )));
        assert!(e.contains("newer format"), "{e}");
        let e = err_text(parse_sync_invite("rvault-invite:v2:abcd"));
        assert!(e.contains("newer format"), "{e}");
        assert!(
            parse_sync_invite(&code_from_json(&good_json("", "").replace(r#""v":1,"#, "")))
                .is_err()
        );
    }

    #[test]
    fn bad_prefix_base64_and_json_are_rejected() {
        let e = err_text(parse_sync_invite("https://sync.example.com"));
        assert!(e.contains("rvault-invite:v1:"), "{e}");
        assert!(err_text(parse_sync_invite("")).contains("no invite code"));
        assert!(err_text(parse_sync_invite("   \n ")).contains("no invite code"));
        let e = err_text(parse_sync_invite("rvault-invite:v1:!!!not base64!!!"));
        assert!(e.contains("damaged"), "{e}");
        let e = err_text(parse_sync_invite(&code_from_json("this is not json")));
        assert!(e.contains("damaged"), "{e}");
        let e = err_text(parse_sync_invite(&code_from_json("[1,2,3]")));
        assert!(e.contains("damaged"), "{e}");
        let too_long = format!("{INVITE_PREFIX}{}", "A".repeat(MAX_INVITE_CHARS));
        assert!(err_text(parse_sync_invite(&too_long)).contains("too long"));
    }

    #[test]
    fn missing_or_bad_fields_are_rejected() {
        for field in ["url", "vault_id", "token"] {
            let mut v: serde_json::Value = serde_json::from_str(&good_json("", "")).unwrap();
            v.as_object_mut().unwrap().remove(field);
            let e = err_text(parse_sync_invite(&code_from_json(&v.to_string())));
            assert!(e.contains("incomplete"), "{field}: {e}");
            let mut v: serde_json::Value = serde_json::from_str(&good_json("", "")).unwrap();
            v[field] = "  ".into();
            assert!(
                parse_sync_invite(&code_from_json(&v.to_string())).is_err(),
                "{field}"
            );
        }
        for (field, bad) in [
            ("url", "http://sync.example.com"),
            ("url", "ftp://sync.example.com"),
            ("url", "https://user:pw@sync.example.com"),
            ("vault_id", "../admin"),
            ("vault_id", "a/b"),
            ("token", "has space"),
            ("token", "tab\there"),
        ] {
            let mut v: serde_json::Value = serde_json::from_str(&good_json("", "")).unwrap();
            v[field] = bad.into();
            assert!(
                parse_sync_invite(&code_from_json(&v.to_string())).is_err(),
                "{field}={bad:?}"
            );
        }
    }

    #[test]
    fn labels_are_cleaned_and_capped() {
        let mut v: serde_json::Value = serde_json::from_str(&good_json("", "")).unwrap();
        v["label"] = format!("  Br\u{7}other\n{}", "x".repeat(300)).into();
        let i = parse_sync_invite(&code_from_json(&v.to_string())).unwrap();
        let l = i.label.clone().unwrap();
        assert!(
            l.starts_with("Brother") && l.chars().count() <= MAX_LABEL_CHARS,
            "{l}"
        );
        assert!(!l.chars().any(char::is_control));
    }

    #[test]
    fn debug_never_shows_the_token() {
        let i = parse_sync_invite(&code_from_json(&good_json("", "L"))).unwrap();
        let d = format!("{i:?}");
        assert!(!d.contains(TOKEN) && d.contains("<redacted>"), "{d}");
    }

    #[test]
    fn existing_setup_codes_are_not_invites() {
        let p = PairingPayload::new("https://sync.example.com", VAULT, "Notes", TOKEN).unwrap();
        let uri = p.to_uri();
        assert!(!looks_like_invite(&uri));
        assert!(parse_sync_invite(&uri).is_err());
        // …and still parse as setup codes, unchanged.
        assert_eq!(PairingPayload::parse(&uri).unwrap(), p);
    }

    #[test]
    fn looks_like_invite_detects_any_version() {
        assert!(looks_like_invite("rvault-invite:v1:abc"));
        assert!(looks_like_invite("  RVAULT-INVITE:v9:abc"));
        assert!(!looks_like_invite("rvaultwiki://pair?v=1"));
        assert!(!looks_like_invite("rvault"));
        assert!(!looks_like_invite("é"));
    }
}
