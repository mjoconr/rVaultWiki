//! "Quick Unlock": keep a vault's data key in the operating system's credential
//! store so the vault can be opened without typing the master password, plus an
//! optional app PIN.
//!
//! | Platform | Store | Extra gate |
//! |---|---|---|
//! | macOS   | login Keychain (`keyring` apple-native) | Touch ID with Mac-password fallback (`LocalAuthentication`, checked in Rust before the key is read or stored) |
//! | Windows | Credential Manager (`keyring` windows-native) | tied to the Windows user login; no Windows Hello prompt yet |
//! | Linux   | Secret Service (GNOME Keyring / KWallet) over D-Bus | none; gracefully unavailable when no keyring daemon runs |
//! | iOS     | data-protection Keychain, `kSecAttrAccessibleWhenUnlockedThisDeviceOnly` (`security-framework`) | Face ID with device-passcode fallback (`tauri-plugin-biometric`, checked in Rust before the key is read) |
//!
//! The master password stays the root of trust: the vault file itself is still
//! only openable with the Argon2id-wrapped key bundle or the raw data key.
//!
//! * **Device unlock** (`vault-key:<id>`): the raw 32-byte data key, base64.
//! * **App PIN** (`vault-pin:<id>`): a [`KeyBundle`] that wraps the data key
//!   with Argon2id(PIN) — the PIN itself is never stored. After
//!   [`PIN_MAX_ATTEMPTS`] wrong PINs the PIN item is deleted and the master
//!   password is required again.
//!
//! Secrets are stored **only** after the user turns the feature on (which
//! requires the master password) and are deleted as soon as it is turned off
//! or the master password changes. Small, non-secret marker files in the app
//! data folder remember which vault ids have it enabled, so the lock screen can
//! show the right buttons without touching the credential store.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use rvaultwiki_core::crypto::{KdfParams, KeyBundle, SecretKey};
use zeroize::Zeroizing;

/// Service name used in the OS credential store.
#[cfg(any(desktop, target_os = "ios"))]
pub const SERVICE: &str = "io.github.mjoconr.rvaultwiki";

/// Wrong PINs allowed before the stored PIN is wiped.
pub const PIN_MAX_ATTEMPTS: u32 = 5;
pub const PIN_MIN_DIGITS: usize = 4;
pub const PIN_MAX_DIGITS: usize = 12;

fn marker_path(dir: &Path) -> PathBuf {
    dir.join("quick_unlock.json")
}

fn pin_marker_path(dir: &Path) -> PathBuf {
    dir.join("quick_unlock_pin.json")
}

fn key_account(vault_id: &str) -> String {
    format!("vault-key:{vault_id}")
}

fn pin_account(vault_id: &str) -> String {
    format!("vault-pin:{vault_id}")
}

/// Vault ids with Quick Unlock (device unlock) turned on (non-secret).
pub fn enabled_ids(dir: &Path) -> BTreeSet<String> {
    std::fs::read(marker_path(dir))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn set_marker(dir: &Path, vault_id: &str, enabled: bool) -> Result<(), String> {
    let mut ids = enabled_ids(dir);
    if enabled {
        ids.insert(vault_id.to_string());
    } else {
        ids.remove(vault_id);
    }
    let json = serde_json::to_vec_pretty(&ids).map_err(|e| e.to_string())?;
    std::fs::write(marker_path(dir), json).map_err(|e| e.to_string())
}

/// Vault id → wrong PIN attempts so far, for vaults with an app PIN (non-secret).
fn pin_markers(dir: &Path) -> BTreeMap<String, u32> {
    std::fs::read(pin_marker_path(dir))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn write_pin_markers(dir: &Path, m: &BTreeMap<String, u32>) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(m).map_err(|e| e.to_string())?;
    std::fs::write(pin_marker_path(dir), json).map_err(|e| e.to_string())
}

pub fn pin_enabled(dir: &Path, vault_id: &str) -> bool {
    pin_markers(dir).contains_key(vault_id)
}

/// Turn the PIN marker on (attempts reset to 0) or off.
pub fn set_pin_marker(dir: &Path, vault_id: &str, enabled: bool) -> Result<(), String> {
    let mut m = pin_markers(dir);
    if enabled {
        m.insert(vault_id.to_string(), 0);
    } else {
        m.remove(vault_id);
    }
    write_pin_markers(dir, &m)
}

/// Count a wrong PIN; returns the attempts used so far.
pub fn record_pin_failure(dir: &Path, vault_id: &str) -> Result<u32, String> {
    let mut m = pin_markers(dir);
    let n = m.entry(vault_id.to_string()).or_insert(0);
    *n += 1;
    let used = *n;
    write_pin_markers(dir, &m)?;
    Ok(used)
}

pub fn reset_pin_failures(dir: &Path, vault_id: &str) -> Result<(), String> {
    let mut m = pin_markers(dir);
    if let Some(n) = m.get_mut(vault_id) {
        if *n != 0 {
            *n = 0;
            write_pin_markers(dir, &m)?;
        }
    }
    Ok(())
}

/// A PIN must be 4–12 digits.
pub fn check_pin(pin: &str) -> Result<(), String> {
    let ok = pin.chars().all(|c| c.is_ascii_digit())
        && (PIN_MIN_DIGITS..=PIN_MAX_DIGITS).contains(&pin.len());
    if ok {
        Ok(())
    } else {
        Err(format!(
            "The PIN must be {PIN_MIN_DIGITS}–{PIN_MAX_DIGITS} digits (6 or more is recommended)."
        ))
    }
}

// ------------------------------------------------------- macOS Touch ID / Watch

/// What the macOS prompt is called: `Touch ID` when the Mac has an enrolled
/// finger scanner, `Apple Watch` when only a nearby unlocked Apple Watch can
/// approve, `Mac Password` when only the login password can be asked for, and
/// `None` when nothing can be evaluated.
#[cfg(target_os = "macos")]
pub fn macos_biometric_label() -> Option<&'static str> {
    use objc2_local_authentication::{LAContext, LAPolicy};
    // SAFETY: plain LAContext calls on a fresh, thread-confined context.
    unsafe {
        let ctx = LAContext::new();
        if ctx
            .canEvaluatePolicy_error(LAPolicy::DeviceOwnerAuthenticationWithBiometrics)
            .is_ok()
        {
            Some("Touch ID")
        } else if ctx
            .canEvaluatePolicy_error(LAPolicy::DeviceOwnerAuthenticationWithBiometricsOrCompanion)
            .is_ok()
        {
            Some("Apple Watch")
        } else if ctx
            .canEvaluatePolicy_error(LAPolicy::DeviceOwnerAuthentication)
            .is_ok()
        {
            Some("Mac Password")
        } else {
            None
        }
    }
}

/// Outcome of one `evaluatePolicy` round: `Err(code)` is the `LAError` code.
#[cfg(target_os = "macos")]
fn macos_evaluate(policy: objc2_local_authentication::LAPolicy, reason: &str) -> Result<(), isize> {
    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_foundation::{NSError, NSString};
    use objc2_local_authentication::LAContext;
    use std::sync::mpsc;
    use std::time::Duration;

    // Code used when no NSError comes back (never a real LAError code).
    const NO_ERROR_CODE: isize = isize::MIN;

    let (tx, rx) = mpsc::channel::<Result<(), isize>>();
    let reply = RcBlock::new(move |ok: Bool, err: *mut NSError| {
        let result = if ok.as_bool() {
            Ok(())
        } else if err.is_null() {
            Err(NO_ERROR_CODE)
        } else {
            // SAFETY: LocalAuthentication passes a valid NSError when `ok` is NO.
            Err(unsafe { (*err).code() })
        };
        let _ = tx.send(result);
    });
    let reason = NSString::from_str(reason);
    // SAFETY: the block only sends on a channel (Send); the context outlives
    // the evaluation because we wait for the reply (or invalidate) below.
    let ctx = unsafe { LAContext::new() };
    unsafe { ctx.evaluatePolicy_localizedReason_reply(policy, &reason, &reply) };
    // Generous cap so a lost reply can never hang the app forever.
    let out = rx
        .recv_timeout(Duration::from_secs(300))
        .unwrap_or(Err(NO_ERROR_CODE));
    // SAFETY: ends any evaluation still pending (e.g. after a timeout).
    unsafe { ctx.invalidate() };
    out
}

/// Ask for Touch ID or a nearby Apple Watch (double-click the side button),
/// with the Mac login password as the fallback. **Blocks** until the user
/// answers, so call it from a worker thread (never the main thread, which has to
/// run the sheet's events).
///
/// `LAPolicyDeviceOwnerAuthentication` alone covers Touch ID and the password
/// but not the Watch, so the Touch ID / Watch policy goes first. If the user
/// taps "Use Password…" (or neither Touch ID nor a Watch is usable) the same
/// request is repeated with the Touch ID / password policy, which shows the
/// Mac password prompt.
#[cfg(target_os = "macos")]
pub fn macos_authenticate(reason: &str) -> Result<(), String> {
    use objc2_local_authentication::{LAContext, LAError, LAPolicy};

    // SAFETY: plain LAContext call on a fresh, thread-confined context.
    let touch_or_watch = unsafe {
        LAContext::new()
            .canEvaluatePolicy_error(LAPolicy::DeviceOwnerAuthenticationWithBiometricsOrCompanion)
            .is_ok()
    };
    if touch_or_watch {
        match macos_evaluate(
            LAPolicy::DeviceOwnerAuthenticationWithBiometricsOrCompanion,
            reason,
        ) {
            Ok(()) => return Ok(()),
            Err(code) if LAError(code) == LAError::UserFallback => {}
            Err(code) => return Err(macos_error_message(code)),
        }
    }
    macos_evaluate(LAPolicy::DeviceOwnerAuthentication, reason).map_err(macos_error_message)
}

#[cfg(target_os = "macos")]
fn macos_error_message(code: isize) -> String {
    use objc2_local_authentication::LAError;
    match LAError(code) {
        LAError::UserCancel | LAError::SystemCancel | LAError::AppCancel => {
            "Touch ID cancelled".to_string()
        }
        LAError::AuthenticationFailed => "Touch ID didn't recognise you.".to_string(),
        LAError::PasscodeNotSet => {
            "Set a Mac login password first — Touch ID needs one.".to_string()
        }
        LAError::BiometryNotAvailable | LAError::BiometryNotEnrolled => {
            "Touch ID isn't set up on this Mac.".to_string()
        }
        LAError::BiometryLockout => {
            "Touch ID is locked — use your Mac password instead.".to_string()
        }
        other => format!("Touch ID check didn't complete (code {}).", other.0),
    }
}

/// Whether this build can use Quick Unlock at all.
pub fn supported() -> bool {
    cfg!(any(
        target_os = "macos",
        target_os = "windows",
        target_os = "linux",
        target_os = "ios"
    ))
}

// ------------------------------------------------------------------ device key

pub fn store(vault_id: &str, key: &[u8]) -> Result<(), String> {
    let encoded = Zeroizing::new(rvaultwiki_core::crypto::b64(key));
    imp::put(&key_account(vault_id), &encoded)
}

pub fn load(vault_id: &str) -> Result<Zeroizing<Vec<u8>>, String> {
    let s = imp::get(&key_account(vault_id))?;
    rvaultwiki_core::crypto::unb64(&s)
        .map(Zeroizing::new)
        .map_err(|_| {
            "Stored Quick Unlock key is damaged — please turn Quick Unlock off and on again.".into()
        })
}

pub fn delete(vault_id: &str) -> Result<(), String> {
    imp::del(&key_account(vault_id))
}

// ------------------------------------------------------------------ app PIN

fn pin_bundle_id(vault_id: &str) -> String {
    // Domain-separates the PIN wrapping from the master-password key bundle.
    format!("pin:{vault_id}")
}

/// Wrap `key` with Argon2id(`pin`) into a storable JSON bundle.
pub fn wrap_with_pin(
    vault_id: &str,
    pin: &str,
    key: &[u8],
    kdf: KdfParams,
) -> Result<String, String> {
    let dek = SecretKey::from_bytes(key).map_err(|e| e.to_string())?;
    let bundle =
        KeyBundle::create(&pin_bundle_id(vault_id), pin, kdf, &dek).map_err(|e| e.to_string())?;
    serde_json::to_string(&bundle).map_err(|e| e.to_string())
}

/// Unwrap a PIN bundle. `Ok(None)` means a wrong PIN.
pub fn unwrap_with_pin(
    vault_id: &str,
    pin: &str,
    bundle_json: &str,
) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
    let bundle: KeyBundle = serde_json::from_str(bundle_json)
        .map_err(|_| "Stored PIN data is damaged — please set the PIN again.".to_string())?;
    if bundle.vault_id != pin_bundle_id(vault_id) {
        return Err("Stored PIN data belongs to another vault — please set the PIN again.".into());
    }
    match bundle.unlock(pin) {
        Ok(k) => Ok(Some(Zeroizing::new(k.as_bytes().to_vec()))),
        Err(rvaultwiki_core::Error::WrongPassword) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

pub fn store_pin(vault_id: &str, pin: &str, key: &[u8]) -> Result<(), String> {
    let json = Zeroizing::new(wrap_with_pin(vault_id, pin, key, KdfParams::recommended())?);
    imp::put(&pin_account(vault_id), &json)
}

pub fn load_pin_bundle(vault_id: &str) -> Result<Zeroizing<String>, String> {
    imp::get(&pin_account(vault_id)).map_err(|e| {
        if e.contains("not found") {
            "PIN unlock data not found — please use your master password.".into()
        } else {
            e
        }
    })
}

pub fn delete_pin(vault_id: &str) -> Result<(), String> {
    imp::del(&pin_account(vault_id))
}

/// Remove every Quick Unlock secret and marker for a vault (master password
/// change, vault removal, "turn off").
pub fn clear_all(dir: &Path, vault_id: &str) -> Result<(), String> {
    set_marker(dir, vault_id, false)?;
    set_pin_marker(dir, vault_id, false)?;
    let a = delete(vault_id);
    let b = delete_pin(vault_id);
    a.and(b)
}

// ------------------------------------------------------------------ stores

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
mod imp {
    use super::SERVICE;
    use zeroize::Zeroizing;

    fn entry(account: &str) -> Result<keyring::Entry, String> {
        keyring::Entry::new(SERVICE, account).map_err(friendly)
    }

    fn friendly(e: keyring::Error) -> String {
        match e {
            keyring::Error::NoEntry => {
                "Quick Unlock key not found — please unlock with your master password.".into()
            }
            keyring::Error::PlatformFailure(_) | keyring::Error::NoStorageAccess(_) => {
                "The system keychain isn't available (on Linux, a Secret Service such as \
                 GNOME Keyring must be running)."
                    .into()
            }
            other => format!("System keychain error: {other}"),
        }
    }

    pub fn put(account: &str, value: &str) -> Result<(), String> {
        entry(account)?.set_password(value).map_err(friendly)
    }

    pub fn get(account: &str) -> Result<Zeroizing<String>, String> {
        Ok(Zeroizing::new(
            entry(account)?.get_password().map_err(friendly)?,
        ))
    }

    pub fn del(account: &str) -> Result<(), String> {
        match entry(account)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(friendly(e)),
        }
    }
}

/// iOS: generic-password items in the data-protection Keychain, readable only
/// while the iPhone is unlocked and never migrated to another device (not in
/// iCloud Keychain, not restored from backups to a different phone).
#[cfg(target_os = "ios")]
mod imp {
    use super::SERVICE;
    use security_framework::access_control::{ProtectionMode, SecAccessControl};
    use security_framework::passwords::{
        delete_generic_password_options, generic_password, set_generic_password_options,
        PasswordOptions,
    };
    use zeroize::Zeroizing;

    /// `errSecItemNotFound`
    const ITEM_NOT_FOUND: i32 = -25300;

    fn opts(account: &str) -> PasswordOptions {
        let mut o = PasswordOptions::new_generic_password(SERVICE, account);
        o.set_access_synchronized(Some(false));
        o
    }

    fn friendly(e: security_framework::base::Error) -> String {
        if e.code() == ITEM_NOT_FOUND {
            "Quick Unlock key not found — please unlock with your master password.".into()
        } else {
            format!("iPhone Keychain error {}: {e}", e.code())
        }
    }

    pub fn put(account: &str, value: &str) -> Result<(), String> {
        // Delete first so the new item always gets this-device-only protection
        // (an update would keep an old item's accessibility class).
        del(account)?;
        let ac = SecAccessControl::create_with_protection(
            Some(ProtectionMode::AccessibleWhenUnlockedThisDeviceOnly),
            0,
        )
        .map_err(friendly)?;
        let mut o = opts(account);
        o.set_access_control(ac);
        set_generic_password_options(value.as_bytes(), o).map_err(friendly)
    }

    pub fn get(account: &str) -> Result<Zeroizing<String>, String> {
        let bytes = Zeroizing::new(generic_password(opts(account)).map_err(friendly)?);
        String::from_utf8(bytes.to_vec())
            .map(Zeroizing::new)
            .map_err(|_| "Stored Quick Unlock data is damaged.".to_string())
    }

    pub fn del(account: &str) -> Result<(), String> {
        match delete_generic_password_options(opts(account)) {
            Ok(()) => Ok(()),
            Err(e) if e.code() == ITEM_NOT_FOUND => Ok(()),
            Err(e) => Err(friendly(e)),
        }
    }
}

#[cfg(not(any(
    target_os = "macos",
    target_os = "windows",
    target_os = "linux",
    target_os = "ios"
)))]
mod imp {
    use zeroize::Zeroizing;

    const MSG: &str = "Quick Unlock isn't available in this build yet.";

    pub fn put(_account: &str, _value: &str) -> Result<(), String> {
        Err(MSG.into())
    }
    pub fn get(_account: &str) -> Result<Zeroizing<String>, String> {
        Err(MSG.into())
    }
    pub fn del(_account: &str) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_round_trip() {
        let d = tempfile::tempdir().unwrap();
        assert!(enabled_ids(d.path()).is_empty());
        set_marker(d.path(), "a", true).unwrap();
        set_marker(d.path(), "b", true).unwrap();
        set_marker(d.path(), "a", false).unwrap();
        let ids = enabled_ids(d.path());
        assert_eq!(ids.into_iter().collect::<Vec<_>>(), vec!["b".to_string()]);
        let raw = std::fs::read_to_string(d.path().join("quick_unlock.json")).unwrap();
        assert!(!raw.contains("key"), "marker holds ids only");
    }

    #[test]
    fn pin_marker_counts_and_resets() {
        let d = tempfile::tempdir().unwrap();
        assert!(!pin_enabled(d.path(), "v"));
        set_pin_marker(d.path(), "v", true).unwrap();
        assert!(pin_enabled(d.path(), "v"));
        assert_eq!(record_pin_failure(d.path(), "v").unwrap(), 1);
        assert_eq!(record_pin_failure(d.path(), "v").unwrap(), 2);
        reset_pin_failures(d.path(), "v").unwrap();
        assert_eq!(record_pin_failure(d.path(), "v").unwrap(), 1);
        set_pin_marker(d.path(), "v", false).unwrap();
        assert!(!pin_enabled(d.path(), "v"));
        // The marker never holds secrets.
        let raw = std::fs::read_to_string(d.path().join("quick_unlock_pin.json")).unwrap();
        assert!(!raw.contains("wrapped"));
    }

    #[test]
    fn pin_rules() {
        assert!(check_pin("1234").is_ok());
        assert!(check_pin("123456789012").is_ok());
        assert!(check_pin("123").is_err());
        assert!(check_pin("1234567890123").is_err());
        assert!(check_pin("12a4").is_err());
        assert!(check_pin("").is_err());
        assert!(check_pin("١٢٣٤").is_err(), "non-ASCII digits rejected");
    }

    #[test]
    fn pin_wrap_round_trip() {
        let key = [7u8; 32];
        let json = wrap_with_pin("v1", "246810", &key, KdfParams::insecure_for_tests()).unwrap();
        assert!(!json.contains("246810"), "PIN is never stored");
        let k = unwrap_with_pin("v1", "246810", &json)
            .unwrap()
            .expect("right PIN");
        assert_eq!(&k[..], &key);
        assert!(unwrap_with_pin("v1", "000000", &json).unwrap().is_none());
        assert!(
            unwrap_with_pin("v2", "246810", &json).is_err(),
            "bound to its vault"
        );
        assert!(unwrap_with_pin("v1", "246810", "{oops").is_err());
    }

    /// Exercises the real OS store when one is available; on headless CI with
    /// no Secret Service it must fail gracefully (an error, not a panic).
    #[test]
    fn keychain_round_trip_or_graceful_error() {
        let id = format!("test-{}", uuid_like());
        match store(&id, &[9u8; 32]) {
            Ok(()) => {
                let k = load(&id).expect("load after store");
                assert_eq!(&k[..], &[9u8; 32]);
                delete(&id).unwrap();
                assert!(load(&id).is_err());
            }
            Err(msg) => assert!(!msg.is_empty()),
        }
        delete(&id).unwrap_or_default();
    }

    fn uuid_like() -> String {
        format!("{:x}", rvaultwiki_core::now_ms())
    }
}
