//! Key-file I/O (raw 32-byte, hex, or base64) and exclusive OS vault lock.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use base64::Engine;
use zeroize::Zeroizing;

/// Exclusive OS lock on `<vault>.lock` held for the lifetime of a CLI command.
pub struct VaultLock {
    _file: File,
}

impl VaultLock {
    pub fn acquire(vault_path: &Path) -> Result<Self, String> {
        let lock_path = lock_path_for(vault_path);
        if let Some(parent) = lock_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("failed to create directory {}: {e}", parent.display()))?;
            }
        }
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts
            .open(&lock_path)
            .map_err(|e| format!("failed to open lockfile {}: {e}", lock_path.display()))?;
        file.lock()
            .map_err(|e| format!("failed to lock {}: {e}", lock_path.display()))?;
        Ok(Self { _file: file })
    }
}

fn lock_path_for(vault_path: &Path) -> PathBuf {
    let mut os = vault_path.as_os_str().to_os_string();
    os.push(".lock");
    PathBuf::from(os)
}

/// Read a 32-byte data key from a file (raw 32 bytes, 64-char hex, or base64).
pub fn read_key_file(path: &Path) -> Result<Zeroizing<Vec<u8>>, String> {
    let raw = Zeroizing::new(
        std::fs::read(path)
            .map_err(|e| format!("failed to read key file {}: {e}", path.display()))?,
    );
    if raw.len() == 32 {
        return Ok(raw);
    }
    let text = std::str::from_utf8(&raw)
        .map_err(|_| {
            format!(
                "key file {} must be 32 raw bytes, 64-char hex, or base64",
                path.display()
            )
        })?
        .trim();
    if text.len() == 64 && text.chars().all(|c| c.is_ascii_hexdigit()) {
        let mut out = Zeroizing::new(Vec::with_capacity(32));
        for i in (0..64).step_by(2) {
            let b = u8::from_str_radix(&text[i..i + 2], 16)
                .map_err(|_| "invalid hex in key file".to_string())?;
            out.push(b);
        }
        return Ok(out);
    }
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(text)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(text))
        .map_err(|_| {
            format!(
                "key file {} must be 32 raw bytes, 64-char hex, or base64",
                path.display()
            )
        })?;
    if decoded.len() != 32 {
        return Err(format!(
            "key file {} decoded to {} bytes (expected 32)",
            path.display(),
            decoded.len()
        ));
    }
    Ok(Zeroizing::new(decoded))
}

/// Write a 32-byte key as 64-char hex with `0600` permissions on Unix.
pub fn write_key_file(path: &Path, key: &[u8]) -> Result<(), String> {
    if key.len() != 32 {
        return Err(format!("expected 32-byte key, got {}", key.len()));
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create directory {}: {e}", parent.display()))?;
        }
    }
    let mut hex = Zeroizing::new(String::with_capacity(65));
    for &b in key {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    hex.push('\n');

    let mut opts = OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(path)
        .map_err(|e| format!("failed to write key file {}: {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    file.write_all(hex.as_bytes())
        .map_err(|e| format!("failed to write key file {}: {e}", path.display()))?;
    Ok(())
}

/// Write a 32-byte key as 64-char hex with `0600` permissions on Unix.
/// When `overwrite` is `false`, refuses to overwrite an existing file atomically.
pub fn write_key_file_checked(path: &Path, key: &[u8], overwrite: bool) -> Result<(), String> {
    if overwrite {
        return write_key_file(path, key);
    }
    if key.len() != 32 {
        return Err(format!("expected 32-byte key, got {}", key.len()));
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create directory {}: {e}", parent.display()))?;
        }
    }
    let mut hex = Zeroizing::new(String::with_capacity(65));
    for &b in key {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    hex.push('\n');

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            format!(
                "refusing to overwrite existing key file: {} (pass --force to overwrite)",
                path.display()
            )
        } else {
            format!("failed to create key file {}: {e}", path.display())
        }
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    file.write_all(hex.as_bytes())
        .map_err(|e| format!("failed to write key file {}: {e}", path.display()))?;
    file.sync_all()
        .map_err(|e| format!("failed to sync key file {}: {e}", path.display()))?;
    Ok(())
}
