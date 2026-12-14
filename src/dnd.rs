use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

use crate::model::DropAction;

pub fn classify_dropped_path(path: &Path, active_doc_dir: Option<&Path>) -> DropAction {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(err) => {
            return DropAction::Unsupported {
                path: path.to_path_buf(),
                reason: format!("Cannot access file: {err}"),
            };
        }
    };

    if meta.is_dir() {
        return DropAction::Unsupported {
            path: path.to_path_buf(),
            reason: "Directories cannot be opened directly".to_owned(),
        };
    }

    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(err) => {
            return DropAction::Unsupported {
                path: path.to_path_buf(),
                reason: format!("Cannot read file: {err}"),
            };
        }
    };

    if is_image_ext(path) {
        let markdown = format_relative_image_markdown(path, active_doc_dir);
        return DropAction::InsertImage {
            path: path.to_path_buf(),
            markdown,
        };
    }

    if is_markdown_or_text_ext(path) {
        return DropAction::OpenMarkdown(path.to_path_buf());
    }

    // Probe up to 4096 bytes: text in any encoding MyMD reads (UTF-8, UTF-16, legacy code
    // pages) opens; NUL-laden or control-heavy data is treated as binary.
    let mut buf = [0u8; 4096];
    let mut total_read = 0usize;
    while total_read < buf.len() {
        match file.read(&mut buf[total_read..]) {
            Ok(0) => break,
            Ok(n) => total_read += n,
            Err(err) => {
                return DropAction::Unsupported {
                    path: path.to_path_buf(),
                    reason: format!("Failed to read file: {err}"),
                };
            }
        }
    }

    let probe = &buf[..total_read];
    if crate::text_encoding::looks_like_text(probe) {
        DropAction::OpenMarkdown(path.to_path_buf())
    } else {
        DropAction::Unsupported {
            path: path.to_path_buf(),
            reason: "Binary file".to_owned(),
        }
    }
}

pub fn is_markdown_or_text_ext(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "md" | "markdown"
                    | "mdown"
                    | "mkd"
                    | "mdx"
                    | "mmd"
                    | "mermaid"
                    | "txt"
                    | "rst"
                    | "org"
                    | "json"
                    | "geojson"
                    | "xml"
                    | "xhtml"
                    | "xsd"
                    | "xsl"
                    | "xslt"
                    | "plist"
                    | "csproj"
                    | "xaml"
                    | "rss"
                    | "atom"
                    | "csv"
                    | "tsv"
                    | "toml"
                    | "yaml"
                    | "yml"
                    | "rs"
            )
        })
}

pub fn is_image_ext(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp"
            )
        })
}

pub fn format_relative_image_markdown(image_path: &Path, active_doc_dir: Option<&Path>) -> String {
    let alt = image_path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.replace(['[', ']'], ""))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "image".to_owned());

    let rel_path = match active_doc_dir {
        Some(dir) => compute_relative_forward_path(dir, image_path),
        None => to_forward_slashes(image_path),
    };

    if rel_path
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '(' | ')'))
    {
        format!("![{alt}](<{rel_path}>)")
    } else {
        format!("![{alt}]({rel_path})")
    }
}

fn to_forward_slashes(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    s.strip_prefix("//?/").unwrap_or(&s).to_owned()
}

fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

fn normalize_components(path: &Path) -> Vec<Component<'_>> {
    let mut out = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.last(), Some(Component::Normal(_))) {
                    out.pop();
                } else if !matches!(
                    out.last(),
                    Some(Component::RootDir | Component::Prefix(_))
                ) {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    out
}

fn components_equal(a: &Component<'_>, b: &Component<'_>) -> bool {
    match (a, b) {
        (Component::RootDir, Component::RootDir) => true,
        (Component::Prefix(pa), Component::Prefix(pb)) => {
            let sa = pa.as_os_str().to_string_lossy();
            let sb = pb.as_os_str().to_string_lossy();
            if cfg!(windows) {
                sa.eq_ignore_ascii_case(&sb)
            } else {
                sa == sb
            }
        }
        (Component::Normal(na), Component::Normal(nb)) => {
            if cfg!(windows) {
                na.to_string_lossy()
                    .eq_ignore_ascii_case(&nb.to_string_lossy())
            } else {
                na == nb
            }
        }
        (Component::ParentDir, Component::ParentDir) => true,
        (Component::CurDir, Component::CurDir) => true,
        _ => false,
    }
}

fn compute_relative_forward_path(from_dir: &Path, to_path: &Path) -> String {
    let from_clean = strip_verbatim_prefix(from_dir);
    let to_clean = strip_verbatim_prefix(to_path);

    let from_comps = normalize_components(&from_clean);
    let to_comps = normalize_components(&to_clean);

    // Ensure compatible roots/prefixes; if not, fall back to full forward-slash path.
    let from_prefix = from_comps
        .iter()
        .find(|c| matches!(c, Component::Prefix(_)));
    let to_prefix = to_comps.iter().find(|c| matches!(c, Component::Prefix(_)));
    match (from_prefix, to_prefix) {
        (Some(a), Some(b)) if components_equal(a, b) => {}
        (None, None) => {}
        _ => return to_forward_slashes(&to_clean),
    }

    let from_has_root = from_comps.iter().any(|c| matches!(c, Component::RootDir));
    let to_has_root = to_comps.iter().any(|c| matches!(c, Component::RootDir));
    if from_has_root != to_has_root {
        return to_forward_slashes(&to_clean);
    }

    let mut common = 0usize;
    while common < from_comps.len()
        && common < to_comps.len()
        && components_equal(&from_comps[common], &to_comps[common])
    {
        common += 1;
    }

    // If rooted paths share nothing beyond root (on Unix common == 1 is RootDir, which is valid;
    // on Windows common < 2 when prefixes differ is already handled above).
    if common == 0 && (from_has_root || from_prefix.is_some()) {
        return to_forward_slashes(&to_clean);
    }

    // If remaining `from` has `..`, we cannot safely traverse up relative to it.
    if from_comps[common..]
        .iter()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return to_forward_slashes(&to_clean);
    }

    let mut parts: Vec<String> = Vec::new();
    for _ in &from_comps[common..] {
        parts.push("..".to_owned());
    }
    for comp in &to_comps[common..] {
        match comp {
            Component::Normal(seg) => parts.push(seg.to_string_lossy().into_owned()),
            Component::ParentDir => parts.push("..".to_owned()),
            _ => {}
        }
    }

    if parts.is_empty() {
        ".".to_owned()
    } else {
        parts.join("/")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn extension_classifiers_are_case_insensitive() {
        for ext in ["png", "PNG", "jpg", "JPEG", "gif", "webp", "svg", "bmp"] {
            let p = PathBuf::from(format!("photo.{ext}"));
            assert!(is_image_ext(&p), "expected image ext for {ext}");
            assert!(!is_markdown_or_text_ext(&p));
        }

        for ext in [
            "md", "MD", "markdown", "mdown", "mkd", "mdx", "txt", "rst", "org", "json", "JSON",
            "geojson", "GeoJSON", "xml", "XML", "xhtml", "xsd", "xsl", "xslt", "plist", "csproj",
            "xaml", "rss", "atom", "csv", "CSV", "tsv", "TSV", "toml", "yaml", "yml", "rs",
        ] {
            let p = PathBuf::from(format!("notes.{ext}"));
            assert!(is_markdown_or_text_ext(&p), "expected text ext for {ext}");
            assert!(!is_image_ext(&p));
        }

        assert!(!is_image_ext(Path::new("archive.zip")));
        assert!(!is_markdown_or_text_ext(Path::new("archive.zip")));
    }

    #[test]
    fn format_relative_image_markdown_computes_rel_paths_and_sanitizes_alt() {
        let dir = Path::new("/workspace/docs/guides");
        let same_dir_img = Path::new("/workspace/docs/guides/arch [v1].png");
        assert_eq!(
            format_relative_image_markdown(same_dir_img, Some(dir)),
            "![arch v1](<arch [v1].png>)"
        );

        let sibling_img = Path::new("/workspace/assets/logo.svg");
        assert_eq!(
            format_relative_image_markdown(sibling_img, Some(dir)),
            "![logo](../../assets/logo.svg)"
        );

        assert_eq!(
            format_relative_image_markdown(sibling_img, None),
            "![logo](/workspace/assets/logo.svg)"
        );
    }

    #[cfg(windows)]
    #[test]
    fn format_relative_image_markdown_windows_drives() {
        let doc_dir = Path::new(r"C:\Users\Michael\notes\sub");
        let same_drive = Path::new(r"c:\Users\Michael\images\pic.png");
        assert_eq!(
            format_relative_image_markdown(same_drive, Some(doc_dir)),
            "![pic](../../images/pic.png)"
        );

        let other_drive = Path::new(r"D:\media\banner.jpg");
        assert_eq!(
            format_relative_image_markdown(other_drive, Some(doc_dir)),
            "![banner](D:/media/banner.jpg)"
        );
    }

    #[test]
    fn classify_dropped_path_handles_images_markdown_text_probe_dirs_and_binary() {
        let dir = tempdir().unwrap();

        // Directory -> Unsupported
        assert!(matches!(
            classify_dropped_path(dir.path(), None),
            DropAction::Unsupported { .. }
        ));

        // Missing file -> Unsupported
        assert!(matches!(
            classify_dropped_path(&dir.path().join("missing.md"), None),
            DropAction::Unsupported { .. }
        ));

        // Image -> InsertImage
        let img_dir = dir.path().join("assets");
        std::fs::create_dir_all(&img_dir).unwrap();
        let img = img_dir.join("chart [2].PNG");
        std::fs::write(&img, b"fake png bytes").unwrap();
        match classify_dropped_path(&img, Some(dir.path())) {
            DropAction::InsertImage { path, markdown } => {
                assert_eq!(path, img);
                assert_eq!(markdown, "![chart 2](<assets/chart [2].PNG>)");
            }
            other => panic!("expected InsertImage, got {other:?}"),
        }

        // Known markdown ext -> OpenMarkdown
        let md = dir.path().join("readme.md");
        std::fs::write(&md, b"# Hello").unwrap();
        assert_eq!(
            classify_dropped_path(&md, None),
            DropAction::OpenMarkdown(md)
        );

        // Unknown extension with UTF-8 content (and multi-byte char split across 4096 boundary) -> OpenMarkdown
        let utf8_custom = dir.path().join("notes.log");
        let mut content = "a".repeat(4094);
        content.push('🚀'); // 4-byte char starting at byte 4094 -> split at 4096!
        content.push_str("tail");
        std::fs::write(&utf8_custom, content.as_bytes()).unwrap();
        assert_eq!(
            classify_dropped_path(&utf8_custom, None),
            DropAction::OpenMarkdown(utf8_custom)
        );

        // Binary with NUL byte -> Unsupported
        let bin = dir.path().join("data.bin");
        std::fs::write(&bin, b"hello\0world").unwrap();
        assert!(matches!(
            classify_dropped_path(&bin, None),
            DropAction::Unsupported { .. }
        ));

        // Control-byte-heavy data -> Unsupported
        let bad = dir.path().join("corrupt.dat");
        std::fs::write(&bad, [0x01, 0x02, 0x03, 0x04, 0xff, 0xfe]).unwrap();
        assert!(matches!(
            classify_dropped_path(&bad, None),
            DropAction::Unsupported { .. }
        ));

        // Legacy code page text (Big5 "中文") and UTF-16 with a BOM -> open
        let big5 = dir.path().join("legacy.dat");
        std::fs::write(&big5, [b'a', b' ', 0xA4, 0xA4, 0xA4, 0xE5, b'\n']).unwrap();
        assert!(matches!(
            classify_dropped_path(&big5, None),
            DropAction::OpenMarkdown(_)
        ));
        let utf16 = dir.path().join("wide.dat");
        std::fs::write(&utf16, [0xFF, 0xFE, b'h', 0, b'i', 0]).unwrap();
        assert!(matches!(
            classify_dropped_path(&utf16, None),
            DropAction::OpenMarkdown(_)
        ));
    }
}
