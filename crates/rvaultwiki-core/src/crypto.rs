//! Cryptography.
//!
//! * Password → KEK with **Argon2id** (memory-hard; params stored with the vault).
//! * Random 256-bit vault **data key (DEK)** wrapped by the KEK.
//! * Every record encrypted with **XChaCha20-Poly1305** (random 192-bit nonce)
//!   and bound to `vault_id || record_id` via AEAD associated data, so a
//!   ciphertext cannot be swapped between records or vaults undetected.
//! * Secrets live in [`zeroize::Zeroizing`] buffers and are wiped on drop.

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::{
    aead::{Aead, KeyInit, Payload},
    XChaCha20Poly1305, XNonce,
};
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{Error, Result};

/// Ciphertext format version byte.
const CT_VERSION: u8 = 1;
const NONCE_LEN: usize = 24;
pub const KEY_LEN: usize = 32;

/// A 256-bit symmetric key that is wiped from memory on drop.
#[derive(Clone)]
pub struct SecretKey(Zeroizing<[u8; KEY_LEN]>);

impl SecretKey {
    pub fn generate() -> Self {
        let mut k = Zeroizing::new([0u8; KEY_LEN]);
        OsRng.fill_bytes(k.as_mut());
        Self(k)
    }
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != KEY_LEN {
            return Err(Error::Invalid("bad key length".into()));
        }
        let mut k = Zeroizing::new([0u8; KEY_LEN]);
        k.copy_from_slice(bytes);
        Ok(Self(k))
    }
    pub fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }
}

impl std::fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretKey(<redacted>)")
    }
}

/// Upper bounds accepted for Argon2id parameters read from a vault file or a
/// key bundle downloaded from the sync server. They stop a malicious or
/// corrupted bundle from making the app allocate gigabytes / spin for minutes
/// (denial of service) before the password is even checked.
pub const MAX_M_COST_KIB: u32 = 1024 * 1024; // 1 GiB
pub const MAX_T_COST: u32 = 64;
pub const MAX_P_COST: u32 = 16;
/// Minimum salt length accepted (bytes).
pub const MIN_SALT_LEN: usize = 16;

/// Argon2id parameters (not secret; stored alongside the vault).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KdfParams {
    pub algorithm: String,
    /// Memory cost in KiB.
    pub m_cost: u32,
    pub t_cost: u32,
    pub p_cost: u32,
    /// Base64 salt (16 bytes).
    pub salt: String,
}

impl KdfParams {
    /// Production defaults: 64 MiB, 3 passes, 1 lane (≈0.5 s on a laptop).
    pub fn recommended() -> Self {
        Self::with_cost(64 * 1024, 3, 1)
    }

    /// Cheap parameters for unit tests only.
    pub fn insecure_for_tests() -> Self {
        Self::with_cost(256, 1, 1)
    }

    pub fn with_cost(m_cost: u32, t_cost: u32, p_cost: u32) -> Self {
        let mut salt = [0u8; 16];
        OsRng.fill_bytes(&mut salt);
        Self {
            algorithm: "argon2id-v19".into(),
            m_cost,
            t_cost,
            p_cost,
            salt: b64(&salt),
        }
    }

    /// Derive a 256-bit key from `password`.
    pub fn derive(&self, password: &str) -> Result<SecretKey> {
        if self.algorithm != "argon2id-v19" {
            return Err(Error::Kdf(format!("unsupported kdf {}", self.algorithm)));
        }
        self.check_bounds()?;
        let salt = Zeroizing::new(unb64(&self.salt)?);
        if salt.len() < MIN_SALT_LEN {
            return Err(Error::Kdf("salt too short".into()));
        }
        let params = Params::new(self.m_cost, self.t_cost, self.p_cost, Some(KEY_LEN))
            .map_err(|e| Error::Kdf(e.to_string()))?;
        let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
        let mut out = Zeroizing::new([0u8; KEY_LEN]);
        argon
            .hash_password_into(password.as_bytes(), &salt, out.as_mut())
            .map_err(|e| Error::Kdf(e.to_string()))?;
        Ok(SecretKey(out))
    }

    /// Reject parameters outside the sane range (see [`MAX_M_COST_KIB`]).
    fn check_bounds(&self) -> Result<()> {
        if self.m_cost > MAX_M_COST_KIB || self.t_cost > MAX_T_COST || self.p_cost > MAX_P_COST {
            return Err(Error::Kdf(format!(
                "refusing excessive Argon2 parameters (m={} KiB, t={}, p={})",
                self.m_cost, self.t_cost, self.p_cost
            )));
        }
        Ok(())
    }
}

/// Password-wrapped vault key. Safe to store on disk and on the sync server:
/// without the master password it is useless.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyBundle {
    pub format: u32,
    pub vault_id: String,
    pub kdf: KdfParams,
    /// Base64 of the DEK encrypted with the password-derived KEK.
    pub wrapped_key: String,
}

impl KeyBundle {
    pub fn create(vault_id: &str, password: &str, kdf: KdfParams, dek: &SecretKey) -> Result<Self> {
        let kek = kdf.derive(password)?;
        let wrapped = encrypt(&kek, dek.as_bytes(), &Self::aad(vault_id))?;
        Ok(Self {
            format: 1,
            vault_id: vault_id.to_string(),
            kdf,
            wrapped_key: b64(&wrapped),
        })
    }

    /// Unwrap the DEK. Returns [`Error::WrongPassword`] on a bad password.
    pub fn unlock(&self, password: &str) -> Result<SecretKey> {
        let kek = self.kdf.derive(password)?;
        let wrapped = unb64(&self.wrapped_key)?;
        let dek = decrypt(&kek, &wrapped, &Self::aad(&self.vault_id))
            .map_err(|_| Error::WrongPassword)?;
        SecretKey::from_bytes(&dek)
    }

    fn aad(vault_id: &str) -> Vec<u8> {
        format!("rvaultwiki-keybundle-v1|{vault_id}").into_bytes()
    }
}

/// Encrypt `plaintext` → `version(1) || nonce(24) || ciphertext+tag`.
pub fn encrypt(key: &SecretKey, plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
    let cipher = XChaCha20Poly1305::new(key.as_bytes().into());
    let mut nonce = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce);
    let ct = cipher
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| Error::Encrypt)?;
    let mut out = Vec::with_capacity(1 + NONCE_LEN + ct.len());
    out.push(CT_VERSION);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Ok(out)
}

/// Decrypt data produced by [`encrypt`]; fails on wrong key, tampering or AAD mismatch.
pub fn decrypt(key: &SecretKey, data: &[u8], aad: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    if data.len() < 1 + NONCE_LEN + 16 || data[0] != CT_VERSION {
        return Err(Error::Decrypt);
    }
    let cipher = XChaCha20Poly1305::new(key.as_bytes().into());
    let nonce = XNonce::from_slice(&data[1..1 + NONCE_LEN]);
    cipher
        .decrypt(
            nonce,
            Payload {
                msg: &data[1 + NONCE_LEN..],
                aad,
            },
        )
        .map(Zeroizing::new)
        .map_err(|_| Error::Decrypt)
}

/// Plaintext sealed inside a tombstone (a deleted record).
const TOMBSTONE_MAGIC: &[u8] = b"rvaultwiki-deleted-v1";

/// AEAD associated data for a tombstone. Distinct from [`record_aad`] so a
/// live record's ciphertext can never be passed off as a deletion (or vice versa).
fn tombstone_aad(vault_id: &str, record_id: &str) -> Vec<u8> {
    format!("rvaultwiki-tombstone-v1|{vault_id}|{record_id}").into_bytes()
}

/// Authenticated deletion marker for `record_id`. Without it the sync server
/// (or anyone holding the sync token) could forge "deleted" envelopes and wipe
/// records on every device.
pub fn seal_tombstone(key: &SecretKey, vault_id: &str, record_id: &str) -> Result<Vec<u8>> {
    encrypt(key, TOMBSTONE_MAGIC, &tombstone_aad(vault_id, record_id))
}

/// `true` only for a tombstone produced by [`seal_tombstone`] for this exact
/// vault + record under `key`.
pub fn verify_tombstone(key: &SecretKey, vault_id: &str, record_id: &str, data: &[u8]) -> bool {
    decrypt(key, data, &tombstone_aad(vault_id, record_id))
        .is_ok_and(|p| p.as_slice() == TOMBSTONE_MAGIC)
}

/// AEAD associated data for a vault record.
pub fn record_aad(vault_id: &str, record_id: &str) -> Vec<u8> {
    format!("rvaultwiki-record-v1|{vault_id}|{record_id}").into_bytes()
}

pub fn b64(data: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(data)
}

pub fn unb64(s: &str) -> Result<Vec<u8>> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .decode(s)
        .map_err(|e| Error::Invalid(format!("base64: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let k = SecretKey::generate();
        let ct = encrypt(&k, b"hello secret", b"aad").unwrap();
        assert_eq!(&decrypt(&k, &ct, b"aad").unwrap()[..], b"hello secret");
        assert!(!ct.windows(6).any(|w| w == b"secret"));
    }

    #[test]
    fn nonces_are_random() {
        let k = SecretKey::generate();
        assert_ne!(
            encrypt(&k, b"x", b"").unwrap(),
            encrypt(&k, b"x", b"").unwrap()
        );
    }

    #[test]
    fn wrong_key_rejected() {
        let ct = encrypt(&SecretKey::generate(), b"data", b"a").unwrap();
        assert!(matches!(
            decrypt(&SecretKey::generate(), &ct, b"a"),
            Err(Error::Decrypt)
        ));
    }

    #[test]
    fn tampered_ciphertext_rejected() {
        let k = SecretKey::generate();
        let mut ct = encrypt(&k, b"data data data", b"a").unwrap();
        let last = ct.len() - 1;
        ct[last] ^= 0x01;
        assert!(decrypt(&k, &ct, b"a").is_err());
        let mut ct2 = encrypt(&k, b"data data data", b"a").unwrap();
        ct2[30] ^= 0x80;
        assert!(decrypt(&k, &ct2, b"a").is_err());
        assert!(decrypt(&k, &ct2[..10], b"a").is_err());
    }

    #[test]
    fn tampered_aad_rejected() {
        let k = SecretKey::generate();
        let ct = encrypt(&k, b"data", &record_aad("v1", "r1")).unwrap();
        assert!(decrypt(&k, &ct, &record_aad("v1", "r2")).is_err());
        assert!(decrypt(&k, &ct, &record_aad("v2", "r1")).is_err());
        assert!(decrypt(&k, &ct, &record_aad("v1", "r1")).is_ok());
    }

    #[test]
    fn kdf_deterministic_and_salted() {
        let p = KdfParams::insecure_for_tests();
        assert_eq!(
            p.derive("pw").unwrap().as_bytes(),
            p.derive("pw").unwrap().as_bytes()
        );
        assert_ne!(
            p.derive("pw").unwrap().as_bytes(),
            p.derive("pw2").unwrap().as_bytes()
        );
        let p2 = KdfParams::insecure_for_tests();
        assert_ne!(
            p.derive("pw").unwrap().as_bytes(),
            p2.derive("pw").unwrap().as_bytes()
        );
    }

    #[test]
    fn kdf_rejects_excessive_or_weak_params() {
        let mut p = KdfParams::insecure_for_tests();
        p.m_cost = MAX_M_COST_KIB + 1;
        assert!(matches!(p.derive("pw"), Err(Error::Kdf(_))));
        let mut p = KdfParams::insecure_for_tests();
        p.t_cost = MAX_T_COST + 1;
        assert!(matches!(p.derive("pw"), Err(Error::Kdf(_))));
        let mut p = KdfParams::insecure_for_tests();
        p.p_cost = MAX_P_COST + 1;
        assert!(matches!(p.derive("pw"), Err(Error::Kdf(_))));
        let mut p = KdfParams::insecure_for_tests();
        p.salt = b64(&[0u8; 8]);
        assert!(matches!(p.derive("pw"), Err(Error::Kdf(_))));
        let r = KdfParams::recommended();
        assert!(r.m_cost >= 19 * 1024 && r.t_cost >= 2, "OWASP minimum");
    }

    #[test]
    fn tombstones_are_bound_to_vault_and_record() {
        let k = SecretKey::generate();
        let t = seal_tombstone(&k, "v1", "r1").unwrap();
        assert!(verify_tombstone(&k, "v1", "r1", &t));
        assert!(!verify_tombstone(&k, "v1", "r2", &t));
        assert!(!verify_tombstone(&k, "v2", "r1", &t));
        assert!(!verify_tombstone(&SecretKey::generate(), "v1", "r1", &t));
        assert!(!verify_tombstone(&k, "v1", "r1", &[]));
        // A live record ciphertext is not a tombstone, even for the same id.
        let live = encrypt(&k, TOMBSTONE_MAGIC, &record_aad("v1", "r1")).unwrap();
        assert!(!verify_tombstone(&k, "v1", "r1", &live));
    }

    #[test]
    fn keybundle_wrong_password() {
        let dek = SecretKey::generate();
        let kb = KeyBundle::create(
            "vault",
            "correct horse",
            KdfParams::insecure_for_tests(),
            &dek,
        )
        .unwrap();
        assert_eq!(
            kb.unlock("correct horse").unwrap().as_bytes(),
            dek.as_bytes()
        );
        assert!(matches!(kb.unlock("wrong"), Err(Error::WrongPassword)));
        let mut moved = kb.clone();
        moved.vault_id = "other".into();
        assert!(matches!(
            moved.unlock("correct horse"),
            Err(Error::WrongPassword)
        ));
    }
}
