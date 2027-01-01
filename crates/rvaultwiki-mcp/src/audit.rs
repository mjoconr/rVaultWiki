//! Structured, secret-free audit log (one JSON object per line).

use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;

pub struct AuditLog {
    path: Option<std::path::PathBuf>,
    lock: Mutex<()>,
}

impl AuditLog {
    pub fn new(path: Option<std::path::PathBuf>) -> Result<Self, String> {
        if let Some(p) = &path {
            if let Some(parent) = p.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("cannot create audit log directory: {e}"))?;
                }
            }
        }
        Ok(Self {
            path,
            lock: Mutex::new(()),
        })
    }

    /// Append an audit event. Never include request bodies, page text, secrets or Authorization values.
    pub fn record(&self, event: serde_json::Value) {
        let Some(path) = &self.path else {
            return;
        };
        let _guard = self.lock.lock().ok();
        write_line(path, &event);
    }

    pub fn event(&self, kind: &str, fields: serde_json::Value) {
        let mut obj = json!({
            "ts": now_iso(),
            "event": kind,
        });
        if let (Some(dst), Some(src)) = (obj.as_object_mut(), fields.as_object()) {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        }
        self.record(obj);
    }
}

fn now_iso() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    format!("{}Z", rvaultwiki_core::format_utc(ms).replacen(' ', "T", 1))
}

fn write_line(path: &Path, event: &serde_json::Value) {
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o640);
    }
    if let Ok(mut f) = opts.open(path) {
        let line = format!(
            "{}\n",
            serde_json::to_string(event)
                .unwrap_or_else(|_| "{\"event\":\"encode_error\"}".to_string())
        );
        let _ = f.write_all(line.as_bytes());
    }
}
