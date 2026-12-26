use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("wrong password or corrupted vault")]
    WrongPassword,
    #[error("decryption failed (data tampered or wrong key)")]
    Decrypt,
    #[error("encryption failed")]
    Encrypt,
    #[error("key derivation failed: {0}")]
    Kdf(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("invalid data: {0}")]
    Invalid(String),
    #[error("vault already exists: {0}")]
    AlreadyExists(String),
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("sync error: {0}")]
    Sync(String),
    #[error("sync not configured for this vault")]
    SyncNotConfigured,
    /// The server explicitly ended this device's access to a shared vault
    /// (403 token_revoked or 410 vault_wiped). Never produced by a 401,
    /// a plain 403, or a network error.
    #[error("shared vault access ended: {}", .0.as_str())]
    SyncAccessEnded(crate::membership::AccessEnd),
}

impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        // Never include URLs with tokens etc. – reqwest errors don't contain headers.
        Error::Sync(e.without_url().to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;
