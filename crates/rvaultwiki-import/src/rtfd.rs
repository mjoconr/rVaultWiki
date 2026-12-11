//! RTFD (rich text with attachments) readers.
//!
//! VoodooPad stores `com.apple.rtfd` pages in one of three shapes:
//!
//! 1. **Flat serialized RTFD** — the NeXT/Cocoa "serialized file wrapper"
//!    stream (`NSAttributedString -RTFDFromRange:`), starting with
//!    `rtfd\0\0\0\0`. Layout (little-endian `u32`s):
//!    `"rtfd"`, version (`0`), entry count *n*, *n* name lengths, *n* names,
//!    *n* data lengths, *n* data blobs. One entry is `TXT.rtf`; the others
//!    are attachments (images, PDFs…). An interleaved variant
//!    (name length, name, data length, data per entry) and big-endian
//!    lengths are accepted too, and as a last resort the embedded
//!    `{\rtf … }` text is located directly so text is never lost.
//! 2. **Plain RTF** — the data simply starts with `{\rtf`.
//! 3. **RTFD directory bundle** — a folder containing `TXT.rtf` plus
//!    sibling attachment files.

use std::path::Path;

/// Which on-disk shape an RTFD page used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize)]
pub enum RtfdVariant {
    FlatSerialized,
    PlainRtf,
    Directory,
    /// Flat stream whose wrapper table could not be parsed; the RTF text was
    /// recovered by scanning for `{\rtf`.
    Recovered,
}

/// The pieces of an RTFD document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RtfdContents {
    pub variant: RtfdVariant,
    /// Raw `TXT.rtf` bytes.
    pub rtf: Vec<u8>,
    /// Attachments: (file name, bytes).
    pub files: Vec<(String, Vec<u8>)>,
}

/// Magic at the start of a flat serialized RTFD stream.
pub const FLAT_MAGIC: &[u8; 8] = b"rtfd\0\0\0\0";

const MAX_ENTRIES: usize = 10_000;

fn read_u32(b: &[u8], pos: usize, big_endian: bool) -> Option<usize> {
    let bytes: [u8; 4] = b.get(pos..pos + 4)?.try_into().ok()?;
    let v = if big_endian {
        u32::from_be_bytes(bytes)
    } else {
        u32::from_le_bytes(bytes)
    };
    usize::try_from(v).ok()
}

fn clean_name(raw: &[u8]) -> Option<String> {
    let trimmed: &[u8] = match raw.iter().position(|&c| c == 0) {
        Some(i) => &raw[..i],
        None => raw,
    };
    let s = std::str::from_utf8(trimmed).ok()?;
    if s.chars().any(|c| c.is_control()) {
        return None;
    }
    Some(s.to_string())
}

/// Grouped layout: count, name lengths…, names…, data lengths…, data….
fn parse_grouped(b: &[u8], be: bool) -> Option<Vec<(String, Vec<u8>)>> {
    let n = read_u32(b, 8, be)?;
    if n == 0 || n > MAX_ENTRIES {
        return None;
    }
    let mut pos = 12;
    let mut name_lens = Vec::with_capacity(n);
    for _ in 0..n {
        name_lens.push(read_u32(b, pos, be)?);
        pos += 4;
    }
    let mut names = Vec::with_capacity(n);
    for len in name_lens {
        let end = pos.checked_add(len)?;
        names.push(clean_name(b.get(pos..end)?)?);
        pos = end;
    }
    let mut data_lens = Vec::with_capacity(n);
    for _ in 0..n {
        data_lens.push(read_u32(b, pos, be)?);
        pos += 4;
    }
    let mut out = Vec::with_capacity(n);
    for (name, len) in names.into_iter().zip(data_lens) {
        let end = pos.checked_add(len)?;
        out.push((name, b.get(pos..end)?.to_vec()));
        pos = end;
    }
    (pos == b.len()).then_some(out)
}

/// Interleaved layout: count, then (name len, name, data len, data) per entry.
fn parse_interleaved(b: &[u8], be: bool) -> Option<Vec<(String, Vec<u8>)>> {
    let n = read_u32(b, 8, be)?;
    if n == 0 || n > MAX_ENTRIES {
        return None;
    }
    let mut pos = 12;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let nl = read_u32(b, pos, be)?;
        pos += 4;
        let end = pos.checked_add(nl)?;
        let name = clean_name(b.get(pos..end)?)?;
        pos = end;
        let dl = read_u32(b, pos, be)?;
        pos += 4;
        let end = pos.checked_add(dl)?;
        out.push((name, b.get(pos..end)?.to_vec()));
        pos = end;
    }
    (pos == b.len()).then_some(out)
}

/// Locate a balanced `{\rtf … }` block inside arbitrary bytes.
pub fn find_embedded_rtf(b: &[u8]) -> Option<Vec<u8>> {
    let start = b.windows(5).position(|w| w == b"{\\rtf")?;
    let mut depth = 0usize;
    let mut i = start;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1, // skip escaped char (incl. \{ and \})
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(b[start..=i].to_vec());
                }
            }
            _ => {}
        }
        i += 1;
    }
    Some(b[start..].to_vec())
}

fn is_text_entry(name: &str) -> bool {
    name.eq_ignore_ascii_case("TXT.rtf")
}

fn is_metadata_entry(name: &str) -> bool {
    name.is_empty()
        || name == "."
        || name == ".."
        || name.starts_with("__@")
        || name.starts_with("._")
}

fn split_entries(variant: RtfdVariant, entries: Vec<(String, Vec<u8>)>) -> Option<RtfdContents> {
    let mut rtf = None;
    let mut files = Vec::new();
    for (name, data) in entries {
        if is_text_entry(&name) && rtf.is_none() {
            rtf = Some(data);
        } else if !is_metadata_entry(&name) {
            files.push((name, data));
        }
    }
    let rtf = rtf.or_else(|| {
        // Some writers name the text entry differently: take the first RTF blob.
        let i = files.iter().position(|(_, d)| d.starts_with(b"{\\rtf"))?;
        Some(files.remove(i).1)
    })?;
    Some(RtfdContents {
        variant,
        rtf,
        files,
    })
}

/// Parse a flat serialized RTFD stream (`rtfd\0\0\0\0…`).
pub fn parse_flat_rtfd(b: &[u8]) -> Option<RtfdContents> {
    if !b.starts_with(&FLAT_MAGIC[..4]) {
        return None;
    }
    for be in [false, true] {
        for parsed in [parse_grouped(b, be), parse_interleaved(b, be)] {
            if let Some(c) = parsed.and_then(|e| split_entries(RtfdVariant::FlatSerialized, e)) {
                return Some(c);
            }
        }
    }
    find_embedded_rtf(b).map(|rtf| RtfdContents {
        variant: RtfdVariant::Recovered,
        rtf,
        files: Vec::new(),
    })
}

/// Parse the bytes of a `com.apple.rtfd` page stored as a single file
/// (flat serialized RTFD or plain RTF).
pub fn parse_rtfd_bytes(b: &[u8]) -> Option<RtfdContents> {
    if b.starts_with(&FLAT_MAGIC[..4]) {
        return parse_flat_rtfd(b);
    }
    let trimmed_start = b.iter().position(|c| !c.is_ascii_whitespace()).unwrap_or(0);
    if b[trimmed_start..].starts_with(b"{\\rtf") {
        return Some(RtfdContents {
            variant: RtfdVariant::PlainRtf,
            rtf: b[trimmed_start..].to_vec(),
            files: Vec::new(),
        });
    }
    find_embedded_rtf(b).map(|rtf| RtfdContents {
        variant: RtfdVariant::Recovered,
        rtf,
        files: Vec::new(),
    })
}

/// Read an `.rtfd` directory bundle (`TXT.rtf` + sibling attachments).
/// Read-only: nothing is ever written back.
pub fn read_rtfd_dir(dir: &Path) -> std::io::Result<Option<RtfdContents>> {
    let mut entries = Vec::new();
    let mut paths: Vec<_> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .collect();
    paths.sort();
    for p in paths {
        if !p.is_file() {
            continue;
        }
        let name = p
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        if name.starts_with('.') {
            continue;
        }
        entries.push((name, std::fs::read(&p)?));
    }
    Ok(split_entries(RtfdVariant::Directory, entries))
}

/// Build a flat serialized RTFD stream (grouped layout). Used by tests and
/// for producing synthetic fixtures.
pub fn build_flat_rtfd(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let len32 = |n: usize| u32::try_from(n).unwrap_or(u32::MAX).to_le_bytes();
    let mut out = FLAT_MAGIC.to_vec();
    out.extend_from_slice(&len32(entries.len()));
    for (name, _) in entries {
        out.extend_from_slice(&len32(name.len() + 1));
    }
    for (name, _) in entries {
        out.extend_from_slice(name.as_bytes());
        out.push(0);
    }
    for (_, data) in entries {
        out.extend_from_slice(&len32(data.len()));
    }
    for (_, data) in entries {
        out.extend_from_slice(data);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const RTF: &[u8] = b"{\\rtf1\\ansi hello \\{x\\}}";

    #[test]
    fn flat_grouped_round_trip() {
        let flat = build_flat_rtfd(&[
            (".", b"__@UTF8PlistEncoded@__<plist/>"),
            ("TXT.rtf", RTF),
            ("image.png", b"\x89PNG fake"),
        ]);
        assert!(flat.starts_with(FLAT_MAGIC));
        let c = parse_rtfd_bytes(&flat).unwrap();
        assert_eq!(c.variant, RtfdVariant::FlatSerialized);
        assert_eq!(c.rtf, RTF);
        assert_eq!(
            c.files,
            vec![("image.png".to_string(), b"\x89PNG fake".to_vec())]
        );
    }

    #[test]
    fn flat_interleaved_and_big_endian() {
        let mut b = FLAT_MAGIC.to_vec();
        b.extend_from_slice(&1u32.to_be_bytes());
        b.extend_from_slice(&7u32.to_be_bytes());
        b.extend_from_slice(b"TXT.rtf");
        b.extend_from_slice(&u32::try_from(RTF.len()).unwrap().to_be_bytes());
        b.extend_from_slice(RTF);
        let c = parse_flat_rtfd(&b).unwrap();
        assert_eq!(c.variant, RtfdVariant::FlatSerialized);
        assert_eq!(c.rtf, RTF);
    }

    #[test]
    fn corrupt_flat_stream_recovers_text() {
        let mut b = FLAT_MAGIC.to_vec();
        b.extend_from_slice(&[0xff, 0xff, 0xff, 0x7f, 1, 2, 3]);
        b.extend_from_slice(RTF);
        b.extend_from_slice(b"trailing junk");
        let c = parse_rtfd_bytes(&b).unwrap();
        assert_eq!(c.variant, RtfdVariant::Recovered);
        assert_eq!(c.rtf, RTF);
        assert!(parse_rtfd_bytes(b"rtfd\0\0\0\0 nothing here").is_none());
    }

    #[test]
    fn plain_rtf_and_directory() {
        let c = parse_rtfd_bytes(b"  {\\rtf1 hi}").unwrap();
        assert_eq!(c.variant, RtfdVariant::PlainRtf);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("TXT.rtf"), RTF).unwrap();
        std::fs::write(dir.path().join("pic.jpg"), b"jpg").unwrap();
        std::fs::write(dir.path().join(".DS_Store"), b"x").unwrap();
        let c = read_rtfd_dir(dir.path()).unwrap().unwrap();
        assert_eq!(c.variant, RtfdVariant::Directory);
        assert_eq!(c.files.len(), 1);
        assert_eq!(c.files[0].0, "pic.jpg");
    }

    #[test]
    fn embedded_rtf_braces_are_balanced() {
        let b = b"xx{\\rtf1 a {b} \\} c}yy";
        assert_eq!(find_embedded_rtf(b).unwrap(), b"{\\rtf1 a {b} \\} c}");
    }
}
