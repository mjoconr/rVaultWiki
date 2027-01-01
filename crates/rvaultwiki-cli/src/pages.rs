//! Wiki page commands for the CLI: list, read, create, edit, attach and delete.
//!
//! Pages and attachments are written with the same core APIs the app uses, so
//! they sync and open in the app like pages edited there.

use std::io::Read;
use std::path::PathBuf;

use clap::Subcommand;
use rvaultwiki_core::attach::{prepare_attachment_file, AttachError};
use rvaultwiki_core::model::{AttachmentInfo, Page};
use rvaultwiki_core::vault::{PageEdit, PageSaveOutcome};
use rvaultwiki_core::Vault;
use serde::Serialize;
use uuid::Uuid;

use super::{emit_ok, CliError};
use rvaultwiki_core::format_utc;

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
            let prepared = prepare_attachment_file(&file).map_err(attach_err)?;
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

fn attach_err(e: AttachError) -> CliError {
    match e.hint {
        Some(hint) => CliError::with_hint(e.message, hint),
        None => CliError::msg(e.message),
    }
}
