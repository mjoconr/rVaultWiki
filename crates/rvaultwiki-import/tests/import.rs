//! Importer tests against synthetic VoodooPad 5 packages (no real data).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, UNIX_EPOCH};

use plist::{Dictionary, Value};
use rvaultwiki_core::crypto::KdfParams;
use rvaultwiki_core::Vault;
use rvaultwiki_import::rtfd::build_flat_rtfd;

const U_FLAT: &str = "0A1B2C3D-0000-4000-8000-000000000001";
const U_PLAIN_RTF: &str = "1A1B2C3D-0000-4000-8000-000000000002";
const U_DIR: &str = "2A1B2C3D-0000-4000-8000-000000000003";
const U_TEXT: &str = "3A1B2C3D-0000-4000-8000-000000000004";
const U_MD: &str = "4A1B2C3D-0000-4000-8000-000000000005";
const U_PDF: &str = "5A1B2C3D-0000-4000-8000-000000000006";
const U_ALIAS: &str = "6A1B2C3D-0000-4000-8000-000000000007";
const U_ENC: &str = "7A1B2C3D-0000-4000-8000-000000000008";
const U_MISSING: &str = "8A1B2C3D-0000-4000-8000-000000000009";

struct Meta<'a> {
    uuid: &'a str,
    name: &'a str,
    uti: &'a str,
    aliases: &'a [&'a str],
    categories: &'a [&'a str],
    encrypted: bool,
    binary_plist: bool,
}

fn date(secs: u64) -> Value {
    Value::Date((UNIX_EPOCH + Duration::from_secs(secs)).into())
}

fn write_meta(root: &Path, m: &Meta) -> PathBuf {
    let dir = root.join("pages").join(m.uuid[..1].to_lowercase());
    std::fs::create_dir_all(&dir).unwrap();
    let mut d = Dictionary::new();
    d.insert("uuid".into(), Value::String(m.uuid.into()));
    d.insert("displayName".into(), Value::String(m.name.into()));
    d.insert("key".into(), Value::String(m.name.to_lowercase()));
    d.insert("uti".into(), Value::String(m.uti.into()));
    d.insert("createdDate".into(), date(1_600_000_000));
    d.insert("modifiedDate".into(), date(1_700_000_000));
    if !m.aliases.is_empty() {
        d.insert(
            "aliases".into(),
            Value::Array(
                m.aliases
                    .iter()
                    .map(|a| Value::String((*a).into()))
                    .collect(),
            ),
        );
    }
    if !m.categories.is_empty() {
        d.insert(
            "categories".into(),
            Value::Array(
                m.categories
                    .iter()
                    .map(|a| Value::String((*a).into()))
                    .collect(),
            ),
        );
    }
    if m.encrypted {
        d.insert("encrypted".into(), Value::Boolean(true));
    }
    let path = dir.join(format!("{}.plist", m.uuid));
    if m.binary_plist {
        Value::Dictionary(d).to_file_binary(&path).unwrap();
    } else {
        Value::Dictionary(d).to_file_xml(&path).unwrap();
    }
    dir.join(m.uuid)
}

fn meta<'a>(uuid: &'a str, name: &'a str, uti: &'a str) -> Meta<'a> {
    Meta {
        uuid,
        name,
        uti,
        aliases: &[],
        categories: &[],
        encrypted: false,
        binary_plist: false,
    }
}

const FLAT_RTF: &str = r"{\rtf1\ansi\ansicpg1252\cocoartf2761
{\fonttbl\f0\fmodern\fcharset0 Menlo-Regular;}
{\colortbl;\red255\green255\blue255;}
\pard\f0\fs24 \cf0 Proxmox box in the cupboard\
root password: Sup3r!Secret\
{{\NeXTGraphic diagram.png \width400 \height300
}\'ac}\
See Index for more.\
}";

/// Build a synthetic `.vpdoc` covering every supported page type.
fn build_fixture(root: &Path) {
    std::fs::create_dir_all(root.join("pages")).unwrap();
    let mut store = Dictionary::new();
    store.insert("VoodooPadBundleVersion".into(), Value::String("6".into()));
    Value::Dictionary(store)
        .to_file_xml(root.join("storeinfo.plist"))
        .unwrap();
    let mut props = Dictionary::new();
    props.insert("defaultUUID".into(), Value::String(U_PLAIN_RTF.into()));
    props.insert("defaultPage".into(), Value::String("index".into()));
    Value::Dictionary(props)
        .to_file_binary(root.join("properties.plist"))
        .unwrap();
    let mut tags = Dictionary::new();
    tags.insert(
        "projects".into(),
        Value::Array(vec![Value::String(U_TEXT.into())]),
    );
    Value::Dictionary(tags)
        .to_file_xml(root.join("tags.plist"))
        .unwrap();

    // 1. flat serialized RTFD with an embedded image
    let data = write_meta(
        root,
        &Meta {
            aliases: &["HomeLab", "PVE Box"],
            categories: &["infra"],
            binary_plist: true,
            ..meta(U_FLAT, "Home Server", "com.apple.rtfd")
        },
    );
    std::fs::write(
        data,
        build_flat_rtfd(&[
            ("TXT.rtf", FLAT_RTF.as_bytes()),
            ("diagram.png", b"\x89PNG\r\n\x1a\nfakepng"),
            ("notes.pdf", b"%PDF-1.4 unreferenced"),
        ]),
    )
    .unwrap();
    // 2. plain RTF file
    let data = write_meta(root, &meta(U_PLAIN_RTF, "Index", "com.apple.rtfd"));
    std::fs::write(
        data,
        r"{\rtf1\ansi Welcome. See \b Home Server\b0  and HomeLab.\par}",
    )
    .unwrap();
    // 3. .rtfd directory bundle
    let data = write_meta(root, &meta(U_DIR, "Bundle Page", "com.apple.rtfd"));
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("TXT.rtf"), r"{\rtf1\ansi Bundle text\par}").unwrap();
    std::fs::write(data.join("photo.jpg"), b"\xff\xd8\xff fakejpg").unwrap();
    // 4. plain UTF-8 text with an API key
    let data = write_meta(root, &meta(U_TEXT, "Plain Notes", "public.utf8-plain-text"));
    std::fs::write(
        data,
        "log dump\nANTHROPIC sk-ant-api03-abcdefghijklmnopqrstuvwxyz\ncafé ✓\n",
    )
    .unwrap();
    // 5. Markdown
    let data = write_meta(
        root,
        &meta(U_MD, "Markdown Page", "net.daringfireball.markdown"),
    );
    std::fs::write(data, "# Heading\n\n| a | b |\n|---|---|\n| 1 | 2 |\n").unwrap();
    // 6. PDF
    let data = write_meta(root, &meta(U_PDF, "Manual", "com.adobe.pdf"));
    std::fs::write(data, b"%PDF-1.7 synthetic").unwrap();
    // 7. file alias
    let data = write_meta(root, &meta(U_ALIAS, "Alias Page", "com.fm.file-alias"));
    let mut alias = b"book\0\0\0\0mark\0\0".to_vec();
    alias.extend_from_slice(b"/Volumes/Archive/report.txt");
    alias.extend_from_slice(&[0, 1, 2]);
    std::fs::write(data, alias).unwrap();
    // 8. encrypted page
    let data = write_meta(
        root,
        &Meta {
            encrypted: true,
            ..meta(U_ENC, "Locked Page", "com.apple.rtfd")
        },
    );
    std::fs::write(data, b"\x01\x02\x03 ciphertext").unwrap();
    // 9. metadata without data
    write_meta(
        root,
        &meta(U_MISSING, "Empty Page", "public.utf8-plain-text"),
    );
}

fn tree_digest(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.insert(p.clone(), std::fs::read(&p).unwrap());
            }
        }
    }
    out
}

#[test]
fn inspect_reports_counts_only() {
    let dir = tempfile::tempdir().unwrap();
    let doc = dir.path().join("Synthetic.vpdoc");
    build_fixture(&doc);
    let r = rvaultwiki_import::inspect(&doc).unwrap();
    assert_eq!(r.pages, 9);
    assert_eq!(r.pages_by_uti["com.apple.rtfd"], 4);
    assert_eq!(r.pages_by_uti["public.utf8-plain-text"], 2);
    assert_eq!(r.pages_by_uti["net.daringfireball.markdown"], 1);
    assert_eq!(r.pages_by_uti["com.adobe.pdf"], 1);
    assert_eq!(r.pages_by_uti["com.fm.file-alias"], 1);
    assert_eq!(r.rtfd_variants["flat_serialized"], 1);
    assert_eq!(r.rtfd_variants["plain_rtf"], 1);
    assert_eq!(r.rtfd_variants["directory"], 1);
    // diagram.png + notes.pdf + photo.jpg + manual pdf + encrypted blob
    assert_eq!(r.attachments, 5);
    assert_eq!((r.pages_with_aliases, r.aliases), (1, 2));
    assert_eq!(r.pages_with_categories, 2, "categories + tags.plist");
    assert_eq!(r.encrypted_pages, 1);
    assert_eq!(r.pages_missing_data, 1);
    assert_eq!(r.pages_with_secret_candidates, 2);
    assert_eq!(r.secret_candidates, 2);
    assert_eq!(r.secret_candidates_by_kind["ApiKey"], 1);
    assert_eq!(r.secret_candidates_by_kind["Password"], 1);
    assert!(r.has_default_page);
    let json = serde_json::to_string(&r).unwrap();
    for leak in [
        "Home Server",
        "Sup3r",
        "sk-ant",
        "Plain Notes",
        "Proxmox",
        "Welcome",
    ] {
        assert!(!json.contains(leak), "report leaked {leak}");
    }
}

#[test]
fn import_into_encrypted_vault() {
    let dir = tempfile::tempdir().unwrap();
    let doc = dir.path().join("Synthetic.vpdoc");
    build_fixture(&doc);
    let before = tree_digest(&doc);
    let mut v = Vault::create_with_kdf(
        dir.path().join("out.vault"),
        "Synthetic",
        "import pw 123",
        KdfParams::insecure_for_tests(),
    )
    .unwrap();
    let s = rvaultwiki_import::import_into_vault(&mut v, &doc).unwrap();
    assert_eq!(s.pages, 9);
    assert_eq!(s.attachments, 5);
    assert_eq!(s.secret_candidates, 2);
    assert!(s.default_page_set);
    assert_eq!(tree_digest(&doc), before, "source .vpdoc must be untouched");

    // default page + links
    let idx = v.default_page_id().unwrap();
    let index = v.page(idx).unwrap();
    assert_eq!(index.display_name, "Index");
    assert_eq!(index.body_md, "Welcome. See **Home Server** and HomeLab.");
    let home = v.page_by_name("homelab").unwrap().clone();
    assert_eq!(home.display_name, "Home Server");
    assert_eq!(home.aliases, vec!["HomeLab", "PVE Box"]);
    assert_eq!(home.categories, vec!["infra"]);
    assert_eq!(home.created_at, 1_600_000_000_000);
    assert_eq!(home.modified_at, 1_700_000_000_000);
    assert!(home.body_md.starts_with(
        "Proxmox box in the cupboard\nroot password: Sup3r!Secret\n![diagram.png](attachment:"
    ));
    assert!(home.body_md.contains("**Attachments:**"));
    assert!(home.body_md.contains("[notes.pdf](attachment:"));
    let atts = v.attachments_for(home.id);
    assert_eq!(atts.len(), 2);
    let png = atts.iter().find(|a| a.filename == "diagram.png").unwrap();
    assert_eq!(png.mime_type, "image/png");
    assert!(home
        .body_md
        .contains(&format!("![diagram.png](attachment:{})", png.id)));
    let links = v.find_links(&v.page(idx).unwrap().body_md, Some(idx));
    assert_eq!(
        links.iter().filter(|l| l.page_id == Some(home.id)).count(),
        2
    );
    assert_eq!(v.backlinks_for(home.id).len(), 1);

    let bundle = v.page_by_name("Bundle Page").unwrap();
    assert!(bundle.body_md.starts_with("Bundle text"));
    assert_eq!(v.attachments_for(bundle.id)[0].mime_type, "image/jpeg");
    let notes = v.page_by_name("plain notes").unwrap();
    assert!(notes.body_md.contains("café ✓"));
    assert_eq!(notes.categories, vec!["projects"]);
    assert!(v
        .page_by_name("Markdown Page")
        .unwrap()
        .body_md
        .contains("| 1 | 2 |"));
    let manual = v.page_by_name("Manual").unwrap();
    assert!(manual.body_md.contains("[Manual.pdf](attachment:"));
    assert_eq!(v.attachments_for(manual.id)[0].mime_type, "application/pdf");
    let alias = v.page_by_name("Alias Page").unwrap();
    assert!(alias.body_md.contains("macOS file alias"));
    assert!(alias.body_md.contains("`/Volumes/Archive/report.txt`"));
    let locked = v.page_by_name("Locked Page").unwrap();
    assert!(locked.body_md.contains("encrypted inside VoodooPad"));
    assert_eq!(v.page_by_name("Empty Page").unwrap().body_md, "");

    // secrets are detected (not auto-extracted) and never searchable
    assert_eq!(v.stats().pages_with_detected_secrets, 2);
    assert!(v.search("Sup3r", 10).is_empty());
    assert_eq!(v.search("cupboard", 10).len(), 1);

    // nothing readable on disk
    let path = v.path().to_path_buf();
    drop(v);
    let raw = std::fs::read(&path).unwrap().to_ascii_lowercase();
    for needle in [
        "proxmox",
        "cupboard",
        "sup3r",
        "homelab",
        "welcome",
        "fakejpg",
        "fakepng",
        "archive/report",
    ] {
        if let Some(i) = raw
            .windows(needle.len())
            .position(|w| w == needle.as_bytes())
        {
            let ctx = String::from_utf8_lossy(&raw[i.saturating_sub(80)..(i + 80).min(raw.len())])
                .into_owned();
            panic!("plaintext {needle} on disk: {ctx:?}");
        }
    }
}

fn fresh_vault_with_starter(dir: &Path) -> Vault {
    let mut v = Vault::create_with_kdf(
        dir.join("starter.vault"),
        "Synthetic",
        "import pw 123",
        KdfParams::insecure_for_tests(),
    )
    .unwrap();
    // What the app does when a new vault is created.
    v.ensure_default_page().unwrap();
    v
}

fn index_pages(v: &Vault) -> Vec<String> {
    v.pages()
        .filter(|p| p.display_name.to_lowercase().starts_with("index"))
        .map(|p| p.display_name.clone())
        .collect()
}

#[test]
fn import_replaces_untouched_starter_index() {
    let dir = tempfile::tempdir().unwrap();
    let doc = dir.path().join("Synthetic.vpdoc");
    build_fixture(&doc);
    let mut v = fresh_vault_with_starter(dir.path());
    let starter = v.default_page_id().unwrap();
    assert!(v
        .page(starter)
        .unwrap()
        .body_md
        .contains("Welcome to your new rVaultWiki vault."));

    let s = rvaultwiki_import::import_into_vault(&mut v, &doc).unwrap();
    assert_eq!(s.removed_starter_page, Some(starter));
    assert!(v.page(starter).is_none());
    assert_eq!(index_pages(&v), vec!["Index"], "exactly one Index page");
    assert_eq!(v.page_count(), 9);
    // the surviving Index is the imported one and is Home
    let home = v.default_page_id().unwrap();
    assert_eq!(
        v.page(home).unwrap().body_md,
        "Welcome. See **Home Server** and HomeLab."
    );
}

#[test]
fn import_keeps_an_edited_starter_index() {
    let dir = tempfile::tempdir().unwrap();
    let doc = dir.path().join("Synthetic.vpdoc");
    build_fixture(&doc);
    let mut v = fresh_vault_with_starter(dir.path());
    let starter = v.default_page_id().unwrap();
    v.update_page_body(starter, "my own notes").unwrap();

    let s = rvaultwiki_import::import_into_vault(&mut v, &doc).unwrap();
    assert_eq!(s.removed_starter_page, None);
    assert!(v.page(starter).is_some());
    assert_eq!(index_pages(&v).len(), 2);
}

#[test]
fn rejects_non_vpdoc() {
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(
        rvaultwiki_import::inspect(dir.path()),
        Err(rvaultwiki_import::ImportError::NotVpdoc)
    ));
}

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_rvaultwiki-import"))
}

#[test]
fn cli_inspect_and_import() {
    let dir = tempfile::tempdir().unwrap();
    let doc = dir.path().join("Synthetic.vpdoc");
    build_fixture(&doc);
    let out = cli()
        .args(["--vpdoc", doc.to_str().unwrap(), "--inspect"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("pages:                         9"), "{text}");
    assert!(text.contains("detected secret candidates:    2"));
    for leak in ["Home Server", "Sup3r", "Index", "Plain Notes"] {
        assert!(!text.contains(leak), "inspect leaked {leak}");
    }
    let vault = dir.path().join("cli.vault");
    let out = cli()
        .args([
            "--vpdoc",
            doc.to_str().unwrap(),
            "--vault",
            vault.to_str().unwrap(),
            "--name",
            "CLI Vault",
            "--json",
        ])
        .env("RVAULTWIKI_VAULT_PASSWORD", "cli import password")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let summary: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(summary["pages"], 9);
    let v = Vault::open(&vault, "cli import password").unwrap();
    assert_eq!(v.meta().vault_name, "CLI Vault");
    assert_eq!(v.page_count(), 9);
    // refuses to overwrite
    let again = cli()
        .args([
            "--vpdoc",
            doc.to_str().unwrap(),
            "--vault",
            vault.to_str().unwrap(),
        ])
        .env("RVAULTWIKI_VAULT_PASSWORD", "cli import password")
        .output()
        .unwrap();
    assert!(!again.status.success());
    // short password refused, nothing left behind
    let v2 = dir.path().join("short.vault");
    let short = cli()
        .args([
            "--vpdoc",
            doc.to_str().unwrap(),
            "--vault",
            v2.to_str().unwrap(),
        ])
        .env("RVAULTWIKI_VAULT_PASSWORD", "short")
        .output()
        .unwrap();
    assert!(!short.status.success());
    assert!(!v2.exists());
}
