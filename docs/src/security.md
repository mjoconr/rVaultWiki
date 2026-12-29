# Security and privacy

rVaultWiki is local-first and collects no telemetry, analytics or crash reports. There are no accounts, no advertising and no trackers. The full policy is in [PRIVACY.md](https://github.com/mjoconr/rVaultWiki/blob/main/PRIVACY.md).

## Vault encryption

- Your master password is turned into a key with **Argon2id** (64 MiB, 3 passes, 1 lane, 128-bit random salt). Parameters read from a file are capped.
- A random 256-bit data key is wrapped with the password-derived key using **XChaCha20-Poly1305**.
- Every record (page, secret, attachment, outline item, revision, sealed secret, mount and metadata) is encrypted with **XChaCha20-Poly1305**. The associated data binds each record to its `vault_id` and `record_id`, so records cannot be swapped between vaults or IDs.
- Deletes are authenticated, encrypted tombstones.
- Keys and secret values are wiped from memory on lock. Vault files are created readable only by the owner (`0600`), and backups stay encrypted.

## Sync server

The self-hosted rVaultSync server sees only ciphertext, record IDs, timestamps and sizes. Your master password and keys never leave your devices. Per-vault tokens are stored on the server as SHA-256 hashes, compared in constant time, and can be revoked or rotated.

## Shared vaults and mounts

- A shared vault has its own key. Members of a shared vault never receive your primary vault's key.
- A mount record (`mount_`) is stored encrypted inside your primary vault and holds what is needed to open the shared vault, so your other devices can open mounts automatically.
- Cross-vault links are one-way: pages in a mounted shared vault never suggest or reveal titles from your primary vault.
- Revoking a member revokes that member's sync token. The app deletes the local copy of a vault opened directly only if it is confirmed as a member vault; owner copies and vaults with an unknown role are kept. See [revoking access](shared-vaults.md#revoking-access). Revocation does not rotate the shared vault's data key, so a revoked member who kept an earlier copy could still read that copy. Change secrets that such a member could read.

## Sealed secret drop-box

- The owner holds an **X25519** keypair. The private key is stored wrapped with a separate passphrase (Argon2id) inside the owner's primary vault, or in a `0600` file for CLI setup.
- To deposit, the sender creates an ephemeral X25519 key, does a key agreement with the owner's public key (rejecting low-order keys), derives a key with **HKDF-SHA256**, and encrypts with **XChaCha20-Poly1305** using a fresh random nonce.
- The associated data binds the ciphertext to the vault, secret ID, outline item and key fingerprint, so a deposit cannot be moved to another item or vault.
- The **key fingerprint** (`key_id`) is the SHA-256 of the owner's public key, as 64 lowercase hex characters. Deposits require the pinned fingerprint and fail if the published key does not match.
- Only someone holding the private key and its passphrase can open a deposit. The agent CLI has no unseal command.
- Timeline entries record that a secret was deposited or collected, with its label, never its value.

## Outline history

Outline revisions are append-only and encrypted like every other record. Concurrent edits are kept as conflict revisions. Pruning is manual and owner-only, and never removes unsynced revisions, unresolved conflicts or current revisions.

## Limits

rVaultWiki is a personal project and has not had an independent security audit. There is no password recovery.
