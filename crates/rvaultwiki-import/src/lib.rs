//! VoodooPad 5 (`.vpdoc`) → rVaultWiki importer.
//!
//! * Runs entirely in memory: the source package is opened read-only and
//!   never modified, and no plaintext is ever written to disk — pages go
//!   straight into an encrypted `.vault`.
//! * [`inspect`] produces counts only (pages per UTI, RTFD variants,
//!   attachments, pages with detected secrets…), never page content.

pub mod rtf;
pub mod rtfd;
pub mod vpdoc;

use std::collections::BTreeMap;
use std::path::Path;

use rvaultwiki_core::model::{page_key, Attachment, Page, MAX_ATTACHMENT_BYTES};
use rvaultwiki_core::{secrets, Vault};
use serde::Serialize;
use uuid::Uuid;

use crate::rtfd::RtfdVariant;
use crate::vpdoc::{PageData, VpDocument, VpPage};

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("that folder is not a VoodooPad 5 document package (.vpdoc)")]
    NotVpdoc,
    #[error("could not read a property list: {0}")]
    Plist(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("vault error: {0}")]
    Vault(#[from] rvaultwiki_core::Error),
}

pub type Result<T> = std::result::Result<T, ImportError>;

/// Counts describing a document (safe to print: no titles, no content).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct InspectReport {
    pub format_version: Option<String>,
    pub pages: usize,
    pub pages_by_uti: BTreeMap<String, usize>,
    pub rtfd_variants: BTreeMap<String, usize>,
    pub attachments: usize,
    pub pages_with_aliases: usize,
    pub aliases: usize,
    pub pages_with_categories: usize,
    pub encrypted_pages: usize,
    pub pages_missing_data: usize,
    pub pages_with_secret_candidates: usize,
    pub secret_candidates: usize,
    pub secret_candidates_by_kind: BTreeMap<String, usize>,
    pub has_default_page: bool,
}

/// What an import did (counts only).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ImportSummary {
    pub pages: usize,
    pub attachments: usize,
    pub pages_with_secret_candidates: usize,
    pub secret_candidates: usize,
    pub default_page_set: bool,
    pub encrypted_pages: usize,
    pub oversized_attachments_skipped: usize,
    /// The untouched starter `Index` page that was removed because the
    /// imported document brings its own `Index`.
    pub removed_starter_page: Option<Uuid>,
}

/// One converted page plus its attachments.
#[derive(Debug, Clone)]
pub struct ConvertedPage {
    pub page: Page,
    pub attachments: Vec<Attachment>,
    pub rtfd_variant: Option<RtfdVariant>,
    pub vp_uuid: String,
}

/// MIME type from a file name.
pub fn mime_for_name(name: &str) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "tif" | "tiff" => "image/tiff",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "pdf" => "application/pdf",
        "txt" | "log" => "text/plain",
        "md" => "text/markdown",
        "html" | "htm" => "text/html",
        "rtf" => "application/rtf",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "aiff" | "aif" => "audio/aiff",
        "mov" => "video/quicktime",
        "mp4" => "video/mp4",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

/// File extension for a binary page UTI.
fn ext_for_uti(uti: &str) -> &'static str {
    match uti {
        "com.adobe.pdf" => "pdf",
        "public.png" => "png",
        "public.jpeg" => "jpg",
        "public.tiff" => "tiff",
        "com.compuserve.gif" => "gif",
        "public.heic" => "heic",
        "public.mp3" => "mp3",
        "com.apple.m4a-audio" | "public.mpeg-4-audio" => "m4a",
        "com.microsoft.waveform-audio" => "wav",
        "public.aiff-audio" | "public.aifc-audio" => "aiff",
        "com.apple.quicktime-movie" => "mov",
        "public.mpeg-4" => "mp4",
        "public.zip-archive" => "zip",
        _ => "bin",
    }
}

fn is_text_uti(uti: &str) -> bool {
    matches!(
        uti,
        "public.utf8-plain-text"
            | "public.plain-text"
            | "public.text"
            | "public.utf16-plain-text"
            | "net.daringfireball.markdown"
            | "public.markdown"
            | "public.html"
    )
}

/// Decode text with BOM detection (UTF-8, UTF-16 LE/BE), lossy UTF-8 otherwise.
pub fn decode_text(b: &[u8]) -> String {
    if let Some(rest) = b.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    let utf16 = |rest: &[u8], be: bool| {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| {
                if be {
                    u16::from_be_bytes(*c)
                } else {
                    u16::from_le_bytes(*c)
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    if let Some(rest) = b.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(rest, false);
    }
    if let Some(rest) = b.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(rest, true);
    }
    String::from_utf8_lossy(b).into_owned()
}

/// Readable path-like strings inside a macOS alias / bookmark blob.
pub fn alias_path_strings(b: &[u8]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |s: String| {
        let s = s.trim().to_string();
        if s.chars().count() >= 4
            && (s.contains('/') || s.contains(':'))
            && !out.contains(&s)
            && out.len() < 10
        {
            out.push(s);
        }
    };
    // ASCII / UTF-8 runs.
    let mut cur = Vec::new();
    for &c in b.iter().chain(std::iter::once(&0u8)) {
        if (0x20..0x7f).contains(&c) {
            cur.push(c);
        } else {
            if cur.len() >= 4 {
                push(String::from_utf8_lossy(&cur).into_owned());
            }
            cur.clear();
        }
    }
    // UTF-16BE runs (00 xx pairs), as used by alias records.
    for offset in 0..2 {
        let mut s = String::new();
        for pair in b[offset.min(b.len())..].as_chunks::<2>().0 {
            if pair[0] == 0 && (0x20..0x7f).contains(&pair[1]) {
                s.push(char::from(pair[1]));
            } else {
                if s.len() >= 4 {
                    push(std::mem::take(&mut s));
                }
                s.clear();
            }
        }
        if s.len() >= 4 {
            push(s);
        }
    }
    out
}

fn new_page(vp: &VpPage, body: String) -> Page {
    let mut p = Page::new(&vp.display_name, &body);
    if p.display_name.is_empty() {
        p.display_name = "Untitled".into();
    }
    p.key = page_key(&p.display_name);
    p.aliases = vp.aliases.clone();
    p.categories = vp.categories.clone();
    p.should_highlight_links = vp.should_highlight_links;
    if let Some(c) = vp.created_at {
        p.created_at = c;
    }
    p.modified_at = vp.modified_at.or(vp.created_at).unwrap_or(p.modified_at);
    p
}

fn attachment_link(a: &Attachment) -> String {
    if a.mime_type.starts_with("image/") {
        format!("![{}](attachment:{})", a.filename, a.id)
    } else {
        format!("[{}](attachment:{})", a.filename, a.id)
    }
}

/// Convert one VoodooPad page into an rVaultWiki page (+ attachments).
pub fn convert_page(vp: &VpPage) -> ConvertedPage {
    let mut variant = None;
    let mut attachments: Vec<Attachment> = Vec::new();
    let page_id_placeholder = Uuid::nil();
    let mut add_att = |name: &str, data: Vec<u8>| -> Attachment {
        let a = Attachment::new(page_id_placeholder, name, mime_for_name(name), data);
        attachments.push(a.clone());
        a
    };
    let body = if vp.encrypted {
        let raw = match &vp.data {
            PageData::Bytes(b) => b.clone(),
            PageData::Directory(files) => files.iter().flat_map(|(_, d)| d.clone()).collect(),
            PageData::Missing => Vec::new(),
        };
        let mut body =
            "> 🔒 This page was encrypted inside VoodooPad, so its text could not be imported. \
                        Open it in VoodooPad, copy the text and paste it here."
                .to_string();
        if !raw.is_empty() {
            let a = add_att("voodoopad-encrypted-page.bin", raw);
            body.push_str(&format!(
                "\n\nOriginal encrypted data: {}",
                attachment_link(&a)
            ));
        }
        body
    } else {
        match (vp.uti.as_str(), &vp.data) {
            (_, PageData::Missing) => String::new(),
            ("com.apple.rtfd" | "public.rtf" | "com.apple.flat-rtfd", data) => {
                let contents = match data {
                    PageData::Bytes(b) => rtfd::parse_rtfd_bytes(b),
                    PageData::Directory(files) => {
                        let entries: Vec<(String, Vec<u8>)> = files.clone();
                        let rtf_idx = entries
                            .iter()
                            .position(|(n, _)| n.eq_ignore_ascii_case("TXT.rtf"));
                        rtf_idx.map(|i| {
                            let mut files = entries;
                            let rtf = files.remove(i).1;
                            rtfd::RtfdContents {
                                variant: RtfdVariant::Directory,
                                rtf,
                                files,
                            }
                        })
                    }
                    PageData::Missing => None,
                };
                match contents {
                    Some(c) => {
                        variant = Some(c.variant);
                        let converted = rtf::rtf_to_markdown(&c.rtf);
                        let mut md = converted.markdown;
                        let mut unreferenced = Vec::new();
                        for (name, data) in c.files {
                            let a = add_att(&name, data);
                            let needle = format!("![{name}](<attachment:{name}>)");
                            if md.contains(&needle) {
                                md = md.replace(&needle, &attachment_link(&a));
                            } else {
                                unreferenced.push(attachment_link(&a));
                            }
                        }
                        if !unreferenced.is_empty() {
                            md.push_str("\n\n**Attachments:**\n");
                            for l in unreferenced {
                                md.push_str(&format!("\n- {l}"));
                            }
                        }
                        md
                    }
                    None => {
                        // Unknown shape: keep the raw data so nothing is lost.
                        if let PageData::Bytes(b) = data {
                            let a = add_att("original-page.rtfd", b.clone());
                            format!("> The rich-text content of this page could not be converted. Original data: {}", attachment_link(&a))
                        } else {
                            String::new()
                        }
                    }
                }
            }
            (uti, PageData::Bytes(b)) if is_text_uti(uti) => decode_text(b),
            ("com.fm.file-alias" | "com.apple.alias-file" | "com.apple.alias-record", data) => {
                let raw: Vec<u8> = match data {
                    PageData::Bytes(b) => b.clone(),
                    PageData::Directory(f) => f.iter().flat_map(|(_, d)| d.clone()).collect(),
                    PageData::Missing => Vec::new(),
                };
                let paths = alias_path_strings(&raw);
                let mut body = "> This page was a macOS file alias in VoodooPad (a link to a file on the original Mac).".to_string();
                if !paths.is_empty() {
                    body.push_str("\n\nReadable path information from the alias:\n");
                    for p in paths {
                        body.push_str(&format!("\n- `{p}`"));
                    }
                }
                body
            }
            (uti, PageData::Bytes(b)) => {
                let name = format!(
                    "{}.{}",
                    sanitize_file_stem(&vp.display_name),
                    ext_for_uti(uti)
                );
                let a = add_att(&name, b.clone());
                let kind = if uti == "com.adobe.pdf" {
                    "PDF"
                } else {
                    "file"
                };
                format!("Imported {kind} from VoodooPad:\n\n{}", attachment_link(&a))
            }
            (_, PageData::Directory(files)) => {
                let mut body = "Imported files from VoodooPad:\n".to_string();
                for (n, d) in files {
                    let a = add_att(n, d.clone());
                    body.push_str(&format!("\n- {}", attachment_link(&a)));
                }
                body
            }
        }
    };
    let page = new_page(vp, body);
    for a in &mut attachments {
        a.page_id = page.id;
        a.created_at = page.created_at;
    }
    ConvertedPage {
        page,
        attachments,
        rtfd_variant: variant,
        vp_uuid: vp.uuid.clone(),
    }
}

fn sanitize_file_stem(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let s = s.trim().to_string();
    if s.is_empty() {
        "attachment".into()
    } else {
        s
    }
}

fn variant_label(v: RtfdVariant) -> &'static str {
    match v {
        RtfdVariant::FlatSerialized => "flat_serialized",
        RtfdVariant::PlainRtf => "plain_rtf",
        RtfdVariant::Directory => "directory",
        RtfdVariant::Recovered => "recovered",
    }
}

fn kind_label(k: rvaultwiki_core::model::SecretKind) -> String {
    format!("{k:?}")
}

/// Convert a whole document (in memory) and build its report.
pub fn convert_document(doc: &VpDocument) -> (Vec<ConvertedPage>, Option<Uuid>, InspectReport) {
    let mut report = InspectReport {
        format_version: doc.format_version.clone(),
        pages: doc.pages.len(),
        ..Default::default()
    };
    let mut out = Vec::with_capacity(doc.pages.len());
    for vp in &doc.pages {
        *report.pages_by_uti.entry(vp.uti.clone()).or_default() += 1;
        if !vp.aliases.is_empty() {
            report.pages_with_aliases += 1;
            report.aliases += vp.aliases.len();
        }
        if !vp.categories.is_empty() {
            report.pages_with_categories += 1;
        }
        if vp.encrypted {
            report.encrypted_pages += 1;
        }
        if vp.data == PageData::Missing {
            report.pages_missing_data += 1;
        }
        let c = convert_page(vp);
        if let Some(v) = c.rtfd_variant {
            *report
                .rtfd_variants
                .entry(variant_label(v).into())
                .or_default() += 1;
        }
        report.attachments += c.attachments.len();
        let cands = secrets::detect_secrets(&c.page.body_md);
        if !cands.is_empty() {
            report.pages_with_secret_candidates += 1;
            report.secret_candidates += cands.len();
            for cand in cands {
                *report
                    .secret_candidates_by_kind
                    .entry(kind_label(cand.kind))
                    .or_default() += 1;
            }
        }
        out.push(c);
    }
    let default = doc
        .default_uuid
        .as_ref()
        .and_then(|u| {
            out.iter()
                .find(|c| c.vp_uuid.eq_ignore_ascii_case(u.trim()))
        })
        .or_else(|| {
            doc.default_page.as_ref().and_then(|name| {
                let k = page_key(name);
                out.iter().find(|c| c.page.key == k)
            })
        })
        .map(|c| c.page.id);
    report.has_default_page = default.is_some();
    (out, default, report)
}

/// Counts-only inspection of a `.vpdoc` package.
pub fn inspect(path: &Path) -> Result<InspectReport> {
    let doc = vpdoc::read_vpdoc(path)?;
    Ok(convert_document(&doc).2)
}

/// The id of the vault's starter `Index` page, if the vault holds nothing else
/// and the page is still untouched (welcome text or empty, no secrets, no
/// attachments).
fn untouched_starter_page(vault: &Vault) -> Option<Uuid> {
    let mut all = vault.pages();
    let page = all.next()?;
    if all.next().is_some() || vault.page_count() != 1 {
        return None;
    }
    let untouched = page.key.eq_ignore_ascii_case("index")
        && !page.deleted
        && (page.body_md.trim().is_empty()
            || page
                .body_md
                .contains("Welcome to your new rVaultWiki vault."))
        && vault.secrets_for(page.id).is_empty()
        && vault.attachments_for(page.id).is_empty();
    untouched.then_some(page.id)
}

/// Import a `.vpdoc` package into an (already unlocked) vault.
pub fn import_into_vault(vault: &mut Vault, path: &Path) -> Result<ImportSummary> {
    let doc = vpdoc::read_vpdoc(path)?;
    let (converted, default, report) = convert_document(&doc);
    drop(doc);
    let mut summary = ImportSummary {
        pages: converted.len(),
        pages_with_secret_candidates: report.pages_with_secret_candidates,
        secret_candidates: report.secret_candidates,
        encrypted_pages: report.encrypted_pages,
        ..Default::default()
    };
    let mut pages = Vec::with_capacity(converted.len());
    let mut atts = Vec::new();
    for c in converted {
        for a in c.attachments {
            if a.data.len() > MAX_ATTACHMENT_BYTES {
                summary.oversized_attachments_skipped += 1;
            } else {
                atts.push(a);
            }
        }
        pages.push(c.page);
    }
    summary.attachments = atts.len();
    // A brand-new vault starts with an untouched welcome `Index`. Drop it so the
    // imported `Index` doesn't end up beside it as a duplicate.
    let brings_index = default.is_some() || pages.iter().any(|p| p.key == "index");
    if brings_index {
        if let Some(id) = untouched_starter_page(vault) {
            vault.delete_page(id)?;
            summary.removed_starter_page = Some(id);
        }
    }
    vault.import_batch(pages, Vec::new(), atts)?;
    if let Some(id) = default {
        vault.set_default_page(Some(id))?;
        summary.default_page_set = true;
    } else {
        vault.ensure_default_page()?;
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_decoding() {
        assert_eq!(decode_text(b"\xEF\xBB\xBFhi"), "hi");
        assert_eq!(decode_text(&[0xFF, 0xFE, b'h', 0, b'i', 0]), "hi");
        assert_eq!(decode_text(&[0xFE, 0xFF, 0, b'h', 0, b'i']), "hi");
        assert_eq!(decode_text("café".as_bytes()), "café");
    }

    #[test]
    fn alias_strings() {
        let mut blob = vec![0u8, 1, 2, 3];
        blob.extend_from_slice(b"Volume:Folder:File.txt");
        blob.extend_from_slice(&[0, 0, 9]);
        for c in "/Volumes/Data/notes.txt".bytes() {
            blob.push(0);
            blob.push(c);
        }
        blob.extend_from_slice(&[0xff, 0xff]);
        let s = alias_path_strings(&blob);
        assert!(s.contains(&"Volume:Folder:File.txt".to_string()), "{s:?}");
        assert!(s.contains(&"/Volumes/Data/notes.txt".to_string()), "{s:?}");
    }

    #[test]
    fn mime_types() {
        assert_eq!(mime_for_name("a.PNG"), "image/png");
        assert_eq!(mime_for_name("x"), "application/octet-stream");
        assert_eq!(ext_for_uti("com.adobe.pdf"), "pdf");
    }
}
