//! SQLite-backed OAuth 2.1 storage for `oauth-as`.
//!
//! Tokens are looked up by their SHA-256 hash; record payloads are encrypted
//! at rest with a random 32-byte key file kept beside the database (0600).
//! No bearer token, authorization code or device code is stored in plaintext.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use oauth_as::authorization::{AuthorizationCodeRecord, AuthorizationCodeState};
use oauth_as::client::{Client, ClientId};
use oauth_as::device::{normalize_user_code, DeviceGrant, DeviceGrantState};
use oauth_as::store::{RevocationBarrier, RevocationWindow, Storage, StorageError, WriteOutcome};
use oauth_as::token::{IssuedToken, RefreshTokenRecord};
use rand::RngCore;
use rusqlite::{params, Connection, OptionalExtension};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub struct SqliteStorage {
    db: Mutex<Connection>,
    cipher: XChaCha20Poly1305,
    key_path: PathBuf,
}

impl SqliteStorage {
    pub fn open(db_path: &Path) -> Result<Self, String> {
        if let Some(parent) = db_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
            }
        }
        let key_path = key_path_for(db_path);
        let key = load_or_create_key(&key_path)?;
        let cipher = XChaCha20Poly1305::new_from_slice(&key)
            .map_err(|_| "invalid OAuth store key length".to_string())?;
        let conn = Connection::open(db_path)
            .map_err(|e| format!("cannot open OAuth store {}: {e}", db_path.display()))?;
        init_schema(&conn).map_err(|e| format!("cannot initialise OAuth store: {e}"))?;
        Ok(Self {
            db: Mutex::new(conn),
            cipher,
            key_path,
        })
    }

    pub fn key_path(&self) -> &Path {
        &self.key_path
    }

    fn conn(&self) -> Result<std::sync::MutexGuard<'_, Connection>, StorageError> {
        self.db
            .lock()
            .map_err(|_| StorageError::new("OAuth store lock poisoned"))
    }

    fn seal_value(&self, value: &Value) -> Result<Vec<u8>, StorageError> {
        let plain = serde_json::to_vec(value).map_err(|e| StorageError::new(e.to_string()))?;
        let mut nonce = [0u8; 24];
        rand::rngs::OsRng.fill_bytes(&mut nonce);
        let ct = self
            .cipher
            .encrypt(XNonce::from_slice(&nonce), plain.as_slice())
            .map_err(|_| StorageError::new("OAuth record encryption failed"))?;
        let mut out = Vec::with_capacity(24 + ct.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ct);
        Ok(out)
    }

    fn open_value(&self, blob: &[u8]) -> Result<Value, StorageError> {
        if blob.len() <= 24 {
            return Err(StorageError::new("corrupt OAuth record"));
        }
        let (nonce, ct) = blob.split_at(24);
        let plain = self
            .cipher
            .decrypt(XNonce::from_slice(nonce), ct)
            .map_err(|_| StorageError::new("OAuth record decryption failed"))?;
        serde_json::from_slice(&plain).map_err(|e| StorageError::new(e.to_string()))
    }

    fn seal_typed<T: Serialize>(&self, value: &T) -> Result<Vec<u8>, StorageError> {
        let value = serde_json::to_value(value).map_err(|e| StorageError::new(e.to_string()))?;
        self.seal_value(&value)
    }

    fn seal_stripped<T: Serialize>(
        &self,
        value: &T,
        strip_field: &str,
    ) -> Result<Vec<u8>, StorageError> {
        let mut value =
            serde_json::to_value(value).map_err(|e| StorageError::new(e.to_string()))?;
        if let Some(obj) = value.as_object_mut() {
            if obj.contains_key(strip_field) {
                obj.insert(strip_field.to_string(), Value::String(String::new()));
            }
        }
        self.seal_value(&value)
    }

    fn open_typed<T: DeserializeOwned>(&self, blob: &[u8]) -> Result<T, StorageError> {
        let value = self.open_value(blob)?;
        serde_json::from_value(value).map_err(|e| StorageError::new(e.to_string()))
    }

    fn open_with_field<T: DeserializeOwned>(
        &self,
        blob: &[u8],
        field: &str,
        token: &str,
    ) -> Result<T, StorageError> {
        let mut value = self.open_value(blob)?;
        if let Some(obj) = value.as_object_mut() {
            obj.insert(field.to_string(), Value::String(token.to_string()));
        }
        serde_json::from_value(value).map_err(|e| StorageError::new(e.to_string()))
    }

    fn record_barrier(
        conn: &Connection,
        barrier: RevocationBarrier,
        window: RevocationWindow,
    ) -> Result<(), StorageError> {
        let (scope, id, subject) = match barrier {
            RevocationBarrier::Client(client_id) => {
                ("client", client_id.as_str().to_string(), String::new())
            }
            RevocationBarrier::TokenFamily(family) => ("family", family.to_string(), String::new()),
            RevocationBarrier::Consent { client_id, subject } => (
                "consent",
                client_id.as_str().to_string(),
                subject.to_string(),
            ),
        };
        if id.is_empty() {
            return Err(StorageError::new("empty revocation scope"));
        }
        let recorded = to_ms(window.recorded_at);
        let until = to_ms(window.until);
        conn.execute(
            "INSERT INTO barriers(scope, id, subject, recorded_at, until)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(scope, id, subject) DO UPDATE SET
                recorded_at = MAX(recorded_at, excluded.recorded_at),
                until = MAX(until, excluded.until)",
            params![scope, id, subject, recorded, until],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    fn is_revoked(
        conn: &Connection,
        client_id: &ClientId,
        family_id: Option<&str>,
        subject: Option<&str>,
        grant_established_at: SystemTime,
    ) -> Result<bool, StorageError> {
        let established = to_ms(grant_established_at);
        let has_client: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM clients WHERE client_id = ?1",
                params![client_id.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql_err)?;
        let client_barrier: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM barriers
                 WHERE scope = 'client' AND id = ?1 AND subject = ''
                   AND (recorded_at >= ?2 OR ?3 IS NULL)
                 LIMIT 1",
                params![client_id.as_str(), established, has_client],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql_err)?;
        if client_barrier.is_some() {
            return Ok(true);
        }
        if let Some(subject) = subject {
            let consent_barrier: Option<i64> = conn
                .query_row(
                    "SELECT 1 FROM barriers
                     WHERE scope = 'consent' AND id = ?1 AND subject = ?2 AND recorded_at >= ?3
                     LIMIT 1",
                    params![client_id.as_str(), subject, established],
                    |r| r.get(0),
                )
                .optional()
                .map_err(sql_err)?;
            if consent_barrier.is_some() {
                return Ok(true);
            }
        }
        if let Some(family_id) = family_id {
            let family_barrier: Option<i64> = conn
                .query_row(
                    "SELECT 1 FROM barriers WHERE scope = 'family' AND id = ?1 AND subject = '' LIMIT 1",
                    params![family_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(sql_err)?;
            if family_barrier.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

impl Storage for SqliteStorage {
    async fn get_client(
        &self,
        client_id: &ClientId,
    ) -> Result<Option<std::sync::Arc<Client>>, StorageError> {
        let conn = self.conn()?;
        let blob: Option<Vec<u8>> = conn
            .query_row(
                "SELECT json FROM clients WHERE client_id = ?1",
                params![client_id.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql_err)?;
        match blob {
            Some(blob) => Ok(Some(std::sync::Arc::new(self.open_typed(&blob)?))),
            None => Ok(None),
        }
    }

    async fn put_client(&self, client: Client) -> Result<(), StorageError> {
        let conn = self.conn()?;
        let blob = self.seal_typed(&client)?;
        conn.execute(
            "INSERT INTO clients(client_id, json) VALUES (?1, ?2)
             ON CONFLICT(client_id) DO UPDATE SET json = excluded.json",
            params![client.client_id.as_str(), blob],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    async fn compare_and_swap_client(
        &self,
        expected: &Client,
        updated: Client,
    ) -> Result<bool, StorageError> {
        let conn = self.conn()?;
        let blob: Option<Vec<u8>> = conn
            .query_row(
                "SELECT json FROM clients WHERE client_id = ?1",
                params![updated.client_id.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql_err)?;
        let Some(blob) = blob else { return Ok(false) };
        let current: Client = self.open_typed(&blob)?;
        if &current != expected {
            return Ok(false);
        }
        let new_blob = self.seal_typed(&updated)?;
        conn.execute(
            "UPDATE clients SET json = ?1 WHERE client_id = ?2",
            params![new_blob, updated.client_id.as_str()],
        )
        .map_err(sql_err)?;
        Ok(true)
    }

    async fn delete_client(
        &self,
        client_id: &ClientId,
        window: RevocationWindow,
    ) -> Result<bool, StorageError> {
        if client_id.as_str().is_empty() {
            return Err(StorageError::new("empty client_id"));
        }
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sql_err)?;
        let existed = tx
            .execute(
                "DELETE FROM clients WHERE client_id = ?1",
                params![client_id.as_str()],
            )
            .map_err(sql_err)?
            > 0;
        Self::record_barrier(&tx, RevocationBarrier::Client(client_id.clone()), window)?;
        for table in ["tokens", "refresh_tokens", "auth_codes", "device_grants"] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE client_id = ?1"),
                params![client_id.as_str()],
            )
            .map_err(sql_err)?;
        }
        tx.commit().map_err(sql_err)?;
        Ok(existed)
    }

    async fn put_device_grant(&self, grant: DeviceGrant) -> Result<(), StorageError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sql_err)?;
        let device_hash = hash_str(&grant.device_code);
        let user_hash = hash_str(&normalize_user_code(&grant.user_code));
        let owner: Option<String> = tx
            .query_row(
                "SELECT device_code_hash FROM device_grants WHERE user_code_hash = ?1",
                params![user_hash],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql_err)?;
        if owner.as_deref().is_some_and(|o| o != device_hash) {
            return Err(StorageError::new(
                "user code is already indexed for a different device_code",
            ));
        }
        let blob = self.seal_typed(&grant)?;
        tx.execute(
            "DELETE FROM device_grants WHERE device_code_hash = ?1",
            params![device_hash],
        )
        .map_err(sql_err)?;
        tx.execute(
            "INSERT INTO device_grants(device_code_hash, user_code_hash, client_id, expires_at, json)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                device_hash,
                user_hash,
                grant.client_id.as_str(),
                to_ms(grant.expires_at),
                blob
            ],
        )
        .map_err(sql_err)?;
        tx.commit().map_err(sql_err)?;
        Ok(())
    }

    async fn get_device_grant(
        &self,
        device_code: &str,
    ) -> Result<Option<DeviceGrant>, StorageError> {
        let conn = self.conn()?;
        let blob: Option<Vec<u8>> = conn
            .query_row(
                "SELECT json FROM device_grants WHERE device_code_hash = ?1",
                params![hash_str(device_code)],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql_err)?;
        match blob {
            Some(blob) => Ok(Some(self.open_typed(&blob)?)),
            None => Ok(None),
        }
    }

    async fn find_device_grant_by_user_code(
        &self,
        normalized_user_code: &str,
    ) -> Result<Option<DeviceGrant>, StorageError> {
        let conn = self.conn()?;
        let blob: Option<Vec<u8>> = conn
            .query_row(
                "SELECT json FROM device_grants WHERE user_code_hash = ?1",
                params![hash_str(normalized_user_code)],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql_err)?;
        match blob {
            Some(blob) => Ok(Some(self.open_typed(&blob)?)),
            None => Ok(None),
        }
    }

    async fn take_device_grant(
        &self,
        device_code: &str,
    ) -> Result<Option<DeviceGrant>, StorageError> {
        let conn = self.conn()?;
        let blob: Option<Vec<u8>> = conn
            .query_row(
                "DELETE FROM device_grants WHERE device_code_hash = ?1 RETURNING json",
                params![hash_str(device_code)],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql_err)?;
        match blob {
            Some(blob) => Ok(Some(self.open_typed(&blob)?)),
            None => Ok(None),
        }
    }

    async fn compare_and_swap_device_grant(
        &self,
        expected: &DeviceGrantState,
        updated: DeviceGrant,
    ) -> Result<bool, StorageError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sql_err)?;
        let device_hash = hash_str(&updated.device_code);
        let blob: Option<Vec<u8>> = tx
            .query_row(
                "SELECT json FROM device_grants WHERE device_code_hash = ?1",
                params![device_hash],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql_err)?;
        let Some(blob) = blob else { return Ok(false) };
        let current: DeviceGrant = self.open_typed(&blob)?;
        if current.state != *expected {
            return Ok(false);
        }
        let user_hash = hash_str(&normalize_user_code(&updated.user_code));
        let owner: Option<String> = tx
            .query_row(
                "SELECT device_code_hash FROM device_grants WHERE user_code_hash = ?1",
                params![user_hash],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql_err)?;
        if owner.as_deref().is_some_and(|o| o != device_hash) {
            return Err(StorageError::new(
                "user code is already indexed for a different device_code",
            ));
        }
        let new_blob = self.seal_typed(&updated)?;
        tx.execute(
            "UPDATE device_grants SET user_code_hash = ?1, json = ?2, expires_at = ?3
             WHERE device_code_hash = ?4",
            params![user_hash, new_blob, to_ms(updated.expires_at), device_hash],
        )
        .map_err(sql_err)?;
        tx.commit().map_err(sql_err)?;
        Ok(true)
    }

    async fn put_authorization_code(
        &self,
        record: AuthorizationCodeRecord,
    ) -> Result<(), StorageError> {
        let conn = self.conn()?;
        let key = hash_str(&record.code);
        let blob = self.seal_stripped(&record, "code")?;
        conn.execute(
            "INSERT INTO auth_codes(key_hash, client_id, expires_at, json)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(key_hash) DO UPDATE SET
                client_id = excluded.client_id, expires_at = excluded.expires_at, json = excluded.json",
            params![key, record.client_id.as_str(), to_ms(record.expires_at), blob],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    async fn compare_and_swap_authorization_code(
        &self,
        expected: &AuthorizationCodeState,
        updated: AuthorizationCodeRecord,
    ) -> Result<bool, StorageError> {
        let conn = self.conn()?;
        let key = hash_str(&updated.code);
        let blob: Option<Vec<u8>> = conn
            .query_row(
                "SELECT json FROM auth_codes WHERE key_hash = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql_err)?;
        let Some(blob) = blob else { return Ok(false) };
        let current: AuthorizationCodeRecord =
            self.open_with_field(&blob, "code", &updated.code)?;
        if current.state != *expected {
            return Ok(false);
        }
        let new_blob = self.seal_stripped(&updated, "code")?;
        conn.execute(
            "UPDATE auth_codes SET json = ?1, expires_at = ?2 WHERE key_hash = ?3",
            params![new_blob, to_ms(updated.expires_at), key],
        )
        .map_err(sql_err)?;
        Ok(true)
    }

    async fn take_authorization_code(
        &self,
        code: &str,
    ) -> Result<Option<AuthorizationCodeRecord>, StorageError> {
        let conn = self.conn()?;
        let blob: Option<Vec<u8>> = conn
            .query_row(
                "DELETE FROM auth_codes WHERE key_hash = ?1 RETURNING json",
                params![hash_str(code)],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql_err)?;
        match blob {
            Some(blob) => Ok(Some(self.open_with_field(&blob, "code", code)?)),
            None => Ok(None),
        }
    }

    async fn put_token(&self, token: IssuedToken) -> Result<WriteOutcome, StorageError> {
        let mut conn = self.conn()?;
        if Self::is_revoked(
            &conn,
            &token.client_id,
            token.family_id.as_deref(),
            token.subject.as_deref(),
            token.grant_established_at,
        )? {
            return Ok(WriteOutcome::RefusedRevoked);
        }
        let tx = conn.transaction().map_err(sql_err)?;
        let key = hash_str(&token.access_token);
        let blob = self.seal_stripped(&token, "access_token")?;
        tx.execute(
            "INSERT INTO tokens(key_hash, client_id, family_id, subject, grant_established_at, expires_at, json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(key_hash) DO UPDATE SET
                client_id = excluded.client_id, family_id = excluded.family_id,
                subject = excluded.subject, grant_established_at = excluded.grant_established_at,
                expires_at = excluded.expires_at, json = excluded.json",
            params![
                key,
                token.client_id.as_str(),
                token.family_id,
                token.subject,
                to_ms(token.grant_established_at),
                to_ms(token.expires_at),
                blob
            ],
        )
        .map_err(sql_err)?;
        tx.commit().map_err(sql_err)?;
        Ok(WriteOutcome::Applied)
    }

    async fn get_token(
        &self,
        access_token: &str,
    ) -> Result<Option<std::sync::Arc<IssuedToken>>, StorageError> {
        let conn = self.conn()?;
        let blob: Option<Vec<u8>> = conn
            .query_row(
                "SELECT json FROM tokens WHERE key_hash = ?1",
                params![hash_str(access_token)],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql_err)?;
        match blob {
            Some(blob) => Ok(Some(std::sync::Arc::new(self.open_with_field(
                &blob,
                "access_token",
                access_token,
            )?))),
            None => Ok(None),
        }
    }

    async fn delete_token(&self, access_token: &str) -> Result<(), StorageError> {
        let conn = self.conn()?;
        conn.execute(
            "DELETE FROM tokens WHERE key_hash = ?1",
            params![hash_str(access_token)],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    async fn put_refresh_token(
        &self,
        record: RefreshTokenRecord,
    ) -> Result<WriteOutcome, StorageError> {
        let mut conn = self.conn()?;
        if Self::is_revoked(
            &conn,
            &record.client_id,
            Some(&record.family_id),
            record.subject.as_deref(),
            record.grant_established_at,
        )? {
            return Ok(WriteOutcome::RefusedRevoked);
        }
        let tx = conn.transaction().map_err(sql_err)?;
        let key = hash_str(&record.refresh_token);
        let blob = self.seal_stripped(&record, "refresh_token")?;
        tx.execute(
            "INSERT INTO refresh_tokens(key_hash, client_id, family_id, subject, grant_established_at, expires_at, json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(key_hash) DO UPDATE SET
                client_id = excluded.client_id, family_id = excluded.family_id,
                subject = excluded.subject, grant_established_at = excluded.grant_established_at,
                expires_at = excluded.expires_at, json = excluded.json",
            params![
                key,
                record.client_id.as_str(),
                record.family_id,
                record.subject,
                to_ms(record.grant_established_at),
                record.expires_at.map(to_ms),
                blob
            ],
        )
        .map_err(sql_err)?;
        tx.commit().map_err(sql_err)?;
        Ok(WriteOutcome::Applied)
    }

    async fn get_refresh_token(
        &self,
        refresh_token: &str,
    ) -> Result<Option<std::sync::Arc<RefreshTokenRecord>>, StorageError> {
        let conn = self.conn()?;
        let blob: Option<Vec<u8>> = conn
            .query_row(
                "SELECT json FROM refresh_tokens WHERE key_hash = ?1",
                params![hash_str(refresh_token)],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql_err)?;
        match blob {
            Some(blob) => Ok(Some(std::sync::Arc::new(self.open_with_field(
                &blob,
                "refresh_token",
                refresh_token,
            )?))),
            None => Ok(None),
        }
    }

    async fn take_refresh_token(
        &self,
        refresh_token: &str,
    ) -> Result<Option<RefreshTokenRecord>, StorageError> {
        let conn = self.conn()?;
        let blob: Option<Vec<u8>> = conn
            .query_row(
                "DELETE FROM refresh_tokens WHERE key_hash = ?1 RETURNING json",
                params![hash_str(refresh_token)],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql_err)?;
        match blob {
            Some(blob) => Ok(Some(self.open_with_field(
                &blob,
                "refresh_token",
                refresh_token,
            )?)),
            None => Ok(None),
        }
    }

    async fn revoke_token_family(
        &self,
        family_id: &str,
        window: RevocationWindow,
    ) -> Result<u64, StorageError> {
        if family_id.is_empty() {
            return Err(StorageError::new("empty family_id"));
        }
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sql_err)?;
        Self::record_barrier(
            &tx,
            RevocationBarrier::TokenFamily(family_id.into()),
            window,
        )?;
        let a = tx
            .execute(
                "DELETE FROM tokens WHERE family_id = ?1",
                params![family_id],
            )
            .map_err(sql_err)?;
        let r = tx
            .execute(
                "DELETE FROM refresh_tokens WHERE family_id = ?1",
                params![family_id],
            )
            .map_err(sql_err)?;
        tx.commit().map_err(sql_err)?;
        Ok((a + r) as u64)
    }

    async fn sweep_expired(&self, now: SystemTime) -> Result<u64, StorageError> {
        let conn = self.conn()?;
        let now_ms = to_ms(now);
        let mut removed = 0u64;
        for sql in [
            "DELETE FROM auth_codes WHERE expires_at <= ?1",
            "DELETE FROM tokens WHERE expires_at <= ?1",
            "DELETE FROM refresh_tokens WHERE expires_at IS NOT NULL AND expires_at <= ?1",
            "DELETE FROM device_grants WHERE expires_at <= ?1",
            "DELETE FROM barriers WHERE until <= ?1",
        ] {
            removed += conn.execute(sql, params![now_ms]).map_err(sql_err)? as u64;
        }
        Ok(removed)
    }
}

fn sql_err(e: rusqlite::Error) -> StorageError {
    StorageError::new(e.to_string())
}

fn hash_str(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn to_ms(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_millis()).unwrap_or(i64::MAX),
        Err(e) => -i64::try_from(e.duration().as_millis()).unwrap_or(i64::MAX),
    }
}

fn key_path_for(db_path: &Path) -> PathBuf {
    let mut os = db_path.as_os_str().to_os_string();
    os.push(".key");
    PathBuf::from(os)
}

fn load_or_create_key(path: &Path) -> Result<Vec<u8>, String> {
    if path.exists() {
        let key =
            std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if key.len() != 32 {
            return Err(format!("{} must contain exactly 32 bytes", path.display()));
        }
        return Ok(key);
    }
    let mut key = vec![0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut key);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    use std::io::Write as _;
    let mut f = opts
        .open(path)
        .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    f.write_all(&key)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(key)
}

fn init_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "PRAGMA journal_mode = DELETE;
         PRAGMA secure_delete = ON;
         CREATE TABLE IF NOT EXISTS clients (
            client_id TEXT PRIMARY KEY,
            json BLOB NOT NULL
         );
         CREATE TABLE IF NOT EXISTS device_grants (
            device_code_hash TEXT PRIMARY KEY,
            user_code_hash TEXT NOT NULL UNIQUE,
            client_id TEXT NOT NULL,
            expires_at INTEGER NOT NULL,
            json BLOB NOT NULL
         );
         CREATE TABLE IF NOT EXISTS auth_codes (
            key_hash TEXT PRIMARY KEY,
            client_id TEXT NOT NULL,
            expires_at INTEGER NOT NULL,
            json BLOB NOT NULL
         );
         CREATE TABLE IF NOT EXISTS tokens (
            key_hash TEXT PRIMARY KEY,
            client_id TEXT NOT NULL,
            family_id TEXT,
            subject TEXT,
            grant_established_at INTEGER NOT NULL,
            expires_at INTEGER NOT NULL,
            json BLOB NOT NULL
         );
         CREATE INDEX IF NOT EXISTS tokens_family ON tokens(family_id);
         CREATE TABLE IF NOT EXISTS refresh_tokens (
            key_hash TEXT PRIMARY KEY,
            client_id TEXT NOT NULL,
            family_id TEXT NOT NULL,
            subject TEXT,
            grant_established_at INTEGER NOT NULL,
            expires_at INTEGER,
            json BLOB NOT NULL
         );
         CREATE INDEX IF NOT EXISTS refresh_family ON refresh_tokens(family_id);
         CREATE TABLE IF NOT EXISTS barriers (
            scope TEXT NOT NULL,
            id TEXT NOT NULL,
            subject TEXT NOT NULL DEFAULT '',
            recorded_at INTEGER NOT NULL,
            until INTEGER NOT NULL,
            PRIMARY KEY (scope, id, subject)
         );",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    use oauth_as::client::{ClientAuth, SecretHash};
    use oauth_as::grant::GrantType;
    use oauth_as::scope::ScopeSet;

    #[tokio::test]
    async fn client_round_trip_and_encrypted_at_rest() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("oauth.sqlite");
        let storage = SqliteStorage::open(&db_path).unwrap();
        assert!(storage.key_path().exists());

        let client = Client {
            client_id: ClientId::new("client-1"),
            auth: ClientAuth::ConfidentialSecretHash {
                hash: SecretHash::sha256("a-very-secret-client-value"),
            },
            grant_types: vec![GrantType::AuthorizationCode, GrantType::RefreshToken],
            redirect_uris: vec!["http://127.0.0.1:8787/callback".to_string()],
            allowed_scopes: ScopeSet::from_tokens(["read", "write"]).unwrap(),
            default_scopes: ScopeSet::from_tokens(["read"]).unwrap(),
            name: Some("Visible Name".to_string()),
            registration: None,
        };
        storage.put_client(client.clone()).await.unwrap();
        let got = storage
            .get_client(&ClientId::new("client-1"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(*got, client);

        let raw = std::fs::read(&db_path).unwrap();
        assert!(!raw
            .windows(b"Visible Name".len())
            .any(|w| w == b"Visible Name"));
        assert!(!raw
            .windows(b"a-very-secret-client-value".len())
            .any(|w| w == b"a-very-secret-client-value"));

        let now = SystemTime::now();
        let removed = storage
            .delete_client(
                &ClientId::new("client-1"),
                RevocationWindow {
                    recorded_at: now,
                    until: now + Duration::from_secs(60),
                },
            )
            .await
            .unwrap();
        assert!(removed);
        assert!(storage
            .get_client(&ClientId::new("client-1"))
            .await
            .unwrap()
            .is_none());
    }
}
