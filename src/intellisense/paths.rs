use std::fs;
use std::path::{Component, Path, PathBuf};

const MAX_SCAN_RESULTS: usize = 50;
const SKIPPED_NAMES: &[&str] = &[".git", "target", "node_modules"];
const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp"];
const MARKDOWN_TEXT_EXTENSIONS: &[&str] = &["md", "markdown", "mdx", "txt"];

/// Scan `base_dir` for relative file and directory paths matching `typed_prefix`.
///
/// Returns `(relative_path_with_forward_slashes, is_dir)` pairs, capped at 50 entries.
pub fn scan_relative_paths(
    base_dir: &Path,
    typed_prefix: &str,
    images_only: bool,
) -> Vec<(String, bool)> {
    let normalized = typed_prefix.replace('\\', "/");

    if normalized.starts_with('/') || has_windows_drive_prefix(&normalized) {
        return Vec::new();
    }

    let (sub_dir_part, file_prefix) = match normalized.rfind('/') {
        Some(idx) => (&normalized[..idx], &normalized[idx + 1..]),
        None => ("", normalized.as_str()),
    };

    let Some(scan_dir) = resolve_safe_subdir(base_dir, sub_dir_part) else {
        return Vec::new();
    };

    let Ok(entries) = fs::read_dir(&scan_dir) else {
        return Vec::new();
    };

    let prefix_lower = file_prefix.to_lowercase();
    let allow_hidden = file_prefix.starts_with('.');
    let display_dir_prefix = sub_dir_part.trim_end_matches('/');

    let mut collected: Vec<(u8, String, bool)> = Vec::new();

    for entry in entries.flatten() {
        let name_os = entry.file_name();
        let Some(name) = name_os.to_str() else {
            continue;
        };

        if SKIPPED_NAMES.contains(&name) {
            continue;
        }
        if name.starts_with('.') && !allow_hidden {
            continue;
        }
        if !prefix_lower.is_empty() && !name.to_lowercase().starts_with(&prefix_lower) {
            continue;
        }

        let is_dir = entry
            .file_type()
            .map(|ft| {
                if ft.is_symlink() {
                    entry.path().is_dir()
                } else {
                    ft.is_dir()
                }
            })
            .unwrap_or(false);

        if is_dir {
            let rel = format_relative_path(display_dir_prefix, name, true);
            collected.push((0, rel, true));
        } else if images_only {
            if has_extension_in(&entry.path(), IMAGE_EXTENSIONS) {
                let rel = format_relative_path(display_dir_prefix, name, false);
                collected.push((1, rel, false));
            }
        } else {
            let tier = if has_extension_in(&entry.path(), MARKDOWN_TEXT_EXTENSIONS) {
                1
            } else {
                2
            };
            let rel = format_relative_path(display_dir_prefix, name, false);
            collected.push((tier, rel, false));
        }
    }

    collected.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
            .then_with(|| a.1.cmp(&b.1))
    });
    collected.truncate(MAX_SCAN_RESULTS);

    collected
        .into_iter()
        .map(|(_, rel, is_dir)| (rel, is_dir))
        .collect()
}

pub(crate) fn is_markdown_or_text_path(path: &str) -> bool {
    has_extension_in(Path::new(path), MARKDOWN_TEXT_EXTENSIONS)
}

fn has_windows_drive_prefix(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn resolve_safe_subdir(base_dir: &Path, sub_dir: &str) -> Option<PathBuf> {
    if sub_dir.is_empty() {
        return base_dir.is_dir().then(|| base_dir.to_path_buf());
    }

    let mut target = base_dir.to_path_buf();
    for component in Path::new(sub_dir).components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => target.push(part),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }

    if !target.is_dir() {
        return None;
    }

    // Verify canonical path does not escape base_dir via symlinks/junctions.
    if let (Ok(canon_base), Ok(canon_target)) = (fs::canonicalize(base_dir), fs::canonicalize(&target))
        && !canon_target.starts_with(&canon_base)
    {
        return None;
    }

    Some(target)
}

fn has_extension_in(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            let lower = ext.to_ascii_lowercase();
            extensions.contains(&lower.as_str())
        })
}

fn format_relative_path(dir_prefix: &str, name: &str, is_dir: bool) -> String {
    let mut out = if dir_prefix.is_empty() || dir_prefix == "." {
        name.to_owned()
    } else {
        format!("{dir_prefix}/{name}")
    };
    if is_dir && !out.ends_with('/') {
        out.push('/');
    }
    out
}
