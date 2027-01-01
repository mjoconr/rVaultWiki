//! Collects the files a drop left in its temporary folder.
//!
//! A file promise (Photos, the screenshot thumbnail, Mail, Messages) writes
//! its file into the folder the receiver names, but the URL handed to the
//! completion handler is not always the file itself: some sources write into
//! a subfolder, and the handler can report the folder. So after the promises
//! finish, the whole drop folder is scanned instead of trusting one path.

use std::path::{Path, PathBuf};

use crate::drop_payload as dp;

/// Regular files inside `dir`, including files in subfolders (depth limited).
/// Hidden files and folders (names starting with `.`) are skipped.
pub fn files_in_drop_dir(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    collect(dir, 0, &mut out);
    out.sort();
    out
}

fn collect(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 4 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut items: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    items.sort();
    for path in items {
        let hidden = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.starts_with('.'))
            .unwrap_or(false);
        if hidden {
            continue;
        }
        // Follow the entry itself, not symlinks to folders.
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            collect(&path, depth + 1, out);
        } else if meta.is_file() && meta.len() > 0 {
            out.push(path);
        }
    }
}

/// If a dropped file has no extension, or one that doesn't match its bytes,
/// give it the extension of the image type its bytes show, so the page treats
/// it as a picture. Returns the path to attach.
pub fn fix_image_extension(path: &Path) -> PathBuf {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    let known = ext
        .as_deref()
        .map(|e| {
            matches!(
                e,
                "png"
                    | "jpg"
                    | "jpeg"
                    | "gif"
                    | "webp"
                    | "bmp"
                    | "heic"
                    | "heif"
                    | "tif"
                    | "tiff"
                    | "avif"
                    | "svg"
                    | "mp4"
                    | "mov"
                    | "m4v"
                    | "pdf"
            )
        })
        .unwrap_or(false);
    if known {
        return path.to_path_buf();
    }
    let Ok(mut f) = std::fs::File::open(path) else {
        return path.to_path_buf();
    };
    use std::io::Read as _;
    let mut head = [0u8; 512];
    let n = f.read(&mut head).unwrap_or(0);
    let Some(sniffed) = dp::sniff_extension(&head[..n]) else {
        return path.to_path_buf();
    };
    let new_path = path.with_file_name(format!("{name}.{sniffed}"));
    if std::fs::rename(path, &new_path).is_ok() {
        new_path
    } else {
        path.to_path_buf()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("rvw-drop-collect-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn finds_files_in_subfolders() {
        let d = temp("nested");
        std::fs::create_dir_all(d.join("export")).unwrap();
        std::fs::write(d.join("export/IMG_0001.HEIC"), b"\0\0\0\x18ftypheic").unwrap();
        std::fs::write(d.join(".hidden"), b"x").unwrap();
        std::fs::write(d.join("empty.png"), b"").unwrap();
        let files = files_in_drop_dir(&d);
        assert_eq!(files, vec![d.join("export/IMG_0001.HEIC")]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn adds_extension_from_bytes() {
        let d = temp("noext");
        let p = d.join("photo");
        std::fs::write(&p, b"\xff\xd8\xff\xe0rest").unwrap();
        assert_eq!(fix_image_extension(&p), d.join("photo.jpg"));
        let q = d.join("keep.heic");
        std::fs::write(&q, b"\0\0\0\x18ftypheic").unwrap();
        assert_eq!(fix_image_extension(&q), q);
        let _ = std::fs::remove_dir_all(&d);
    }
}
