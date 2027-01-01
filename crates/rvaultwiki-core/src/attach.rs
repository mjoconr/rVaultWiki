//! Preparing photos and files for page attachments, shared by the CLI
//! (page attach) and the MCP server (page_attach).
//!
//! Pictures are shrunk the same way the app shrinks them: at most 2560 px on
//! the long edge, re-encoded as JPEG or PNG, aiming for under 2 MB.

use std::path::Path;

use crate::model::MAX_ATTACHMENT_BYTES;

const IMAGE_MAX_EDGE: u32 = 2560;
const IMAGE_TARGET_BYTES: usize = 2 * 1024 * 1024;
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

/// Largest picture source accepted before shrinking.
pub const MAX_IMAGE_SOURCE_BYTES: u64 = 200 * 1024 * 1024;

/// Why a file can't be attached. hint suggests what to do instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachError {
    pub message: String,
    pub hint: Option<String>,
}

impl AttachError {
    fn msg(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            hint: None,
        }
    }

    fn with_hint(message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            hint: Some(hint.into()),
        }
    }
}

impl std::fmt::Display for AttachError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for AttachError {}

#[derive(Debug, Clone)]
pub struct PreparedAttachment {
    pub filename: String,
    pub mime: String,
    pub data: Vec<u8>,
    pub original_size: usize,
    pub shrunk: bool,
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

pub fn prepare_attachment_file(path: &Path) -> Result<PreparedAttachment, AttachError> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("attachment")
        .to_string();
    let meta = std::fs::metadata(path)
        .map_err(|e| AttachError::msg(format!("Could not read {}: {e}", path.display())))?;
    if !meta.is_file() {
        return Err(AttachError::msg(format!(
            "{} is not a file.",
            path.display()
        )));
    }
    let ext = ext_of(&name);
    let size = meta.len();
    if is_video(&ext) && size > MAX_ATTACHMENT_BYTES as u64 {
        return Err(AttachError::with_hint(
            format!(
                "\"{name}\" is {}. Videos over 20 MB are not stored in the vault.",
                human_mb(size)
            ),
            "Add the video to the page as a link instead, e.g. [Video](https://example.com/video).",
        ));
    }
    if is_picture(&ext) {
        if size > MAX_IMAGE_SOURCE_BYTES {
            return Err(AttachError::msg(format!(
                "\"{name}\" is {}. Pictures larger than 200 MB can't be added.",
                human_mb(size)
            )));
        }
        let data = std::fs::read(path).map_err(|e| AttachError::msg(e.to_string()))?;
        let p = shrink_picture(name, data);
        if p.data.len() > MAX_ATTACHMENT_BYTES {
            return Err(AttachError::msg(format!(
                "\"{}\" is still larger than 20 MB after shrinking.",
                p.filename
            )));
        }
        return Ok(p);
    }
    if size > MAX_ATTACHMENT_BYTES as u64 {
        return Err(AttachError::msg(format!(
            "\"{name}\" is {}. Files larger than 20 MB can't be stored in the vault.",
            human_mb(size)
        )));
    }
    let data = std::fs::read(path).map_err(|e| AttachError::msg(e.to_string()))?;
    let mime = mime_for(&name);
    Ok(PreparedAttachment {
        filename: name,
        mime,
        data,
        original_size: size as usize,
        shrunk: false,
    })
}

/// Same checks and shrinking as prepare_attachment_file, for a file that
/// arrived as bytes (for example base64 data sent to the MCP server).
/// name is the file name; only its last path component is used.
pub fn prepare_attachment_bytes(
    name: &str,
    data: Vec<u8>,
) -> Result<PreparedAttachment, AttachError> {
    let name = Path::new(name)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("attachment")
        .to_string();
    let ext = ext_of(&name);
    let size = data.len() as u64;
    if is_video(&ext) && size > MAX_ATTACHMENT_BYTES as u64 {
        return Err(AttachError::with_hint(
            format!(
                "\"{name}\" is {}. Videos over 20 MB are not stored in the vault.",
                human_mb(size)
            ),
            "Add the video to the page as a link instead, e.g. [Video](https://example.com/video).",
        ));
    }
    if is_picture(&ext) {
        if size > MAX_IMAGE_SOURCE_BYTES {
            return Err(AttachError::msg(format!(
                "\"{name}\" is {}. Pictures larger than 200 MB can't be added.",
                human_mb(size)
            )));
        }
        let p = shrink_picture(name, data);
        if p.data.len() > MAX_ATTACHMENT_BYTES {
            return Err(AttachError::msg(format!(
                "\"{}\" is still larger than 20 MB after shrinking.",
                p.filename
            )));
        }
        return Ok(p);
    }
    if size > MAX_ATTACHMENT_BYTES as u64 {
        return Err(AttachError::msg(format!(
            "\"{name}\" is {}. Files larger than 20 MB can't be stored in the vault.",
            human_mb(size)
        )));
    }
    let mime = mime_for(&name);
    Ok(PreparedAttachment {
        filename: name,
        mime,
        original_size: size as usize,
        data,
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
fn shrink_picture(name: String, data: Vec<u8>) -> PreparedAttachment {
    let original_size = data.len();
    let mime = mime_for(&name);
    let keep = |data: Vec<u8>| PreparedAttachment {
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
            PreparedAttachment {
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
