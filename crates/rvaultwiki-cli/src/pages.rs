//! Wiki page commands for the CLI: list, read, create, edit, attach and delete.
//!
//! Pages and attachments are written with the same core APIs the app uses, so
//! they sync and open in the app like pages edited there.

use std::io::Read;
use std::path::{Path, PathBuf};

use clap::Subcommand;
use rvaultwiki_core::model::{AttachmentInfo, Page, MAX_ATTACHMENT_BYTES};
use rvaultwiki_core::vault::{PageEdit, PageSaveOutcome};
use rvaultwiki_core::Vault;
use serde::Serialize;
use uuid::Uuid;

use super::{emit_ok, CliError};
use rvaultwiki_core::format_utc;

const IMAGE_MAX_EDGE: u32 = 2560;
const IMAGE_TARGET_BYTES: usize = 2 * 1024 * 1024;
const MAX_IMAGE_SOURCE_BYTES: u64 = 200 * 1024 * 1024;
const ENCODE_ATTEMPTS: &[(u32, u8)] = &[
    (2560, 85),
    (2560, 75),
    (2560, 65),
    (2048, 75),
    (2048, 65),
    (1600, 70),
    (1280, 65),
    (1024, 60),
    (800, 55),
];

#[derive(Subcommand)]
pub enum PageCommand {
    /// List wiki pages (id, title, updated, revision).
    #[command(
        after_help = "Examples:\n  rvaultwiki-cli --vault team.vault --key-file team.key page list\n  rvaultwiki-cli --vault personal.vault --key-file personal.key --mount Inventory page list --json"
    )]
    List,

    /// Read a wiki page: Markdown body, revision and attachments.
    #[command(
        after_help = "Examples:\n  rvaultwiki-cli --vault team.vault --key-file team.key page read \"Parts - Box 1\"\n  rvaultwiki-cli --vault team.vault --key-file team.key page read 3f2a... --json"
    )]
    Read {
        /// Page ID (UUID) or page title.
        page: String,
    },

    /// Create a wiki page.
    #[command(
        after_help = "Examples:\n  rvaultwiki-cli --vault team.vault --key-file team.key page create --title \"Parts - Box 1\"\n  rvaultwiki-cli --vault team.vault --key-file team.key page create --title \"Parts - Box 1\" --body-file box1.md --json\n  printf '# Notes\\n' | rvaultwiki-cli --vault team.vault --key-file team.key page create --title Notes --body-file -"
    )]
    Create {
        /// Title of the new page (must be unique, ignoring case).
        #[arg(long)]
        title: String,
        /// Markdown body.
        #[arg(long, conflicts_with = "body_file")]
        body: Option<String>,
        /// Read the Markdown body from this file (`-` for stdin).
        #[arg(long)]
        body_file: Option<PathBuf>,
        /// Author attribution (accepted for consistency; pages do not store an author).
        #[arg(long, default_value = "Owner")]
        author: String,
    },

    /// Edit a wiki page's Markdown body with optimistic concurrency (--expect-rev).
    #[command(
        after_help = "Examples:\n  rvaultwiki-cli --vault team.vault --key-file team.key page edit \"Parts - Box 1\" --body-file box1.md --expect-rev 0123abcd\n  rvaultwiki-cli --vault team.vault --key-file team.key page edit \"Parts - Box 1\" --append=\"- B1-07 M3 screws\" --expect-rev 0123abcd --json\n  rvaultwiki-cli --vault team.vault --key-file team.key page edit 3f2a... --body \"New text\" --expect-rev 0123abcd"
    )]
    Edit {
        /// Page ID (UUID) or page title.
        page: String,
        /// Replacement Markdown body.
        #[arg(long, conflicts_with_all = ["body_file", "append"])]
        body: Option<String>,
        /// Read the replacement Markdown body from this file (`-` for stdin).
        #[arg(long, conflicts_with = "append")]
        body_file: Option<PathBuf>,
        /// Text to add at the end of the page (on a new line).
        #[arg(long)]
        append: Option<String>,
        /// Revision returned by `page read` / `page list` for this page.
        #[arg(long)]
        expect_rev: String,
        /// Author attribution (accepted for consistency; pages do not store an author).
        #[arg(long, default_value = "Owner")]
        author: String,
    },

    /// Attach a photo or file to a wiki page. Pictures are shrunk automatically.
    #[command(
        after_help = "Examples:\n  rvaultwiki-cli --vault team.vault --key-file team.key page attach \"Parts - Box 1\" --file box1.jpg --insert --alt \"Box 1\"\n  rvaultwiki-cli --vault team.vault --key-file team.key page attach \"Parts - Box 1\" --file manual.pdf --json\n\nPictures are resized to at most 2560 px on the long edge and re-encoded, aiming for under 2 MB.\nVideos over 20 MB are refused: add them to the page as a link instead."
    )]
    Attach {
        /// Page ID (UUID) or page title.
        page: String,
        /// File to attach.
        #[arg(long)]
        file: PathBuf,
        /// Alt text for the inline image added by --insert (defaults to the file name).
        #[arg(long)]
        alt: Option<String>,
        /// Also add a reference to the attachment at the end of the page body.
        #[arg(long)]
        insert: bool,
        /// Expected page revision. Required with --insert.
        #[arg(long)]
        expect_rev: Option<String>,
        /// Author attribution (accepted for consistency; pages do not store an author).
        #[arg(long, default_value = "Owner")]
        author: String,
    },

    /// Delete a wiki page together with its secrets and attachments.
    #[command(
        after_help = "Examples:\n  rvaultwiki-cli --vault team.vault --key-file team.key page delete \"Old notes\"\n  rvaultwiki-cli --vault team.vault --key-file team.key page delete 3f2a... --expect-rev 0123abcd --json"
    )]
    Delete {
        /// Page ID (UUID) or page title.
        page: String,
        /// Only delete if the page is still at this revision.
        #[arg(long)]
        expect_rev: Option<String>,
    },
}
#[derive(Serialize)]
struct PageSummary {
    id: Uuid,
    title: String,
    updated_at: i64,
    updated: String,
    rev: String,
}

#[derive(Serialize)]
struct PageDetail {
    id: Uuid,
    title: String,
    rev: String,
    created_at: i64,
    updated_at: i64,
    updated: String,
    aliases: Vec<String>,
    body: String,
    attachments: Vec<AttachmentInfo>,
}

fn detail(vault: &Vault, p: &Page) -> PageDetail {
    PageDetail {
        id: p.id,
        title: p.display_name.clone(),
        rev: p.content_rev(),
        created_at: p.created_at,
        updated_at: p.modified_at,
        updated: iso_utc(p.modified_at),
        aliases: p.aliases.clone(),
        body: p.body_md.clone(),
        attachments: vault.attachments_for(p.id),
    }
}

fn find_page<'a>(vault: &'a Vault, key: &str) -> Result<&'a Page, CliError> {
    let key = key.trim();
    if let Ok(id) = Uuid::parse_str(key) {
        if let Some(p) = vault.page(id) {
            return Ok(p);
        }
    }
    vault.page_by_name(key).ok_or_else(|| {
        CliError::msg(format!(
            "Page not found: \"{key}\". Use `page list` to see page IDs and titles."
        ))
    })
}

fn read_body(body: Option<String>, body_file: Option<PathBuf>) -> Result<Option<String>, CliError> {
    if let Some(b) = body {
        return Ok(Some(b));
    }
    let Some(path) = body_file else {
        return Ok(None);
    };
    if path.as_os_str() == "-" {
        let mut s = String::new();
        std::io::stdin()
            .read_to_string(&mut s)
            .map_err(|e| CliError::msg(format!("Could not read the body from stdin: {e}")))?;
        return Ok(Some(s));
    }
    std::fs::read_to_string(&path)
        .map(Some)
        .map_err(|e| CliError::msg(format!("Could not read {}: {e}", path.display())))
}

fn conflict(page: &Page, expected: &str) -> CliError {
    let current = page.content_rev();
    CliError {
        message: format!(
            "revision conflict on page \"{}\": current rev is {current} (you expected {expected}); nothing was changed",
            page.display_name
        ),
        hint: Some(format!(
            "Re-read the page and retry with --expect-rev {current}"
        )),
        exit_code: 2,
        conflict_data: Some(Box::new(serde_json::json!({
            "outcome": "conflict",
            "current": { "id": page.id, "title": page.display_name, "rev": current },
        }))),
    }
}

fn check_rev(page: &Page, expected: &str) -> Result<(), CliError> {
    if page.content_rev() == expected.trim() {
        Ok(())
    } else {
        Err(conflict(page, expected))
    }
}

fn core_err(e: rvaultwiki_core::Error) -> CliError {
    CliError::msg(e.to_string())
}

/// UTC time as ISO 8601 with a `Z` suffix, e.g. `2026-12-30T22:59:23Z`.
fn iso_utc(ms: i64) -> String {
    format!("{}Z", format_utc(ms).replacen(' ', "T", 1))
}

/// Adds `text` after the existing body as its own Markdown block, with a blank
/// line before it, so it is not pulled into a trailing list item or paragraph.
/// The result always ends with a newline.
fn append_block(body: &str, text: &str) -> String {
    let trimmed = body.trim_end_matches(['\n', '\r']);
    if trimmed.trim().is_empty() {
        format!("{text}\n")
    } else {
        format!("{trimmed}\n\n{text}\n")
    }
}

fn append_line(body: &str, text: &str) -> String {
    if body.is_empty() {
        format!("{text}\n")
    } else if body.ends_with('\n') {
        format!("{body}{text}\n")
    } else {
        format!("{body}\n{text}\n")
    }
}

fn edit_with_body(p: &Page, body: String) -> PageEdit {
    PageEdit {
        id: p.id,
        display_name: p.display_name.clone(),
        body_md: body,
        aliases: p.aliases.clone(),
        categories: p.categories.clone(),
    }
}
pub fn run(vault: &mut Vault, cmd: PageCommand, json: bool) -> Result<(), CliError> {
    match cmd {
        PageCommand::List => {
            let mut pages: Vec<PageSummary> = vault
                .pages()
                .map(|p| PageSummary {
                    id: p.id,
                    title: p.display_name.clone(),
                    updated_at: p.modified_at,
                    updated: iso_utc(p.modified_at),
                    rev: p.content_rev(),
                })
                .collect();
            pages.sort_by_key(|p| p.title.to_lowercase());
            let human = if pages.is_empty() {
                "no pages found".to_string()
            } else {
                pages
                    .iter()
                    .map(|p| format!("{}  {}  {}  (rev: {})", p.id, p.updated, p.title, p.rev))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            emit_ok(json, &pages, &[], &human);
            Ok(())
        }
        PageCommand::Read { page } => {
            let p = find_page(vault, &page)?;
            let d = detail(vault, p);
            let mut human = format!(
                "{}  \"{}\"  updated {}  (rev: {})\n\n{}",
                d.id, d.title, d.updated, d.rev, d.body
            );
            if !d.attachments.is_empty() {
                human.push_str("\n\nAttachments:\n");
                for a in &d.attachments {
                    human.push_str(&format!(
                        "  {}  {}  {}  {} bytes\n",
                        a.id, a.filename, a.mime_type, a.size
                    ));
                }
            }
            emit_ok(json, &d, &[], human.trim_end());
            Ok(())
        }
        PageCommand::Create {
            title,
            body,
            body_file,
            author: _,
        } => {
            let body = read_body(body, body_file)?.unwrap_or_default();
            let p = vault.create_page(&title, &body).map_err(core_err)?;
            let d = detail(vault, &p);
            let human = format!("created page {} \"{}\" (rev: {})", d.id, d.title, d.rev);
            emit_ok(json, &d, &[], &human);
            Ok(())
        }
        PageCommand::Edit {
            page,
            body,
            body_file,
            append,
            expect_rev,
            author: _,
        } => {
            let current = find_page(vault, &page)?.clone();
            check_rev(&current, &expect_rev)?;
            let new_body = if let Some(text) = append {
                append_line(&current.body_md, &text)
            } else {
                read_body(body, body_file)?.ok_or_else(|| {
                    CliError::with_hint(
                        "Nothing to change.",
                        "Pass --body <md>, --body-file <path> or --append <text>.",
                    )
                })?
            };
            match vault
                .save_page_edit(edit_with_body(&current, new_body), Some(expect_rev.trim()))
                .map_err(core_err)?
            {
                PageSaveOutcome::Saved(p) => {
                    let d = detail(vault, &p);
                    let human = format!("saved page {} \"{}\" (rev: {})", d.id, d.title, d.rev);
                    emit_ok(json, &d, &[], &human);
                    Ok(())
                }
                PageSaveOutcome::ConflictCopy { copy, .. } => {
                    // Changed between the check and the save: the draft was kept
                    // as a conflict copy by the core, as in the app.
                    let mut err = conflict(&current, &expect_rev);
                    err.message = format!(
                        "revision conflict on page \"{}\": the page changed; your edit was kept as page \"{}\"",
                        current.display_name, copy.display_name
                    );
                    Err(err)
                }
            }
        }
        PageCommand::Attach {
            page,
            file,
            alt,
            insert,
            expect_rev,
            author: _,
        } => {
            let current = find_page(vault, &page)?.clone();
            if insert && expect_rev.is_none() {
                return Err(CliError::with_hint(
                    "--insert changes the page body, so it needs --expect-rev.",
                    "Run `page read` to get the current rev, then pass it with --expect-rev.",
                ));
            }
            if let Some(expected) = expect_rev.as_deref() {
                check_rev(&current, expected)?;
            }
            let prepared = prepare_file(&file)?;
            let info = vault
                .add_attachment(
                    current.id,
                    &prepared.filename,
                    &prepared.mime,
                    prepared.data,
                )
                .map_err(core_err)?;
            let clean = |s: &str| s.replace(['[', ']'], "");
            let reference = if info.mime_type.starts_with("image/") {
                let alt = alt.clone().unwrap_or_else(|| info.filename.clone());
                format!("![{}](attachment:{})", clean(&alt), info.id)
            } else {
                format!("[{}](attachment:{})", clean(&info.filename), info.id)
            };
            let mut warnings = Vec::new();
            let mut page_after = current.clone();
            if insert {
                let body = append_block(&current.body_md, &reference);
                match vault
                    .save_page_edit(edit_with_body(&current, body), expect_rev.as_deref())
                    .map_err(core_err)?
                {
                    PageSaveOutcome::Saved(p) => page_after = p,
                    PageSaveOutcome::ConflictCopy { copy, .. } => warnings.push(format!(
                        "The page changed while attaching; the reference was saved on \"{}\" instead.",
                        copy.display_name
                    )),
                }
            }
            let d = detail(vault, &page_after);
            let data = serde_json::json!({
                "attachment": info,
                "reference": reference,
                "inserted": insert,
                "original_size": prepared.original_size,
                "shrunk": prepared.shrunk,
                "page": { "id": d.id, "title": d.title, "rev": d.rev },
            });
            let size_note = if prepared.shrunk {
                format!(
                    " (shrunk from {} to {} bytes)",
                    prepared.original_size, info.size
                )
            } else {
                format!(" ({} bytes)", info.size)
            };
            let human = format!(
                "attached {} \"{}\" to \"{}\"{size_note}\nreference: {reference}{}",
                info.id,
                info.filename,
                d.title,
                if insert { " (added to the page)" } else { "" }
            );
            emit_ok(json, &data, &warnings, &human);
            Ok(())
        }
        PageCommand::Delete { page, expect_rev } => {
            let current = find_page(vault, &page)?.clone();
            if let Some(expected) = expect_rev.as_deref() {
                check_rev(&current, expected)?;
            }
            vault.delete_page(current.id).map_err(core_err)?;
            let data = serde_json::json!({ "deleted": true, "id": current.id, "title": current.display_name });
            let human = format!("deleted page {} \"{}\"", current.id, current.display_name);
            emit_ok(json, &data, &[], &human);
            Ok(())
        }
    }
}
struct Prepared {
    filename: String,
    mime: String,
    data: Vec<u8>,
    original_size: usize,
    shrunk: bool,
}

fn ext_of(name: &str) -> String {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn is_video(ext: &str) -> bool {
    matches!(
        ext,
        "mp4"
            | "m4v"
            | "mov"
            | "webm"
            | "avi"
            | "mkv"
            | "3gp"
            | "3g2"
            | "mts"
            | "m2ts"
            | "wmv"
            | "flv"
            | "ogv"
            | "mpg"
            | "mpeg"
    )
}

/// Picture formats the CLI can decode and shrink. GIFs, SVGs and HEIC are stored as they are.
fn is_picture(ext: &str) -> bool {
    matches!(
        ext,
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "tif" | "tiff"
    )
}

fn human_mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}

fn prepare_file(path: &Path) -> Result<Prepared, CliError> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("attachment")
        .to_string();
    let meta = std::fs::metadata(path)
        .map_err(|e| CliError::msg(format!("Could not read {}: {e}", path.display())))?;
    if !meta.is_file() {
        return Err(CliError::msg(format!("{} is not a file.", path.display())));
    }
    let ext = ext_of(&name);
    let size = meta.len();
    if is_video(&ext) && size > MAX_ATTACHMENT_BYTES as u64 {
        return Err(CliError::with_hint(
            format!(
                "\"{name}\" is {}. Videos over 20 MB are not stored in the vault.",
                human_mb(size)
            ),
            "Add the video to the page as a link instead, e.g. [Video](https://example.com/video).",
        ));
    }
    if is_picture(&ext) {
        if size > MAX_IMAGE_SOURCE_BYTES {
            return Err(CliError::msg(format!(
                "\"{name}\" is {}. Pictures larger than 200 MB can't be added.",
                human_mb(size)
            )));
        }
        let data = std::fs::read(path).map_err(|e| CliError::msg(e.to_string()))?;
        let p = shrink_picture(name, data);
        if p.data.len() > MAX_ATTACHMENT_BYTES {
            return Err(CliError::msg(format!(
                "\"{}\" is still larger than 20 MB after shrinking.",
                p.filename
            )));
        }
        return Ok(p);
    }
    if size > MAX_ATTACHMENT_BYTES as u64 {
        return Err(CliError::msg(format!(
            "\"{name}\" is {}. Files larger than 20 MB can't be stored in the vault.",
            human_mb(size)
        )));
    }
    let data = std::fs::read(path).map_err(|e| CliError::msg(e.to_string()))?;
    let mime = mime_for(&name);
    Ok(Prepared {
        filename: name,
        mime,
        data,
        original_size: size as usize,
        shrunk: false,
    })
}

/// MIME type by extension, matching the app's attachment commands.
fn mime_for(name: &str) -> String {
    match ext_of(name).as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "tif" | "tiff" => "image/tiff",
        "heic" => "image/heic",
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
    .to_string()
}

fn with_ext(name: &str, mime: &str) -> String {
    let ext = match mime {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        _ => return name.to_string(),
    };
    let base = Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("picture");
    format!("{base}.{ext}")
}

/// Shrink a picture the same way the app does: at most 2560 px on the long
/// edge, re-encoded, aiming for under 2 MB. If it can't be decoded it is kept
/// as it is (within the vault's 20 MB limit).
fn shrink_picture(name: String, data: Vec<u8>) -> Prepared {
    let original_size = data.len();
    let mime = mime_for(&name);
    let keep = |data: Vec<u8>| Prepared {
        filename: name.clone(),
        mime: mime.clone(),
        data,
        original_size,
        shrunk: false,
    };
    let Ok(reader) = image::ImageReader::new(std::io::Cursor::new(&data)).with_guessed_format()
    else {
        return keep(data);
    };
    let Ok(mut decoder) = reader.into_decoder() else {
        return keep(data);
    };
    let orientation = image::ImageDecoder::orientation(&mut decoder)
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let Ok(mut img) = image::DynamicImage::from_decoder(decoder) else {
        return keep(data);
    };
    img.apply_orientation(orientation);
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return keep(data);
    }
    let alpha = img.color().has_alpha() && has_transparency(&img);
    let mut attempts: Vec<Vec<(String, Vec<u8>)>> = Vec::new();
    for (edge, quality) in ENCODE_ATTEMPTS {
        let scaled = if w.max(h) > *edge {
            img.resize(*edge, *edge, image::imageops::FilterType::Lanczos3)
        } else {
            img.clone()
        };
        let mut group = Vec::new();
        if alpha {
            if let Some(b) = encode_png(&scaled) {
                group.push(("image/png".to_string(), b));
            }
        } else {
            let rgb = flatten_white(&scaled);
            if let Some(b) = encode_jpeg(&rgb, *quality) {
                group.push(("image/jpeg".to_string(), b));
            }
            if *edge == IMAGE_MAX_EDGE && *quality >= 85 {
                if let Some(b) = encode_png(&image::DynamicImage::ImageRgb8(rgb)) {
                    group.push(("image/png".to_string(), b));
                }
            }
        }
        let under = group.iter().any(|(_, b)| b.len() <= IMAGE_TARGET_BYTES);
        attempts.push(group);
        if under {
            break;
        }
    }
    let within_edge = w.max(h) <= IMAGE_MAX_EDGE;
    match choose(original_size, within_edge, &attempts) {
        None => keep(data),
        Some((mime_out, bytes)) => {
            let shrunk = bytes.len() < original_size || !within_edge;
            Prepared {
                filename: with_ext(&name, &mime_out),
                mime: mime_out,
                data: bytes,
                original_size,
                shrunk,
            }
        }
    }
}

fn choose(
    original_size: usize,
    within_edge: bool,
    attempts: &[Vec<(String, Vec<u8>)>],
) -> Option<(String, Vec<u8>)> {
    if attempts.iter().all(|g| g.is_empty()) {
        return None;
    }
    for group in attempts {
        let under: Vec<&(String, Vec<u8>)> = group
            .iter()
            .filter(|(_, b)| b.len() <= IMAGE_TARGET_BYTES)
            .collect();
        if under.is_empty() {
            continue;
        }
        let best = under.iter().min_by_key(|(_, b)| b.len()).unwrap();
        if within_edge && original_size <= IMAGE_TARGET_BYTES && original_size <= best.1.len() {
            return None;
        }
        return Some((*best).clone());
    }
    let smallest = attempts
        .iter()
        .flatten()
        .min_by_key(|(_, b)| b.len())
        .unwrap();
    if within_edge && original_size < smallest.1.len() {
        return None;
    }
    Some(smallest.clone())
}

fn has_transparency(img: &image::DynamicImage) -> bool {
    img.to_rgba8().pixels().any(|p| p.0[3] < 255)
}

/// Drops an unused alpha channel onto white, like the app does before JPEG.
fn flatten_white(img: &image::DynamicImage) -> image::RgbImage {
    if !img.color().has_alpha() {
        return img.to_rgb8();
    }
    let rgba = img.to_rgba8();
    image::RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let p = rgba.get_pixel(x, y).0;
        let a = p[3] as u32;
        image::Rgb([
            ((p[0] as u32 * a + 255 * (255 - a)) / 255) as u8,
            ((p[1] as u32 * a + 255 * (255 - a)) / 255) as u8,
            ((p[2] as u32 * a + 255 * (255 - a)) / 255) as u8,
        ])
    })
}

fn encode_png(img: &image::DynamicImage) -> Option<Vec<u8>> {
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

fn encode_jpeg(img: &image::RgbImage, quality: u8) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
    img.write_with_encoder(enc).ok()?;
    Some(out)
}
