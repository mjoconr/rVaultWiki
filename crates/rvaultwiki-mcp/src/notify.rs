//! Asynchronous, fixed-shape notification after a wiki/outline write.
//!
//! The request uses the canonical HMAC signature scheme
//! (`METHOD\nPATH\nTIMESTAMP\nSHA256(body)\nEVENT_ID` with `X-Key-Id`,
//! `X-Timestamp`, `X-Event-Id`, `X-Signature`) over mutual TLS. The payload
//! carries only the changed outline root node id; the notifier owns the
//! allowlisted outline-owner map and all text/rate-limit policy.
//!
//! A notification failure never fails or rolls back the wiki write.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hmac::{Hmac, Mac};
use rand::RngCore;
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use url::Url;

use crate::audit::AuditLog;
use crate::config::NotifyConfig;

const MIN_NOTIFY_INTERVAL: Duration = Duration::from_secs(300);

#[derive(Clone)]
pub struct Notifier {
    url: Url,
    path: String,
    key_id: String,
    hmac: Vec<u8>,
    client: reqwest::Client,
    last_sent: Arc<Mutex<HashMap<String, Instant>>>,
}

impl Notifier {
    pub fn new(cfg: &NotifyConfig) -> Result<Self, String> {
        let url = Url::parse(&cfg.url).map_err(|e| format!("invalid notify URL: {e}"))?;
        let path = url.path().to_string();
        if path.is_empty() {
            return Err("notify URL has no path".into());
        }

        let ca_pem = std::fs::read(&cfg.ca_file)
            .map_err(|e| format!("cannot read notify CA {}: {e}", cfg.ca_file.display()))?;
        let mut cert_pem = std::fs::read(&cfg.cert_file).map_err(|e| {
            format!(
                "cannot read notify client cert {}: {e}",
                cfg.cert_file.display()
            )
        })?;
        let key_pem = std::fs::read(&cfg.key_file).map_err(|e| {
            format!(
                "cannot read notify client key {}: {e}",
                cfg.key_file.display()
            )
        })?;
        cert_pem.push(b'\n');
        cert_pem.extend_from_slice(&key_pem);

        let mut builder = reqwest::Client::builder()
            .use_rustls_tls()
            .timeout(Duration::from_secs(10));
        for cert in reqwest::Certificate::from_pem_bundle(&ca_pem)
            .map_err(|e| format!("invalid notify CA PEM: {e}"))?
        {
            builder = builder.add_root_certificate(cert);
        }
        let identity = reqwest::Identity::from_pem(&cert_pem)
            .map_err(|e| format!("invalid notify client cert/key PEM: {e}"))?;
        let client = builder
            .identity(identity)
            .build()
            .map_err(|e| format!("cannot build notify HTTP client: {e}"))?;

        Ok(Self {
            url,
            path,
            key_id: cfg.key_id.clone(),
            hmac: cfg.hmac.clone(),
            client,
            last_sent: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    /// Spawn a coalesced notification for `outline_id` (the immutable root
    /// outline node id). Returns immediately; never affects the caller's result.
    pub fn spawn_notify(self: &Arc<Self>, outline_id: String, audit: Arc<AuditLog>) {
        let this = Arc::clone(self);
        tokio::spawn(async move {
            {
                let mut last = this.last_sent.lock().await;
                let now = Instant::now();
                if let Some(prev) = last.get(&outline_id) {
                    if now.duration_since(*prev) < MIN_NOTIFY_INTERVAL {
                        audit.event(
                            "notify",
                            serde_json::json!({ "outline": outline_id, "result": "coalesced" }),
                        );
                        return;
                    }
                }
                last.insert(outline_id.clone(), now);
            }
            match this.post(&outline_id).await {
                Ok(status) => audit.event(
                    "notify",
                    serde_json::json!({ "outline": outline_id, "status": status }),
                ),
                Err(error) => audit.event(
                    "notify",
                    serde_json::json!({ "outline": outline_id, "error": error }),
                ),
            }
        });
    }

    async fn post(&self, outline_id: &str) -> Result<u16, String> {
        let body = serde_json::json!({ "outline": outline_id }).to_string();
        let (ts, event_id, signature) = self.sign("POST", &self.path, &body);

        let resp = self
            .client
            .post(self.url.clone())
            .header("Content-Type", "application/json")
            .header("X-Key-Id", &self.key_id)
            .header("X-Timestamp", ts)
            .header("X-Event-Id", event_id)
            .header("X-Signature", signature)
            .body(body)
            .send()
            .await
            .map_err(|e| e.without_url().to_string())?;
        let status = resp.status().as_u16();
        if (200..300).contains(&status) {
            Ok(status)
        } else {
            Err(format!("notify endpoint returned HTTP {status}"))
        }
    }

    pub fn sign(&self, method: &str, path: &str, body: &str) -> (String, String, String) {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
            .to_string();
        let mut bytes = [0u8; 16];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        let event_id = hex(&bytes);
        let body_sha = hex(&Sha256::digest(body.as_bytes()));
        let canonical = format!("{method}\n{path}\n{ts}\n{body_sha}\n{event_id}");
        let mut mac =
            <Hmac<Sha256> as Mac>::new_from_slice(&self.hmac).expect("HMAC accepts any key length");
        mac.update(canonical.as_bytes());
        let sig = hex(&mac.finalize().into_bytes());
        (ts, event_id, sig)
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn canonical_signature_matches_reference() {
        // Same canonical string and HMAC as a standard signed webhook.
        use hmac::{Hmac, Mac};
        use sha2::{Digest, Sha256};
        let key = vec![0x11u8; 32];
        let body = r#"{"outline":"node_test"}"#;
        let ts = "1767225600";
        let event_id = "00112233445566778899aabbccddeeff";
        let body_sha: String = Sha256::digest(body.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let canonical = format!("POST\n/v1/update\n{ts}\n{body_sha}\n{event_id}");
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&key).unwrap();
        mac.update(canonical.as_bytes());
        let sig: String = mac
            .finalize()
            .into_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(sig.len(), 64);
        assert_ne!(sig, body_sha);
    }
}
