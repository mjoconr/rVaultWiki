//! page_attach: attach a photo or file to a wiki page through MCP.
//!
//! Uses the same preparation as the CLI's page attach (shared in
//! rvaultwiki_core::attach), so pictures are shrunk the same way.

use std::path::{Path, PathBuf};

use base64::Engine as _;
use rmcp::schemars::JsonSchema;
use rvaultwiki_core::attach::{prepare_attachment_bytes, prepare_attachment_file, AttachError};
use rvaultwiki_core::vault::{PageEdit, PageSaveOutcome};
use rvaultwiki_core::{Page, Vault};
use serde::Deserialize;
use serde_json::{json, Value};

/// Largest decoded file accepted as base64 data. Base64 grows data by a third,
/// so this keeps the request under the server's request body limit.
pub const MAX_BASE64_FILE_BYTES: usize = 20 * 1024 * 1024;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PageAttachReq {
    /// Page title or UUID.
    pub page: String,
    /// Path of a file on the server host to attach. Use either path or data_base64.
    pub path: Option<String>,
    /// File contents as base64 (standard alphabet; whitespace and a data: URL prefix are accepted). Use either path or data_base64.
    pub data_base64: Option<String>,
    /// File name for data_base64, with its extension (for example box1.jpg). Required with data_base64.
    pub filename: Option<String>,
    /// Alt text for the inline image added by insert (defaults to the file name).
    pub alt: Option<String>,
    /// Also add a reference to the attachment at the end of the page body. Needs expect_rev.
    pub insert: Option<bool>,
    /// Current page rev from page_read or page_list. Required with insert; otherwise checked when given.
    pub expect_rev: Option<String>,
    /// Optional author label for local machine clients (not stored on pages).
    pub author: Option<String>,
}

fn attach_err(e: AttachError) -> String {
    match e.hint {
        Some(hint) => format!("{} {hint}", e.message),
        None => e.message,
    }
}

fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let mut s = input.trim();
    if s.starts_with("data:") {
        if let Some((_, rest)) = s.split_once(',') {
            s = rest;
        }
    }
    let cleaned: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    // 4 base64 characters carry 3 bytes; refuse before decoding if clearly too big.
    if cleaned.len() / 4 * 3 > MAX_BASE64_FILE_BYTES + 3 {
        return Err(format!(
            "data_base64 is too large: files sent as base64 can be at most {} MB; use path for a larger picture on the server host",
            MAX_BASE64_FILE_BYTES / (1024 * 1024)
        ));
    }
    let data = base64::engine::general_purpose::STANDARD
        .decode(cleaned.as_bytes())
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(cleaned.as_bytes()))
        .map_err(|e| format!("data_base64 is not valid base64: {e}"))?;
    if data.len() > MAX_BASE64_FILE_BYTES {
        return Err(format!(
            "data_base64 is too large: files sent as base64 can be at most {} MB; use path for a larger picture on the server host",
            MAX_BASE64_FILE_BYTES / (1024 * 1024)
        ));
    }
    Ok(data)
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Adds text after the existing body as its own Markdown block, as the CLI does.
fn append_block(body: &str, text: &str) -> String {
    let trimmed = body.trim_end_matches(['\n', '\r']);
    if trimmed.trim().is_empty() {
        format!("{text}\n")
    } else {
        format!("{trimmed}\n\n{text}\n")
    }
}

fn conflict(page: &Page, expected: &str, changed: &str) -> String {
    format!(
        "revision conflict on page {:?}: current rev is {} (you expected {}); {changed}",
        page.display_name,
        page.content_rev(),
        expected
    )
}

/// Attach the requested file to current. protected lists server files (vault,
/// key file) that must never be attached.
pub fn attach(
    vault: &mut Vault,
    current: &Page,
    req: &PageAttachReq,
    protected: &[PathBuf],
) -> Result<Value, String> {
    let insert = req.insert.unwrap_or(false);
    if insert && req.expect_rev.is_none() {
        return Err(
            "insert changes the page body, so it needs expect_rev; call page_read to get the current rev"
                .into(),
        );
    }
    if let Some(expected) = req.expect_rev.as_deref() {
        if current.content_rev() != expected.trim() {
            return Err(conflict(current, expected, "nothing was attached"));
        }
    }
    let path = req.path.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let b64 = req
        .data_base64
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let prepared = match (path, b64) {
        (Some(_), Some(_)) => return Err("pass either path or data_base64, not both".into()),
        (None, None) => {
            return Err(
                "pass the file as path (a file on the server host) or as data_base64 with filename"
                    .into(),
            )
        }
        (Some(p), None) => {
            let p = Path::new(p);
            if !p.is_absolute() {
                return Err("path must be an absolute path on the server host".into());
            }
            let mut guarded: Vec<PathBuf> = protected.to_vec();
            for f in protected {
                for suffix in ["-wal", "-shm", "-journal", ".lock"] {
                    let mut s = f.as_os_str().to_os_string();
                    s.push(suffix);
                    guarded.push(PathBuf::from(s));
                }
            }
            if guarded.iter().any(|g| same_file(p, g)) {
                return Err("that path is a server vault or key file and can't be attached".into());
            }
            prepare_attachment_file(p).map_err(attach_err)?
        }
        (None, Some(data)) => {
            let Some(name) = req
                .filename
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return Err("filename is required with data_base64, for example box1.jpg".into());
            };
            let bytes = decode_base64(data)?;
            prepare_attachment_bytes(name, bytes).map_err(attach_err)?
        }
    };
    let info = vault
        .add_attachment(
            current.id,
            &prepared.filename,
            &prepared.mime,
            prepared.data,
        )
        .map_err(|e| e.to_string())?;
    let clean = |s: &str| s.replace(['[', ']'], "");
    let reference = if info.mime_type.starts_with("image/") {
        let alt = req.alt.clone().unwrap_or_else(|| info.filename.clone());
        format!("![{}](attachment:{})", clean(&alt), info.id)
    } else {
        format!("[{}](attachment:{})", clean(&info.filename), info.id)
    };
    let mut warnings: Vec<String> = Vec::new();
    let mut page_after = current.clone();
    let mut inserted = false;
    if insert {
        let body = append_block(&current.body_md, &reference);
        let edit = PageEdit {
            id: current.id,
            display_name: current.display_name.clone(),
            body_md: body,
            aliases: current.aliases.clone(),
            categories: current.categories.clone(),
        };
        match vault
            .save_page_edit(edit, req.expect_rev.as_deref().map(str::trim))
            .map_err(|e| e.to_string())?
        {
            PageSaveOutcome::Saved(p) => {
                page_after = p;
                inserted = true;
            }
            PageSaveOutcome::ConflictCopy { copy, .. } => warnings.push(format!(
                "The page changed while attaching; the reference was saved on {:?} instead.",
                copy.display_name
            )),
        }
    }
    let rev = page_after.content_rev();
    Ok(json!({
        "attachment_id": info.id,
        "attachment": info,
        "reference": reference,
        "inserted": inserted,
        "original_size": prepared.original_size,
        "shrunk": prepared.shrunk,
        "rev": rev,
        "page": { "id": page_after.id, "title": page_after.display_name, "rev": rev },
        "warnings": warnings,
    }))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use rmcp::handler::server::tool::Extension;
    use rmcp::handler::server::wrapper::Parameters;
    use rvaultwiki_core::crypto::KdfParams;
    use rvaultwiki_core::Vault;
    use serde_json::Value;

    use super::*;
    use crate::audit::AuditLog;
    use crate::config::Config;
    use crate::mcp::McpHandler;
    use crate::oauth::McpClientIdentity;

    fn client() -> Extension<axum::http::request::Parts> {
        let (mut parts, _) = axum::http::Request::builder()
            .body(())
            .unwrap()
            .into_parts();
        parts
            .extensions
            .insert(McpClientIdentity("test-client".to_string()));
        Extension(parts)
    }

    fn setup(dir: &Path) -> McpHandler {
        let vault_path = dir.join("test.vault");
        let key_path = dir.join("test.key");
        let mut vault = Vault::create_with_kdf(
            &vault_path,
            "Test Vault",
            "test-password",
            KdfParams::insecure_for_tests(),
        )
        .unwrap();
        vault.enable_outlines().unwrap();
        vault.create_page("Parts - Box 1", "# Box 1\n").unwrap();
        let key = vault.export_data_key();
        std::fs::write(&key_path, &*key).unwrap();
        drop(vault);
        let cfg = Config {
            vault_path,
            key_file: key_path,
            bind: "127.0.0.1:8791".parse().unwrap(),
            public_url: "http://127.0.0.1:8791".to_string(),
            allowed_hosts: vec!["127.0.0.1".to_string()],
            oauth_client_id: "client".to_string(),
            oauth_client_secret: "x".repeat(32),
            agent_clients: Vec::new(),
            oauth_redirect_uris: vec!["http://127.0.0.1:8787/callback".to_string()],
            operator_name: "operator".to_string(),
            operator_password_hash: "$argon2id$test".to_string(),
            oauth_db: dir.join("oauth.sqlite"),
            audit_log: None,
            author: "Test Agent".to_string(),
            sync_read_max_age: Duration::from_secs(30),
            notify_quiet: Duration::from_secs(90),
            notify_max_hold: Duration::from_secs(600),
            notify: None,
        };
        McpHandler::new(Arc::new(cfg), Arc::new(AuditLog::new(None).unwrap()), None)
    }

    /// Uncompressed 24-bit BMP with photo-like noise, large before shrinking.
    fn noisy_bmp(w: u32, h: u32) -> Vec<u8> {
        let row = (w * 3).div_ceil(4) * 4;
        let size = 54 + row * h;
        let mut b = Vec::with_capacity(size as usize);
        b.extend_from_slice(b"BM");
        b.extend_from_slice(&size.to_le_bytes());
        b.extend_from_slice(&[0; 4]);
        b.extend_from_slice(&54u32.to_le_bytes());
        b.extend_from_slice(&40u32.to_le_bytes());
        b.extend_from_slice(&(w as i32).to_le_bytes());
        b.extend_from_slice(&(h as i32).to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&24u16.to_le_bytes());
        b.extend_from_slice(&[0; 24]);
        let mut seed = 12345u32;
        for y in 0..h {
            let start = b.len();
            for x in 0..w {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let n = (seed >> 24) as u8 / 3;
                b.push(((x * 255 / w) as u8).wrapping_add(n));
                b.push(((y * 255 / h) as u8).wrapping_add(n));
                b.push((128u8).wrapping_add(n));
            }
            b.resize(start + row as usize, 0);
        }
        b
    }

    fn req(page: &str) -> PageAttachReq {
        PageAttachReq {
            page: page.to_string(),
            path: None,
            data_base64: None,
            filename: None,
            alt: None,
            insert: None,
            expect_rev: None,
            author: None,
        }
    }

    fn parse(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    async fn read_page(handler: &McpHandler, page: &str) -> Value {
        let r = handler
            .page_read(Parameters(crate::mcp::PageReadReq {
                page: page.to_string(),
            }))
            .await;
        parse(&r)["data"].clone()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn attach_by_path_shrinks_picture_and_inserts_reference() {
        let dir = tempfile::tempdir().unwrap();
        let handler = setup(dir.path());
        let photo = dir.path().join("box1.bmp");
        let bytes = noisy_bmp(3200, 2400);
        std::fs::write(&photo, &bytes).unwrap();
        let rev = read_page(&handler, "Parts - Box 1").await["rev"]
            .as_str()
            .unwrap()
            .to_string();

        let mut r = req("Parts - Box 1");
        r.path = Some(photo.to_str().unwrap().to_string());
        r.insert = Some(true);
        r.alt = Some("Box 1".to_string());
        r.expect_rev = Some(rev.clone());
        let out = parse(&handler.page_attach(client(), Parameters(r)).await);
        assert_eq!(out["ok"], true, "{out}");
        let d = &out["data"];
        assert_eq!(d["shrunk"], true, "{d}");
        let stored = d["attachment"]["size"].as_u64().unwrap();
        assert!(
            stored < bytes.len() as u64 && stored <= 2 * 1024 * 1024,
            "{d}"
        );
        let id = d["attachment_id"].as_str().unwrap().to_string();
        assert_eq!(d["attachment"]["id"], id.as_str());
        let reference = format!("![Box 1](attachment:{id})");
        assert_eq!(d["reference"], reference.as_str());
        assert_eq!(d["inserted"], true);
        assert_ne!(d["rev"], rev.as_str());

        let page = read_page(&handler, "Parts - Box 1").await;
        assert_eq!(page["rev"], d["rev"]);
        assert!(
            page["body"].as_str().unwrap().contains(&reference),
            "{page}"
        );
        assert_eq!(page["attachments"].as_array().unwrap().len(), 1);

        // insert without expect_rev is refused, and nothing is attached
        let mut r = req("Parts - Box 1");
        r.path = Some(photo.to_str().unwrap().to_string());
        r.insert = Some(true);
        let out = parse(&handler.page_attach(client(), Parameters(r)).await);
        assert_eq!(out["ok"], false, "{out}");
        assert_eq!(
            read_page(&handler, "Parts - Box 1").await["attachments"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn attach_by_base64_with_filename() {
        let dir = tempfile::tempdir().unwrap();
        let handler = setup(dir.path());
        let bytes = noisy_bmp(3000, 2000);
        let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let mut r = req("Parts - Box 1");
        r.data_base64 = Some(encoded);
        r.filename = Some("photo.bmp".to_string());
        let out = parse(&handler.page_attach(client(), Parameters(r)).await);
        assert_eq!(out["ok"], true, "{out}");
        let d = &out["data"];
        assert_eq!(d["shrunk"], true, "{d}");
        assert!(d["attachment"]["mime_type"]
            .as_str()
            .unwrap()
            .starts_with("image/"));
        let id = d["attachment_id"].as_str().unwrap();
        assert!(d["reference"]
            .as_str()
            .unwrap()
            .ends_with(&format!("(attachment:{id})")));
        assert_eq!(d["inserted"], false);
        let page = read_page(&handler, "Parts - Box 1").await;
        assert_eq!(page["attachments"].as_array().unwrap().len(), 1);
        assert_eq!(
            page["rev"], d["rev"],
            "without insert the page rev is unchanged"
        );

        // a plain file by base64, by page UUID
        let page_id = page["id"].as_str().unwrap().to_string();
        let mut r = req(&page_id);
        r.data_base64 = Some(base64::engine::general_purpose::STANDARD.encode(b"hello notes"));
        r.filename = Some("notes.txt".to_string());
        let out = parse(&handler.page_attach(client(), Parameters(r)).await);
        assert_eq!(out["ok"], true, "{out}");
        assert!(out["data"]["reference"]
            .as_str()
            .unwrap()
            .starts_with("[notes.txt](attachment:"));

        // base64 without a filename is refused
        let mut r = req("Parts - Box 1");
        r.data_base64 = Some("aGVsbG8=".to_string());
        let out = parse(&handler.page_attach(client(), Parameters(r)).await);
        assert_eq!(out["ok"], false, "{out}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn oversized_files_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let handler = setup(dir.path());
        let video = dir.path().join("tour.mov");
        std::fs::write(&video, vec![0u8; 20 * 1024 * 1024 + 1]).unwrap();
        let mut r = req("Parts - Box 1");
        r.path = Some(video.to_str().unwrap().to_string());
        let out = parse(&handler.page_attach(client(), Parameters(r)).await);
        assert_eq!(out["ok"], false, "{out}");
        let err = out["error"].as_str().unwrap();
        assert!(
            err.contains("Videos over 20 MB") && err.contains("link"),
            "{err}"
        );

        let mut r = req("Parts - Box 1");
        r.data_base64 =
            Some(base64::engine::general_purpose::STANDARD.encode(vec![7u8; 20 * 1024 * 1024 + 1]));
        r.filename = Some("big.pdf".to_string());
        let out = parse(&handler.page_attach(client(), Parameters(r)).await);
        assert_eq!(out["ok"], false, "{out}");
        assert!(out["error"].as_str().unwrap().contains("20 MB"), "{out}");

        assert!(read_page(&handler, "Parts - Box 1").await["attachments"]
            .as_array()
            .unwrap()
            .is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn missing_page_and_server_files_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let handler = setup(dir.path());
        let mut r = req("No Such Page");
        r.data_base64 = Some(base64::engine::general_purpose::STANDARD.encode(b"hello"));
        r.filename = Some("notes.txt".to_string());
        let out = parse(&handler.page_attach(client(), Parameters(r)).await);
        assert_eq!(out["ok"], false, "{out}");
        assert!(
            out["error"].as_str().unwrap().contains("page not found"),
            "{out}"
        );

        // the server's own key file can't be attached
        let mut r = req("Parts - Box 1");
        r.path = Some(dir.path().join("test.key").to_str().unwrap().to_string());
        let out = parse(&handler.page_attach(client(), Parameters(r)).await);
        assert_eq!(out["ok"], false, "{out}");
        assert!(read_page(&handler, "Parts - Box 1").await["attachments"]
            .as_array()
            .unwrap()
            .is_empty());
    }
}
