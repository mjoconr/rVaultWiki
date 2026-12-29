//! Write-only sealed secrets (public-key drop-box).
//!
//! Agents holding only the recipient's X25519 public key can deposit encrypted
//! credentials into a shared coordination vault without ever being able to
//! unseal them (or any other agent's deposited secrets). Only the vault owner,
//! who holds the corresponding X25519 private key in their personal vault or
//! local key file, can unseal them.
//!
//! ## Wire & Cryptographic Specification (v1)
//! - Key agreement: ephemeral X25519 ECDH against the recipient's static X25519
//!   public key, rejecting non-contributory (low-order / all-zero) shared secrets.
//! - Key derivation: `HKDF-SHA256` with domain-separated salt and
//!   `info = "rvaultwiki:sealed-secret:hkdf-info:v1|" || ephemeral_pubkey || recipient_pubkey`.
//! - Encryption: `XChaCha20-Poly1305` with a fresh random 24-byte nonce and
//!   associated data `rvaultwiki:sealed-secret:v1:{vault_id}:{secret_id}:{node_id}:{key_id}`.
//! - Key fingerprint (`key_id`): full 64-character lowercase hex SHA-256 of the
//!   32-byte raw X25519 public key.

use chacha20poly1305::{
    aead::{Aead, KeyInit, Payload},
    XChaCha20Poly1305, XNonce,
};
use hkdf::Hkdf;
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::crypto::{self, KdfParams};
use crate::model::{SealedSecretKeyMeta, SealedSecretRecord, SecretKind};
use crate::{Error, Result};

/// Current sealed-secret ciphertext format version.
pub const SEALED_SECRET_VERSION: u32 = 1;
/// Current sealed-secret key / wrapped-key format version.
pub const SEALED_KEY_VERSION: u32 = 1;

const NONCE_LEN: usize = 24;
const SEALED_AAD_PREFIX: &str = "rvaultwiki:sealed-secret:v1";
const HKDF_SALT: &[u8] = b"rvaultwiki:sealed-secret:hkdf-salt:v1";
const HKDF_INFO_PREFIX: &[u8] = b"rvaultwiki:sealed-secret:hkdf-info:v1|";

/// Build a fresh X25519 secret from 32 bytes of OS randomness.
///
/// x25519-dalek 3 draws randomness through rand_core 0.10, while this workspace
/// uses rand 0.8, so the bytes are filled with the existing OsRng and loaded
/// directly. X25519 clamps the scalar during multiplication, so the resulting
/// key pairs and shared secrets are identical to those produced before.
fn random_static_secret() -> StaticSecret {
    let mut bytes = Zeroizing::new([0u8; 32]);
    OsRng.fill_bytes(&mut *bytes);
    StaticSecret::from(*bytes)
}

/// Deterministic fingerprint of a 32-byte X25519 public key:
/// full 64-character lowercase hex SHA-256 digest.
pub fn public_key_fingerprint(public_key: &[u8; 32]) -> String {
    let digest = Sha256::digest(public_key);
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

/// Validate [`SealedSecretKeyMeta`] and return its raw 32-byte public key.
///
/// Refuses unsupported versions, malformed keys, all-zero keys, and any
/// mismatch between `meta.key_id` and `SHA-256(public_key)`.
pub fn verify_key_meta(meta: &SealedSecretKeyMeta) -> Result<[u8; 32]> {
    if meta.version != SEALED_KEY_VERSION {
        return Err(Error::Invalid(format!(
            "unsupported sealed secret key version {}",
            meta.version
        )));
    }
    let raw = crypto::unb64(&meta.public_key)?;
    if raw.len() != 32 {
        return Err(Error::Invalid(
            "sealed secret public key must be 32 bytes".into(),
        ));
    }
    let mut pk = [0u8; 32];
    pk.copy_from_slice(&raw);
    if pk.iter().all(|&b| b == 0) {
        return Err(Error::Invalid(
            "sealed secret public key must not be all zeros".into(),
        ));
    }
    let expected = public_key_fingerprint(&pk);
    if meta.key_id != expected {
        return Err(Error::Invalid(format!(
            "sealed secret key_id mismatch: vault metadata claims {}, expected {}",
            meta.key_id, expected
        )));
    }
    Ok(pk)
}

/// Owner's X25519 recipient keypair for unsealing write-only secrets.
///
/// The private key is wrapped in [`Zeroizing`] and wiped on drop.
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct SealedKeypair {
    secret: Zeroizing<[u8; 32]>,
    #[zeroize(skip)]
    public: [u8; 32],
}

impl std::fmt::Debug for SealedKeypair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SealedKeypair")
            .field("key_id", &self.key_id())
            .field("secret", &"<redacted>")
            .finish()
    }
}

impl SealedKeypair {
    /// Generate a fresh random X25519 keypair using OS randomness.
    pub fn generate() -> Self {
        let static_secret = random_static_secret();
        let public = PublicKey::from(&static_secret).to_bytes();
        let secret = Zeroizing::new(static_secret.to_bytes());
        Self { secret, public }
    }

    /// Reconstruct a keypair from raw 32-byte X25519 secret key bytes.
    pub fn from_secret_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != 32 {
            return Err(Error::Invalid("sealed private key must be 32 bytes".into()));
        }
        let mut raw = Zeroizing::new([0u8; 32]);
        raw.copy_from_slice(bytes);
        let static_secret = StaticSecret::from(*raw);
        let public = PublicKey::from(&static_secret).to_bytes();
        let secret = Zeroizing::new(static_secret.to_bytes());
        Ok(Self { secret, public })
    }

    /// Raw 32-byte X25519 public key.
    pub fn public_key_bytes(&self) -> &[u8; 32] {
        &self.public
    }

    /// Base64-encoded X25519 public key.
    pub fn public_key_b64(&self) -> String {
        crypto::b64(&self.public)
    }

    /// Deterministic 64-char lowercase hex SHA-256 fingerprint of the public key.
    pub fn key_id(&self) -> String {
        public_key_fingerprint(&self.public)
    }

    /// Public metadata safe to publish inside a shared coordination vault's `VaultMeta`.
    pub fn to_meta(&self) -> SealedSecretKeyMeta {
        SealedSecretKeyMeta {
            public_key: self.public_key_b64(),
            key_id: self.key_id(),
            version: SEALED_KEY_VERSION,
        }
    }

    /// Wrap the private key with a passphrase using Argon2id + XChaCha20-Poly1305.
    ///
    /// Suitable for storing on disk (owner key file, `0600`) or syncing inside
    /// the owner's personal primary vault.
    pub fn wrap(&self, password: &str, kdf: KdfParams) -> Result<WrappedSealedPrivateKey> {
        if password.is_empty() {
            return Err(Error::Invalid(
                "passphrase for wrapped sealed private key must not be empty".into(),
            ));
        }
        let key_id = self.key_id();
        let kek = kdf.derive(password)?;
        let aad = wrapped_key_aad(&key_id);
        let ct = crypto::encrypt(&kek, self.secret.as_slice(), &aad)?;
        Ok(WrappedSealedPrivateKey {
            version: SEALED_KEY_VERSION,
            key_id,
            public_key: self.public_key_b64(),
            kdf,
            wrapped_private_key: crypto::b64(&ct),
        })
    }

    /// Unwrap a passphrase-encrypted [`WrappedSealedPrivateKey`].
    pub fn unwrap(wrapped: &WrappedSealedPrivateKey, password: &str) -> Result<Self> {
        if wrapped.version != SEALED_KEY_VERSION {
            return Err(Error::Invalid(format!(
                "unsupported wrapped sealed key version {}",
                wrapped.version
            )));
        }
        let kek = wrapped.kdf.derive(password)?;
        let ct = crypto::unb64(&wrapped.wrapped_private_key)?;
        let aad = wrapped_key_aad(&wrapped.key_id);
        let plain = crypto::decrypt(&kek, &ct, &aad)?;
        let kp = Self::from_secret_bytes(&plain)?;
        if kp.key_id() != wrapped.key_id || kp.public_key_b64() != wrapped.public_key {
            return Err(Error::Invalid(
                "unwrapped private key does not match public key metadata".into(),
            ));
        }
        Ok(kp)
    }
}

/// Passphrase-wrapped X25519 recipient private key (Argon2id + XChaCha20-Poly1305).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WrappedSealedPrivateKey {
    pub version: u32,
    pub key_id: String,
    pub public_key: String,
    pub kdf: KdfParams,
    pub wrapped_private_key: String,
}

fn wrapped_key_aad(key_id: &str) -> Vec<u8> {
    format!("rvaultwiki:sealed-private-key:v1:{key_id}").into_bytes()
}

/// Plaintext payload sealed inside a [`SealedSecretRecord`].
///
/// Automatically zeroized on drop and redacted in `Debug`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct SealedSecretPayload {
    pub value: Zeroizing<String>,
    #[zeroize(skip)]
    pub kind: SecretKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
}

impl std::fmt::Debug for SealedSecretPayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SealedSecretPayload")
            .field("kind", &self.kind)
            .field("value", &"<redacted>")
            .field("username", &self.username.as_deref().map(|_| "<set>"))
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

/// Output of [`seal_secret`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedCiphertext {
    pub ephemeral_public_key: [u8; 32],
    pub nonce: [u8; NONCE_LEN],
    pub ciphertext: Vec<u8>,
}

/// Associated data binding a sealed secret to its exact vault, record, node, and recipient key.
pub fn sealed_aad(vault_id: &str, secret_id: &str, node_id: &str, key_id: &str) -> Vec<u8> {
    format!("{SEALED_AAD_PREFIX}:{vault_id}:{secret_id}:{node_id}:{key_id}").into_bytes()
}

fn derive_symmetric_key(
    shared_secret: &[u8; 32],
    ephemeral_pub: &[u8; 32],
    recipient_pub: &[u8; 32],
) -> Result<Zeroizing<[u8; 32]>> {
    let hk = Hkdf::<Sha256>::new(Some(HKDF_SALT), shared_secret);
    let mut info = Vec::with_capacity(HKDF_INFO_PREFIX.len() + 64);
    info.extend_from_slice(HKDF_INFO_PREFIX);
    info.extend_from_slice(ephemeral_pub);
    info.extend_from_slice(recipient_pub);
    let mut key = Zeroizing::new([0u8; 32]);
    hk.expand(&info, key.as_mut())
        .map_err(|_| Error::Invalid("HKDF expansion failed".into()))?;
    Ok(key)
}

/// Encrypt `payload` to `recipient_pubkey` using ephemeral X25519 + HKDF-SHA256 + XChaCha20-Poly1305.
pub fn seal_secret(
    recipient_pubkey: &[u8; 32],
    vault_id: &str,
    secret_id: &str,
    node_id: &str,
    key_id: &str,
    payload: &SealedSecretPayload,
) -> Result<SealedCiphertext> {
    let expected_id = public_key_fingerprint(recipient_pubkey);
    if key_id != expected_id {
        return Err(Error::Invalid(format!(
            "recipient key_id mismatch: got {key_id}, expected {expected_id}"
        )));
    }
    let ephemeral_secret = random_static_secret();
    let ephemeral_pub = PublicKey::from(&ephemeral_secret).to_bytes();
    let shared = ephemeral_secret.diffie_hellman(&PublicKey::from(*recipient_pubkey));
    if !shared.was_contributory() {
        return Err(Error::Invalid(
            "invalid or low-order recipient public key".into(),
        ));
    }
    let sym_key = derive_symmetric_key(shared.as_bytes(), &ephemeral_pub, recipient_pubkey)?;
    let plain = Zeroizing::new(serde_json::to_vec(payload)?);
    let mut nonce_bytes = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce_bytes);
    let aad = sealed_aad(vault_id, secret_id, node_id, key_id);
    let cipher = XChaCha20Poly1305::new(sym_key.as_ref().into());
    let ciphertext = cipher
        .encrypt(
            XNonce::from_slice(&nonce_bytes),
            Payload {
                msg: plain.as_slice(),
                aad: &aad,
            },
        )
        .map_err(|_| Error::Invalid("sealed secret encryption failed".into()))?;
    Ok(SealedCiphertext {
        ephemeral_public_key: ephemeral_pub,
        nonce: nonce_bytes,
        ciphertext,
    })
}

/// Decrypt a sealed secret using the owner's [`SealedKeypair`].
#[allow(clippy::too_many_arguments)]
pub fn unseal_secret(
    keypair: &SealedKeypair,
    vault_id: &str,
    secret_id: &str,
    node_id: &str,
    key_id: &str,
    ephemeral_pubkey: &[u8; 32],
    nonce: &[u8; NONCE_LEN],
    ciphertext: &[u8],
) -> Result<SealedSecretPayload> {
    if key_id != keypair.key_id() {
        return Err(Error::Invalid(format!(
            "sealed secret key_id {key_id} does not match recipient key {}",
            keypair.key_id()
        )));
    }
    let static_secret = StaticSecret::from(*keypair.secret);
    let shared = static_secret.diffie_hellman(&PublicKey::from(*ephemeral_pubkey));
    if !shared.was_contributory() {
        return Err(Error::Decrypt);
    }
    let sym_key = derive_symmetric_key(shared.as_bytes(), ephemeral_pubkey, &keypair.public)?;
    let aad = sealed_aad(vault_id, secret_id, node_id, key_id);
    let cipher = XChaCha20Poly1305::new(sym_key.as_ref().into());
    let plain = Zeroizing::new(
        cipher
            .decrypt(
                XNonce::from_slice(nonce),
                Payload {
                    msg: ciphertext,
                    aad: &aad,
                },
            )
            .map_err(|_| Error::Decrypt)?,
    );
    let payload: SealedSecretPayload = serde_json::from_slice(&plain)?;
    Ok(payload)
}

/// Convenience helper to unseal a [`SealedSecretRecord`].
pub fn unseal_record(
    keypair: &SealedKeypair,
    vault_id: &str,
    record: &SealedSecretRecord,
) -> Result<SealedSecretPayload> {
    if record.version != SEALED_SECRET_VERSION {
        return Err(Error::Invalid(format!(
            "unsupported sealed secret version {}",
            record.version
        )));
    }
    let eph_raw = crypto::unb64(&record.ephemeral_public_key)?;
    if eph_raw.len() != 32 {
        return Err(Error::Invalid("invalid ephemeral public key length".into()));
    }
    let mut eph = [0u8; 32];
    eph.copy_from_slice(&eph_raw);

    let nonce_raw = crypto::unb64(&record.nonce)?;
    if nonce_raw.len() != NONCE_LEN {
        return Err(Error::Invalid("invalid sealed secret nonce length".into()));
    }
    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(&nonce_raw);

    let ct = crypto::unb64(&record.sealed)?;
    unseal_secret(
        keypair,
        vault_id,
        &record.id,
        &record.node_id,
        &record.key_id,
        &eph,
        &nonce,
        &ct,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> [u8; 32] {
        assert_eq!(s.len(), 64);
        let mut out = [0u8; 32];
        for (i, b) in out.iter_mut().enumerate() {
            *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap();
        }
        out
    }

    /// RFC 7748 section 6.1 Diffie-Hellman vectors. Proves the X25519 key
    /// agreement (public keys and shared secret) is unchanged by the
    /// x25519-dalek upgrade, so existing sealed records and key files keep
    /// decrypting.
    #[test]
    fn rfc7748_section_6_1_vectors() {
        let alice_priv = hex("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a");
        let alice_pub = hex("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a");
        let bob_priv = hex("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb");
        let bob_pub = hex("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f");
        let shared = hex("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");

        let alice = SealedKeypair::from_secret_bytes(&alice_priv).unwrap();
        let bob = SealedKeypair::from_secret_bytes(&bob_priv).unwrap();
        assert_eq!(alice.public_key_bytes(), &alice_pub);
        assert_eq!(bob.public_key_bytes(), &bob_pub);

        let ab = StaticSecret::from(alice_priv).diffie_hellman(&PublicKey::from(bob_pub));
        let ba = StaticSecret::from(bob_priv).diffie_hellman(&PublicKey::from(alice_pub));
        assert!(ab.was_contributory() && ba.was_contributory());
        assert_eq!(ab.as_bytes(), &shared);
        assert_eq!(ba.as_bytes(), &shared);
    }
}
