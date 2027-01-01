//! rVaultWiki core library.
//!
//! * [`model`]   – pages, per-page secrets, attachments, vault metadata, UI state
//! * [`crypto`]  – Argon2id key derivation + XChaCha20-Poly1305 AEAD
//! * [`vault`]   – whole-vault encrypted SQLite storage (every record encrypted)
//! * [`secrets`] – automatic API key / token / password / private key detector
//! * [`wiki`]    – VoodooPad-style auto-linker, backlinks and full-text search
//! * [`autolock`] – idle auto-lock timer shared by the desktop app
//! * [`invite`] – one-step rVaultSync server invite codes (`rvault-invite:v1:…`)
//! * [`sse`]    – Server-Sent-Events parser for rVaultSync live updates
//! * [`sync`]    – wire types + offline-first sync client for the shared rVaultSync server (`rvault-sync-server`)

pub mod attach;
pub mod autolock;
pub mod crypto;
pub mod error;
pub mod invite;
pub mod membership;
pub mod model;
pub mod outline;
pub mod pairing;
pub mod sealed;
pub mod secrets;
pub mod sse;
pub mod sync;
pub mod tidy;
pub mod vault;
pub mod wiki;

pub use error::{Error, Result};
pub use model::*;
pub use vault::{UnlinkedSecret, Vault};

/// Current time in milliseconds since the Unix epoch.
pub fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

/// Format a millisecond Unix timestamp as `YYYY-MM-DD HH:MM:SS` (UTC).
pub fn format_utc(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y += 1;
    }
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn utc_formatting() {
        assert_eq!(super::format_utc(0), "1970-01-01 00:00:00");
        assert_eq!(super::format_utc(1_781_136_000_000), "2026-06-11 00:00:00");
        assert_eq!(super::format_utc(951_782_400_000), "2000-02-29 00:00:00");
        assert_eq!(super::format_utc(-1000), "1969-12-31 23:59:59");
    }
}
