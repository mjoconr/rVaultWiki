//! "Pair a new device" setup payload, shown as a QR code on a device that
//! already has the vault and scanned (or pasted) on the new one.
//!
//! Wire format — a single URI, versioned so it can evolve:
//!
//! ```text
//! rvaultwiki://pair?v=1&url=<server>&vault=<vault id>&name=<vault name>&token=<sync token>
//! ```
//!
//! It carries exactly what is needed to *find* the encrypted vault on the sync
//! server. It **never** contains the master password, the data key or any
//! page or secret data: whoever sees the code can fetch the (encrypted) vault
//! from the server, but still needs the master password to open it. The sync
//! token is a secret, so [`PairingPayload`] redacts it in `Debug` and zeroizes
//! itself on drop.
//!
//! Everything is validated both when building and when parsing — a code from
//! the camera or the clipboard is untrusted input.

use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::sync::{valid_vault_id, validate_server_url};
use crate::{Error, Result};

/// Scheme + host of the pairing URI.
pub const URI_PREFIX: &str = "rvaultwiki://pair";
/// Payload format version understood by this build.
pub const VERSION: u32 = 1;
/// Name used when the code carries no (or an empty) vault name.
pub const DEFAULT_VAULT_NAME: &str = "Synced vault";

const MAX_URI_CHARS: usize = 2048;
const MAX_URL_CHARS: usize = 512;
const MAX_NAME_CHARS: usize = 100;
const MAX_TOKEN_CHARS: usize = 256;

#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct PairingPayload {
    pub server_url: String,
    pub vault_id: String,
    pub vault_name: String,
    pub token: String,
}

impl std::fmt::Debug for PairingPayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairingPayload")
            .field("server_url", &self.server_url)
            .field("vault_id", &self.vault_id)
            .field("vault_name", &self.vault_name)
            .field("token", &"<redacted>")
            .finish()
    }
}

fn invalid(msg: &str) -> Error {
    Error::Invalid(msg.into())
}

impl PairingPayload {
    /// Validate and normalise the parts (same server-URL rules as sync itself:
    /// `https://`, or plain `http://` only for localhost / LAN / Tailscale).
    pub fn new(server_url: &str, vault_id: &str, vault_name: &str, token: &str) -> Result<Self> {
        let server_url = server_url.trim().trim_end_matches('/').to_string();
        if server_url.chars().count() > MAX_URL_CHARS {
            return Err(invalid("the sync server address is too long"));
        }
        validate_server_url(&server_url)?;

        let vault_id = vault_id.trim().to_string();
        if !valid_vault_id(&vault_id) {
            return Err(invalid("invalid vault id"));
        }

        let mut vault_name = vault_name.trim().to_string();
        if vault_name.chars().any(char::is_control) {
            return Err(invalid("the vault name contains invalid characters"));
        }
        if vault_name.chars().count() > MAX_NAME_CHARS {
            return Err(invalid("the vault name is too long"));
        }
        if vault_name.is_empty() {
            vault_name = DEFAULT_VAULT_NAME.into();
        }

        let token = token.trim().to_string();
        if token.is_empty() {
            return Err(invalid("the sync token is empty"));
        }
        if token.len() > MAX_TOKEN_CHARS || !token.chars().all(|c| c.is_ascii_graphic()) {
            return Err(invalid("the sync token has an invalid format"));
        }
        Ok(Self {
            server_url,
            vault_id,
            vault_name,
            token,
        })
    }

    /// The pairing URI (this is what goes into the QR code / "Copy Setup Code").
    /// Contains the sync token: treat the string as a secret.
    pub fn to_uri(&self) -> String {
        let mut u = url::Url::parse(URI_PREFIX).expect("constant pairing prefix is a valid URL");
        u.query_pairs_mut()
            .append_pair("v", &VERSION.to_string())
            .append_pair("url", &self.server_url)
            .append_pair("vault", &self.vault_id)
            .append_pair("name", &self.vault_name)
            .append_pair("token", &self.token);
        u.into()
    }

    /// Parse and strictly validate a scanned / pasted setup code.
    /// Surrounding whitespace (e.g. from Messages or AirDrop) is ignored.
    pub fn parse(code: &str) -> Result<Self> {
        let code = code.trim();
        if code.is_empty() {
            return Err(invalid("no setup code entered"));
        }
        if code.len() > MAX_URI_CHARS {
            return Err(invalid("that setup code is too long"));
        }
        if crate::invite::looks_like_invite(code) {
            return Err(invalid(
                "that's a server invite code, not a device setup code — use it on an existing vault under Settings → Sync",
            ));
        }
        let not_ours = || invalid("that isn't an rVaultWiki setup code");
        let u = url::Url::parse(code).map_err(|_| not_ours())?;
        if u.scheme() != "rvaultwiki"
            || u.host_str() != Some("pair")
            || !u.username().is_empty()
            || u.password().is_some()
            || u.port().is_some()
            || !matches!(u.path(), "" | "/")
            || u.fragment().is_some()
        {
            return Err(not_ours());
        }
        let (mut v, mut url, mut vault, mut name, mut token) = (None, None, None, None, None);
        for (k, val) in u.query_pairs() {
            let slot = match k.as_ref() {
                "v" => &mut v,
                "url" => &mut url,
                "vault" => &mut vault,
                "name" => &mut name,
                "token" => &mut token,
                _ => return Err(invalid("the setup code has unexpected fields")),
            };
            if slot.replace(val.into_owned()).is_some() {
                return Err(invalid("the setup code has duplicate fields"));
            }
        }
        match v.as_deref().map(str::parse::<u32>) {
            Some(Ok(VERSION)) => {}
            Some(Ok(_)) => return Err(invalid(
                "this setup code is from a newer version of rVaultWiki — please update this app",
            )),
            _ => return Err(not_ours()),
        }
        let missing = || invalid("the setup code is incomplete");
        let result = Self::new(
            url.as_deref().ok_or_else(missing)?,
            vault.as_deref().ok_or_else(missing)?,
            name.as_deref().unwrap_or(""),
            token.as_deref().ok_or_else(missing)?,
        );
        // Don't leave the token lingering in the temporary strings.
        for s in [&mut v, &mut url, &mut vault, &mut name, &mut token]
            .into_iter()
            .flatten()
        {
            s.zeroize();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "3f2b6c1e-0000-4000-8000-000000000000";
    const TOKEN: &str = "tok_0123456789abcdefABCDEF-._~+/=";

    fn sample() -> PairingPayload {
        PairingPayload::new("https://sync.example.com/", ID, "Work Notes ✎", TOKEN).unwrap()
    }

    #[test]
    fn round_trips_awkward_characters() {
        let p = sample();
        assert_eq!(p.server_url, "https://sync.example.com");
        let uri = p.to_uri();
        assert!(uri.starts_with("rvaultwiki://pair?v=1&"), "{uri}");
        assert_eq!(PairingPayload::parse(&uri).unwrap(), p);
        // whitespace from a chat message / AirDrop is fine
        assert_eq!(PairingPayload::parse(&format!("  \n{uri}\r\n")).unwrap(), p);
    }

    #[test]
    fn lan_http_is_allowed_public_http_is_not() {
        assert!(PairingPayload::new("http://192.168.1.10:8787", ID, "n", "t").is_ok());
        assert!(PairingPayload::new("http://nas.local:8787", ID, "n", "t").is_ok());
        for bad in [
            "http://sync.example.com",
            "http://127.0.0.1@evil.example",
            "https://user:pw@sync.example.com",
            "ftp://127.0.0.1",
            "javascript:alert(1)",
            "",
            "not a url",
        ] {
            assert!(PairingPayload::new(bad, ID, "n", "t").is_err(), "{bad}");
        }
    }

    #[test]
    fn rejects_bad_vault_ids_tokens_and_names() {
        let u = "https://sync.example.com";
        for bad in ["", "../admin", "a/b", "a?b", "a b", &"x".repeat(129)] {
            assert!(PairingPayload::new(u, bad, "n", "t").is_err(), "{bad:?}");
        }
        for bad in [
            "",
            "   ",
            "has space",
            "tab\there",
            "nl\nx",
            "ünï",
            &"t".repeat(257),
        ] {
            assert!(PairingPayload::new(u, ID, "n", bad).is_err(), "{bad:?}");
        }
        assert!(PairingPayload::new(u, ID, "bell\u{7}", "t").is_err());
        assert!(PairingPayload::new(u, ID, &"n".repeat(101), "t").is_err());
        assert!(PairingPayload::new(u, ID, &"n".repeat(100), "t").is_ok());
        let p = PairingPayload::new(u, ID, "   ", "t").unwrap();
        assert_eq!(p.vault_name, DEFAULT_VAULT_NAME);
    }

    #[test]
    fn parse_rejects_foreign_and_malformed_codes() {
        let good = sample().to_uri();
        let enc = |s: &str| url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>();
        let base = format!(
            "v=1&url={}&vault={ID}&name=n&token=t",
            enc("https://s.example.com")
        );
        assert!(PairingPayload::parse(&format!("rvaultwiki://pair?{base}")).is_ok());
        for bad in [
            String::new(),
            "hello".into(),
            "https://example.com/?v=1".into(),
            good.replace("rvaultwiki://pair", "rvaultwiki://evil"),
            good.replace("rvaultwiki://pair", "rvaultwiki://pair:99"),
            good.replace("rvaultwiki://pair", "rvaultwiki://user@pair"),
            format!("{good}#frag"),
            format!("{good}&token=second"), // duplicate
            format!("{good}&extra=1"),      // unknown field
            format!("rvaultwiki://pair?{}", base.replace("v=1", "v=2")),
            format!("rvaultwiki://pair?{}", base.replace("v=1&", "")),
            format!("rvaultwiki://pair?{}", base.replace("&token=t", "")),
            format!(
                "rvaultwiki://pair?{}",
                base.replace("&vault=", "&vault=../")
            ),
            format!("rvaultwiki://pair?{}", base.replace("token=t", "token=")),
            format!("rvaultwiki://pair?{}", base.replace("v=1", "v=abc")),
            format!(
                "rvaultwiki://pair?{}",
                base.replace(&enc("https://s.example.com"), &enc("http://evil.example"))
            ),
            format!(
                "rvaultwiki://pair?{base}&name={}",
                "x".repeat(MAX_URI_CHARS)
            ),
        ] {
            assert!(PairingPayload::parse(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn never_contains_a_password_field_and_debug_hides_the_token() {
        let p = sample();
        let uri = p.to_uri();
        for key in ["password", "master", "key="] {
            assert!(!uri.contains(key), "{uri}");
        }
        let dbg = format!("{p:?}");
        assert!(!dbg.contains(TOKEN), "{dbg}");
        assert!(dbg.contains("redacted"));
    }

    #[test]
    fn long_but_valid_code_fits_a_qr() {
        let p = PairingPayload::new(
            &format!("https://{}.example.com", "a".repeat(60)),
            &"v".repeat(128),
            &"n".repeat(100),
            &"t".repeat(256),
        )
        .unwrap();
        assert!(p.to_uri().len() < 1000);
        assert_eq!(PairingPayload::parse(&p.to_uri()).unwrap(), p);
    }

    #[test]
    fn server_invite_codes_get_a_helpful_error_here() {
        let e = PairingPayload::parse("rvault-invite:v1:eyJ2IjoxfQ")
            .unwrap_err()
            .to_string();
        assert!(e.contains("invite code") && e.contains("Settings"), "{e}");
    }
}
