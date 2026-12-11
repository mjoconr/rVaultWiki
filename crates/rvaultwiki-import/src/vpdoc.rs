//! Read-only reader for VoodooPad 5 folder packages (`.vpdoc`).
//!
//! ```text
//! Example.vpdoc/
//!   storeinfo.plist          document format info
//!   properties.plist         document properties (defaultPage / defaultUUID…)
//!   tags.plist               optional tag → pages mapping
//!   pages/<0-f>/<uuid>.plist page metadata (displayName, key, uti, aliases…)
//!   pages/<0-f>/<uuid>       page data (or an .rtfd-style directory)
//! ```
//!
//! Everything is read into memory; the source package is never modified and
//! nothing is written to disk.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use plist::Value;

use crate::ImportError;

/// Raw data of one page as found on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageData {
    Bytes(Vec<u8>),
    /// `.rtfd`-style directory: (file name, bytes) for every file inside.
    Directory(Vec<(String, Vec<u8>)>),
    Missing,
}

/// One page's metadata + data.
#[derive(Debug, Clone)]
pub struct VpPage {
    pub uuid: String,
    pub display_name: String,
    pub key: String,
    pub uti: String,
    pub aliases: Vec<String>,
    pub categories: Vec<String>,
    pub created_at: Option<i64>,
    pub modified_at: Option<i64>,
    pub should_highlight_links: bool,
    pub encrypted: bool,
    pub data: PageData,
}

/// A whole document, in memory.
#[derive(Debug, Clone, Default)]
pub struct VpDocument {
    pub pages: Vec<VpPage>,
    /// `defaultUUID` from `properties.plist`, if present.
    pub default_uuid: Option<String>,
    /// `defaultPage` (page name / key) from `properties.plist`, if present.
    pub default_page: Option<String>,
    /// Format version string from `storeinfo.plist`, if present.
    pub format_version: Option<String>,
}

fn read_plist(path: &Path) -> Result<Value, ImportError> {
    plist::Value::from_file(path)
        .map_err(|e| ImportError::Plist(format!("{}: {e}", file_label(path))))
}

/// Last two path components only (never the user's full home path).
fn file_label(path: &Path) -> String {
    let comps: Vec<_> = path.components().rev().take(2).collect();
    comps
        .into_iter()
        .rev()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect::<Vec<_>>()
        .join("/")
}

/// Case-insensitive dictionary lookup trying several key spellings.
fn get<'a>(dict: &'a plist::Dictionary, keys: &[&str]) -> Option<&'a Value> {
    for want in keys {
        for (k, v) in dict {
            if k.eq_ignore_ascii_case(want) {
                return Some(v);
            }
        }
    }
    None
}

fn as_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Integer(i) => Some(i.to_string()),
        Value::Real(r) => Some(r.to_string()),
        Value::Boolean(b) => Some(b.to_string()),
        Value::Uid(u) => Some(u.get().to_string()),
        _ => None,
    }
}

fn as_string_list(v: &Value) -> Vec<String> {
    match v {
        Value::Array(a) => a
            .iter()
            .filter_map(as_string)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        Value::String(s) => s
            .split([',', '\n'])
            .map(|x| x.trim().to_string())
            .filter(|x| !x.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

fn as_bool(v: &Value) -> Option<bool> {
    match v {
        Value::Boolean(b) => Some(*b),
        Value::Integer(i) => i.as_signed().map(|i| i != 0),
        Value::String(s) => Some(matches!(
            s.to_ascii_lowercase().as_str(),
            "yes" | "true" | "1"
        )),
        _ => None,
    }
}

/// Plist date / number → milliseconds since the Unix epoch.
fn as_ms(v: &Value) -> Option<i64> {
    match v {
        Value::Date(d) => {
            let st: std::time::SystemTime = (*d).into();
            match st.duration_since(std::time::UNIX_EPOCH) {
                Ok(dur) => i64::try_from(dur.as_millis()).ok(),
                Err(e) => i64::try_from(e.duration().as_millis()).ok().map(|m| -m),
            }
        }
        // Numbers: seconds since 2001-01-01 (NSDate reference) if small, else
        // seconds / ms since 1970.
        Value::Real(r) => {
            #[allow(clippy::cast_possible_truncation)]
            let secs = *r as i64;
            Some(num_to_ms(secs))
        }
        Value::Integer(i) => i.as_signed().map(num_to_ms),
        _ => None,
    }
}

fn num_to_ms(n: i64) -> i64 {
    const APPLE_EPOCH_OFFSET: i64 = 978_307_200; // 2001-01-01 in Unix seconds
    if n > 100_000_000_000 {
        n // already milliseconds
    } else if n < 900_000_000 {
        (n + APPLE_EPOCH_OFFSET) * 1000
    } else {
        n * 1000
    }
}

/// Read every file inside a directory (non-recursive, hidden files skipped).
fn read_dir_files(dir: &Path) -> Result<Vec<(String, Vec<u8>)>, ImportError> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .collect();
    paths.sort();
    let mut out = Vec::new();
    for p in paths {
        let name = p
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        if name.starts_with('.') || !p.is_file() {
            continue;
        }
        out.push((name, std::fs::read(&p)?));
    }
    Ok(out)
}

fn parse_page(meta_path: &Path) -> Result<VpPage, ImportError> {
    let v = read_plist(meta_path)?;
    let dict = v.as_dictionary().ok_or_else(|| {
        ImportError::Plist(format!("{}: not a dictionary", file_label(meta_path)))
    })?;
    let stem = meta_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string();
    let uuid = get(dict, &["uuid", "UUID"])
        .and_then(as_string)
        .unwrap_or_else(|| stem.clone());
    let key = get(dict, &["key"]).and_then(as_string).unwrap_or_default();
    let display_name = get(dict, &["displayName", "name", "title"])
        .and_then(as_string)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            if key.is_empty() {
                "Untitled".into()
            } else {
                key.clone()
            }
        });
    let uti = get(dict, &["uti", "UTI", "type", "pageType"])
        .and_then(as_string)
        .unwrap_or_else(|| "public.utf8-plain-text".into());
    let data_path = meta_path.with_extension("");
    let data = if data_path.is_dir() {
        PageData::Directory(read_dir_files(&data_path)?)
    } else if data_path.is_file() {
        PageData::Bytes(std::fs::read(&data_path)?)
    } else {
        PageData::Missing
    };
    Ok(VpPage {
        uuid,
        display_name: display_name.trim().to_string(),
        key,
        uti,
        aliases: get(dict, &["aliases", "alias"])
            .map(as_string_list)
            .unwrap_or_default(),
        categories: get(dict, &["categories", "tags", "category"])
            .map(as_string_list)
            .unwrap_or_default(),
        created_at: get(dict, &["createdDate", "creationDate", "created"]).and_then(as_ms),
        modified_at: get(
            dict,
            &[
                "modifiedDate",
                "modificationDate",
                "lastModified",
                "modified",
            ],
        )
        .and_then(as_ms),
        should_highlight_links: get(dict, &["shouldHighlightLinks", "highlightLinks"])
            .and_then(as_bool)
            .unwrap_or(true),
        encrypted: get(dict, &["encrypted", "isEncrypted"])
            .and_then(as_bool)
            .unwrap_or(false),
        data,
    })
}

/// `true` if `path` looks like a VoodooPad 5 package.
pub fn looks_like_vpdoc(path: &Path) -> bool {
    path.is_dir() && (path.join("storeinfo.plist").is_file() || path.join("pages").is_dir())
}

/// Read a whole `.vpdoc` package into memory (read-only).
pub fn read_vpdoc(path: &Path) -> Result<VpDocument, ImportError> {
    if !looks_like_vpdoc(path) {
        return Err(ImportError::NotVpdoc);
    }
    let mut doc = VpDocument::default();
    if let Ok(Value::Dictionary(d)) = read_plist(&path.join("storeinfo.plist")) {
        doc.format_version = get(
            &d,
            &[
                "VoodooPadBundleVersion",
                "bundleVersion",
                "version",
                "formatVersion",
            ],
        )
        .and_then(as_string);
    }
    let props = path.join("properties.plist");
    if props.is_file() {
        if let Ok(Value::Dictionary(d)) = read_plist(&props) {
            doc.default_uuid = get(&d, &["defaultUUID", "defaultPageUUID"]).and_then(as_string);
            doc.default_page =
                get(&d, &["defaultPage", "defaultPageName", "defaultPageKey"]).and_then(as_string);
        }
    }
    let pages_dir = path.join("pages");
    let mut metas: Vec<PathBuf> = Vec::new();
    if pages_dir.is_dir() {
        let mut stack = vec![pages_dir];
        while let Some(dir) = stack.pop() {
            for e in std::fs::read_dir(&dir)?.filter_map(|e| e.ok()) {
                let p = e.path();
                let is_plist = p.extension().and_then(|x| x.to_str()) == Some("plist");
                if p.is_dir() && !p.with_extension("plist").is_file() {
                    stack.push(p);
                } else if is_plist && p.is_file() {
                    metas.push(p);
                }
            }
        }
    }
    metas.sort();
    for m in metas {
        doc.pages.push(parse_page(&m)?);
    }
    // tags.plist: either {tag: [page uuid | key | name…]} or {page uuid: [tags…]}.
    let tags = path.join("tags.plist");
    if tags.is_file() {
        if let Ok(Value::Dictionary(d)) = read_plist(&tags) {
            apply_tags(&mut doc.pages, &d);
        }
    }
    Ok(doc)
}

fn apply_tags(pages: &mut [VpPage], d: &plist::Dictionary) {
    let mut by_ref: BTreeMap<String, usize> = BTreeMap::new();
    for (i, p) in pages.iter().enumerate() {
        by_ref.entry(p.uuid.to_lowercase()).or_insert(i);
        by_ref.entry(p.key.to_lowercase()).or_insert(i);
        by_ref.entry(p.display_name.to_lowercase()).or_insert(i);
    }
    for (k, v) in d {
        let list = as_string_list(v);
        if let Some(&i) = by_ref.get(&k.to_lowercase()) {
            for t in list {
                if !pages[i].categories.contains(&t) {
                    pages[i].categories.push(t);
                }
            }
        } else {
            for r in list {
                if let Some(&i) = by_ref.get(&r.to_lowercase()) {
                    if !pages[i].categories.contains(k) {
                        pages[i].categories.push(k.clone());
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_to_ms() {
        assert_eq!(num_to_ms(0), 978_307_200_000);
        assert_eq!(num_to_ms(1_700_000_000), 1_700_000_000_000);
        assert_eq!(num_to_ms(1_700_000_000_000), 1_700_000_000_000);
    }

    #[test]
    fn labels_hide_full_paths() {
        assert_eq!(
            file_label(Path::new("/home/someone/docs/x.vpdoc/pages/a/b.plist")),
            "a/b.plist"
        );
    }
}
