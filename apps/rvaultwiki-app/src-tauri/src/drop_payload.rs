//! Works out what a drop that carries no file paths should attach.
//!
//! Finder drags put file paths on the drag pasteboard, and the existing
//! desktop drop event delivers those. Other sources don't: the macOS
//! screenshot thumbnail, Photos, Mail and Messages hand over *file promises*
//! (a file written only once it is dropped), and browsers hand over image
//! data or the image's web address. The macOS side saves whatever it finds
//! into a temporary folder and passes the paths on like a Finder drop.
//!
//! The decisions that don't need AppKit live here so they can be tested on
//! every platform.

/// Image pasteboard types, best first, with the file extension to save as.
pub const IMAGE_TYPES: &[(&str, &str)] = &[
    ("public.png", "png"),
    ("public.jpeg", "jpg"),
    ("org.webmproject.webp", "webp"),
    ("com.compuserve.gif", "gif"),
    ("public.heic", "heic"),
    ("public.heif", "heif"),
    ("public.tiff", "tiff"),
    ("com.microsoft.bmp", "bmp"),
];

/// Picks the best image type present on the pasteboard.
pub fn best_image_type<'a>(
    types: impl IntoIterator<Item = &'a str>,
) -> Option<(&'static str, &'static str)> {
    let present: Vec<&str> = types.into_iter().collect();
    IMAGE_TYPES
        .iter()
        .copied()
        .find(|(t, _)| present.contains(t))
}

/// File extension for an image MIME type, if it is one we store as a picture.
pub fn extension_for_mime(mime: &str) -> Option<&'static str> {
    let m = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    Some(match m.as_str() {
        "image/png" | "image/x-png" => "png",
        "image/jpeg" | "image/jpg" | "image/pjpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/heic" | "image/heic-sequence" => "heic",
        "image/heif" | "image/heif-sequence" => "heif",
        "image/tiff" => "tiff",
        "image/bmp" | "image/x-bmp" | "image/x-ms-bmp" => "bmp",
        "image/svg+xml" => "svg",
        "image/avif" => "avif",
        _ => return None,
    })
}

/// Sniffs the image type from the first bytes, for downloads without a
/// useful MIME type.
pub fn sniff_extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("jpg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        Some("tiff")
    } else if bytes.starts_with(b"BM") {
        Some("bmp")
    } else if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        match &bytes[8..12] {
            b"heic" | b"heix" | b"hevc" | b"hevx" | b"heim" | b"heis" | b"mif1" => Some("heic"),
            b"avif" | b"avis" => Some("avif"),
            _ => None,
        }
    } else {
        let head = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]);
        let head = head.trim_start();
        if head.starts_with("<svg") || (head.starts_with("<?xml") && head.contains("<svg")) {
            Some("svg")
        } else {
            None
        }
    }
}

/// Keeps a file name safe to use inside the temporary folder.
pub fn safe_file_name(name: &str, fallback: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control() && *c != ':')
        .collect::<String>()
        .trim()
        .trim_matches('.')
        .to_string();
    if cleaned.is_empty() {
        fallback.to_string()
    } else {
        cleaned.chars().take(120).collect()
    }
}

/// A file name for a picture that only has a type, e.g. "Dropped image.png".
pub fn default_image_name(ext: &str) -> String {
    format!("Dropped image.{ext}")
}

fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = std::str::from_utf8(&b[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok());
            if let Some(v) = hex {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// Decodes a `data:` URL holding an image. Returns (extension, bytes).
pub fn decode_data_url(url: &str) -> Option<(&'static str, Vec<u8>)> {
    let rest = url.strip_prefix("data:")?;
    let (meta, payload) = rest.split_once(',')?;
    let mut parts = meta.split(';');
    let mime = parts.next().unwrap_or("");
    let ext = extension_for_mime(mime)?;
    let base64 = parts.any(|p| p.eq_ignore_ascii_case("base64"));
    let bytes = if base64 {
        use base64::Engine as _;
        let compact: String = payload.chars().filter(|c| !c.is_whitespace()).collect();
        let compact = String::from_utf8(percent_decode(&compact)).ok()?;
        let compact = compact.trim_end_matches('=');
        base64::engine::general_purpose::STANDARD_NO_PAD
            .decode(compact.as_bytes())
            .ok()?
    } else {
        percent_decode(payload)
    };
    if bytes.is_empty() {
        return None;
    }
    Some((sniff_extension(&bytes).unwrap_or(ext), bytes))
}

/// The addresses listed in a `text/uri-list` payload (comments skipped).
pub fn uri_list(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_string)
        .collect()
}

fn attr_decode(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

/// The `src` of the first `<img>` in an HTML fragment.
pub fn html_image_src(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find("<img") {
        let start = from + i;
        let tag_end = lower[start..]
            .find('>')
            .map(|e| start + e)
            .unwrap_or(lower.len());
        let tag = &html[start..tag_end];
        let tag_lower = &lower[start..tag_end];
        let mut search = 4;
        while let Some(j) = tag_lower[search..].find("src") {
            let at = search + j;
            let before_ok = tag_lower[..at]
                .chars()
                .last()
                .map(|c| c.is_whitespace())
                .unwrap_or(false);
            let rest = tag[at + 3..].trim_start();
            if before_ok && rest.starts_with('=') {
                let value = rest[1..].trim_start();
                let src = if let Some(v) = value.strip_prefix('"') {
                    v.split('"').next().unwrap_or("")
                } else if let Some(v) = value.strip_prefix('\'') {
                    v.split('\'').next().unwrap_or("")
                } else {
                    value
                        .split(|c: char| c.is_whitespace() || c == '>')
                        .next()
                        .unwrap_or("")
                };
                let src = attr_decode(src.trim());
                if !src.is_empty() {
                    return Some(src);
                }
            }
            search = at + 3;
        }
        from = tag_end.max(start + 4);
    }
    None
}

/// A web address from dragged text, if the whole text is one http(s) or data URL.
pub fn text_as_url(text: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() || t.lines().count() != 1 || t.contains(char::is_whitespace) {
        return None;
    }
    let lower = t.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("data:image/")
    {
        Some(t.to_string())
    } else {
        None
    }
}

/// Picks the image address from what a browser put on the drag pasteboard.
/// `uri_list_text` is `text/uri-list`, `url` is `public.url`, `html` is the
/// HTML fragment and `text` is plain text.
pub fn pick_image_url(
    uri_list_text: Option<&str>,
    url: Option<&str>,
    html: Option<&str>,
    text: Option<&str>,
) -> Option<String> {
    // The HTML <img src> names the picture itself; a dragged image link can
    // list the link target in the URL instead.
    if let Some(src) = html.and_then(html_image_src) {
        let l = src.to_ascii_lowercase();
        if l.starts_with("http://") || l.starts_with("https://") || l.starts_with("data:image/") {
            return Some(src);
        }
    }
    if let Some(u) = uri_list_text.and_then(|t| uri_list(t).into_iter().next()) {
        if text_as_url(&u).is_some() {
            return Some(u);
        }
    }
    if let Some(u) = url.and_then(text_as_url) {
        return Some(u);
    }
    text.and_then(text_as_url)
}

/// A file name for a downloaded picture, from the address and the type.
pub fn download_file_name(url: &str, ext: &str) -> String {
    if url.starts_with("data:") {
        return default_image_name(ext);
    }
    let path = url.split(['?', '#']).next().unwrap_or("");
    let last = path.rsplit('/').next().unwrap_or("");
    let decoded = String::from_utf8_lossy(&percent_decode(last)).into_owned();
    let name = safe_file_name(&decoded, "");
    let has_ext = name
        .rsplit_once('.')
        .map(|(_, e)| !e.is_empty() && e.len() <= 5 && e.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or(false);
    if name.is_empty() || !has_ext {
        default_image_name(ext)
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_png_over_tiff() {
        assert_eq!(
            best_image_type(["public.tiff", "public.png"]),
            Some(("public.png", "png"))
        );
        assert_eq!(
            best_image_type(["public.tiff"]),
            Some(("public.tiff", "tiff"))
        );
        assert_eq!(best_image_type(["public.utf8-plain-text"]), None);
    }

    #[test]
    fn decodes_base64_data_urls() {
        let (ext, bytes) = decode_data_url("data:image/png;base64,iVBORw0KGgo=").unwrap();
        assert_eq!(ext, "png");
        assert_eq!(&bytes[..4], b"\x89PNG");
        assert!(decode_data_url("data:text/plain,hello").is_none());
    }

    #[test]
    fn reads_img_src_from_html() {
        assert_eq!(
            html_image_src(
                r#"<a href="https://example.com/page"><img alt="x" src="https://example.com/a%20b.png?w=1&amp;h=2"></a>"#
            ),
            Some("https://example.com/a%20b.png?w=1&h=2".into())
        );
        assert_eq!(
            html_image_src("<img srcset='a.png 1x' src=b.jpg>"),
            Some("b.jpg".into())
        );
        assert_eq!(html_image_src("<p>no image</p>"), None);
    }

    #[test]
    fn picks_the_picture_address() {
        assert_eq!(
            pick_image_url(
                Some("#comment\r\nhttps://example.com/link\r\n"),
                None,
                Some(r#"<img src="https://example.com/pic.jpg">"#),
                None
            ),
            Some("https://example.com/pic.jpg".into())
        );
        assert_eq!(
            pick_image_url(Some("https://example.com/pic.jpg"), None, None, None),
            Some("https://example.com/pic.jpg".into())
        );
        assert_eq!(
            pick_image_url(None, None, None, Some("just some text")),
            None
        );
        assert_eq!(
            pick_image_url(None, Some("ftp://example.com/a.png"), None, None),
            None
        );
    }

    #[test]
    fn names_downloads() {
        assert_eq!(
            download_file_name("https://example.com/photos/cat%20pic.jpg?size=2", "jpg"),
            "cat pic.jpg"
        );
        assert_eq!(
            download_file_name("https://example.com/", "png"),
            "Dropped image.png"
        );
        assert_eq!(safe_file_name("../../etc/passwd", "x"), "passwd");
        assert_eq!(safe_file_name("", "fallback.png"), "fallback.png");
    }

    #[test]
    fn sniffs_image_bytes() {
        assert_eq!(sniff_extension(b"\xff\xd8\xff\xe0"), Some("jpg"));
        assert_eq!(sniff_extension(b"RIFF\0\0\0\0WEBPVP8 "), Some("webp"));
        assert_eq!(sniff_extension(b"<html>"), None);
    }
}
