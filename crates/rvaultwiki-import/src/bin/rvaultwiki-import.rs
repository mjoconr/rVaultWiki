//! `rvaultwiki-import` — bring a VoodooPad 5 `.vpdoc` package into a new,
//! encrypted rVaultWiki vault.
//!
//! ```text
//! rvaultwiki-import --vpdoc Notes.vpdoc --inspect
//! rvaultwiki-import --vpdoc Notes.vpdoc --vault Notes.vault --name "Notes"
//! ```
//!
//! Output is counts only — never page names or content. The source package
//! is read-only and no plaintext is written to disk.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use rvaultwiki_core::Vault;
use zeroize::Zeroizing;

#[derive(Parser, Debug)]
#[command(
    name = "rvaultwiki-import",
    version,
    about = "Import a VoodooPad 5 .vpdoc package into an encrypted rVaultWiki vault",
    after_help = "Examples:\n  rvaultwiki-import --vpdoc ~/Notes.vpdoc --inspect\n  RVAULTWIKI_VAULT_PASSWORD=... rvaultwiki-import --vpdoc ~/Notes.vpdoc --vault Notes.vault --name Notes"
)]
struct Cli {
    /// Path to the .vpdoc package (folder). Opened read-only.
    #[arg(long)]
    vpdoc: PathBuf,
    /// Print counts only (pages by type, attachments, detected secrets) and exit.
    #[arg(long)]
    inspect: bool,
    /// Output vault file to create (refuses to overwrite).
    #[arg(long, required_unless_present = "inspect")]
    vault: Option<PathBuf>,
    /// Vault name (defaults to the .vpdoc file name).
    #[arg(long)]
    name: Option<String>,
    /// Print machine-readable JSON instead of text.
    #[arg(long)]
    json: bool,
}

fn read_password() -> Result<Zeroizing<String>, String> {
    if let Ok(pw) = std::env::var("RVAULTWIKI_VAULT_PASSWORD") {
        if !pw.is_empty() {
            return Ok(Zeroizing::new(pw));
        }
    }
    let pw = Zeroizing::new(
        rpassword::prompt_password("New vault master password: ").map_err(|e| e.to_string())?,
    );
    let again = Zeroizing::new(
        rpassword::prompt_password("Repeat master password: ").map_err(|e| e.to_string())?,
    );
    if *pw != *again {
        return Err("passwords do not match".into());
    }
    Ok(pw)
}

fn print_map(title: &str, m: &std::collections::BTreeMap<String, usize>) {
    if m.is_empty() {
        return;
    }
    println!("{title}:");
    for (k, v) in m {
        println!("  {k:<32} {v}");
    }
}

fn run(cli: Cli) -> Result<(), String> {
    if cli.inspect {
        let r = rvaultwiki_import::inspect(&cli.vpdoc).map_err(|e| e.to_string())?;
        if cli.json {
            println!(
                "{}",
                serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?
            );
            return Ok(());
        }
        println!("pages:                         {}", r.pages);
        print_map("pages by type (UTI)", &r.pages_by_uti);
        print_map("rich-text (RTFD) storage", &r.rtfd_variants);
        println!("attachments:                   {}", r.attachments);
        println!(
            "pages with aliases:            {} ({} aliases)",
            r.pages_with_aliases, r.aliases
        );
        println!("pages with categories:         {}", r.pages_with_categories);
        println!("encrypted pages:               {}", r.encrypted_pages);
        println!("pages missing data:            {}", r.pages_missing_data);
        println!(
            "pages with detected secrets:   {}",
            r.pages_with_secret_candidates
        );
        println!("detected secret candidates:    {}", r.secret_candidates);
        print_map("secret candidates by kind", &r.secret_candidates_by_kind);
        println!(
            "default page found:            {}",
            if r.has_default_page { "yes" } else { "no" }
        );
        return Ok(());
    }
    let out = cli
        .vault
        .ok_or("--vault is required unless --inspect is given")?;
    if out.exists() {
        return Err("the output vault file already exists (refusing to overwrite)".into());
    }
    if !rvaultwiki_import::vpdoc::looks_like_vpdoc(&cli.vpdoc) {
        return Err(rvaultwiki_import::ImportError::NotVpdoc.to_string());
    }
    let name = cli.name.unwrap_or_else(|| {
        cli.vpdoc
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("VoodooPad")
            .replace('_', " ")
    });
    let password = read_password()?;
    if password.chars().count() < 8 {
        return Err("please use a master password of at least 8 characters".into());
    }
    let mut vault = Vault::create(&out, &name, &password).map_err(|e| e.to_string())?;
    let summary = match rvaultwiki_import::import_into_vault(&mut vault, &cli.vpdoc) {
        Ok(s) => s,
        Err(e) => {
            drop(vault);
            let _ = std::fs::remove_file(&out);
            return Err(e.to_string());
        }
    };
    if cli.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&summary).map_err(|e| e.to_string())?
        );
    } else {
        println!("imported pages:                {}", summary.pages);
        println!("imported attachments:          {}", summary.attachments);
        println!("encrypted pages (placeholder): {}", summary.encrypted_pages);
        println!(
            "oversized attachments skipped: {}",
            summary.oversized_attachments_skipped
        );
        println!(
            "pages with detected secrets:   {} ({} candidates — review them in the app)",
            summary.pages_with_secret_candidates, summary.secret_candidates
        );
        println!(
            "default page set:              {}",
            if summary.default_page_set {
                "yes"
            } else {
                "no (created Index)"
            }
        );
        println!("vault written (encrypted):     {}", out.display());
    }
    Ok(())
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("rvaultwiki-import: {e}");
            ExitCode::FAILURE
        }
    }
}
