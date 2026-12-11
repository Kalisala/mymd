//! Command-line launch arguments.
//!
//! Supported forms (MyMagni opens search hits with the first one):
//!
//! ```text
//! mymd <path> --line <N> [--col <N>]
//! mymd <path>:<line>[:<col>]
//! mymd <path>
//! ```
//!
//! A `:<line>` suffix is only honoured when the path *with* the suffix does not exist, so files
//! whose names genuinely end in `:12` (impossible on Windows, possible elsewhere) still open.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchArgs {
    /// First file argument (kept in sync with `files.first()` for compatibility).
    #[serde(default)]
    pub file: Option<PathBuf>,
    /// All file arguments passed on the command line (in order).
    #[serde(default)]
    pub files: Vec<PathBuf>,
    /// 1-based line to place the caret on (applied to the last/target file).
    #[serde(default)]
    pub line: Option<usize>,
    /// 1-based column (Unicode scalar values) on that line.
    #[serde(default)]
    pub col: Option<usize>,
    /// Open a separate window instead of forwarding tabs to an existing instance.
    #[serde(default)]
    pub new_window: bool,
}

impl LaunchArgs {
    /// Resolve any relative file paths against the current working directory so they remain valid
    /// if forwarded over IPC to an already-running MyMD process with a different working directory.
    pub fn absolutize(&mut self) {
        let Ok(cwd) = std::env::current_dir() else {
            return;
        };
        for p in &mut self.files {
            if p.is_relative() {
                *p = cwd.join(&*p);
            }
        }
        self.file = self.files.first().cloned();
    }

    pub fn all_files(&self) -> Vec<PathBuf> {
        if !self.files.is_empty() {
            self.files.clone()
        } else {
            self.file.iter().cloned().collect()
        }
    }
}

/// Parse process arguments (excluding the program name).
pub fn parse_launch_args<I: IntoIterator<Item = OsString>>(args: I) -> LaunchArgs {
    parse_with(args, |p| p.exists())
}

fn parse_with<I, F>(args: I, exists: F) -> LaunchArgs
where
    I: IntoIterator<Item = OsString>,
    F: Fn(&Path) -> bool,
{
    let mut out = LaunchArgs::default();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        let text = arg.to_string_lossy();
        match text.as_ref() {
            "--line" | "-l" => out.line = iter.next().and_then(|v| parse_pos(&v)),
            "--col" | "--column" => out.col = iter.next().and_then(|v| parse_pos(&v)),
            "--new-window" | "-n" => out.new_window = true,
            _ if text.starts_with("--line=") => out.line = text[7..].parse().ok().filter(|n| *n > 0),
            _ if text.starts_with("--col=") => out.col = text[6..].parse().ok().filter(|n| *n > 0),
            _ if text.starts_with("--") => {}
            _ => {
                let path = PathBuf::from(&arg);
                if exists(&path) {
                    out.files.push(path);
                } else if let Some((file, line, col)) = split_position_suffix(&text) {
                    out.files.push(PathBuf::from(file));
                    out.line = out.line.or(Some(line));
                    out.col = out.col.or(col);
                } else {
                    out.files.push(path);
                }
            }
        }
    }
    out.file = out.files.first().cloned();
    out
}

fn parse_pos(v: &OsString) -> Option<usize> {
    v.to_string_lossy().trim().parse().ok().filter(|n| *n > 0)
}

/// `C:\notes\a.md:12:4` -> (`C:\notes\a.md`, 12, Some(4)). Drive-letter colons are left alone.
fn split_position_suffix(s: &str) -> Option<(&str, usize, Option<usize>)> {
    let (head, last) = s.rsplit_once(':')?;
    let last_n: usize = last.parse().ok().filter(|n| *n > 0)?;
    if let Some((file, mid)) = head.rsplit_once(':') {
        if let Ok(line) = mid.parse::<usize>() {
            if line > 0 && is_plausible_file(file) {
                return Some((file, line, Some(last_n)));
            }
        }
    }
    is_plausible_file(head).then_some((head, last_n, None))
}

fn is_plausible_file(s: &str) -> bool {
    // Reject a bare drive letter (`C`) left over from splitting `C:12`.
    !(s.is_empty() || (s.len() == 1 && s.as_bytes()[0].is_ascii_alphabetic()))
}

/// Byte offset of `line`/`col` (both 1-based) in `text`, clamped to the text.
pub fn byte_offset_of(text: &str, line: usize, col: Option<usize>) -> usize {
    let mut offset = 0usize;
    for _ in 1..line.max(1) {
        match text[offset..].find('\n') {
            Some(nl) => offset += nl + 1,
            None => return text.len(),
        }
    }
    let line_end = text[offset..].find('\n').map_or(text.len(), |n| offset + n);
    let line_text = text[offset..line_end].trim_end_matches('\r');
    let col = col.unwrap_or(1).max(1) - 1;
    let within = line_text
        .char_indices()
        .nth(col)
        .map_or(line_text.len(), |(i, _)| i);
    offset + within
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    #[test]
    fn parses_line_flags() {
        let a = parse_with(args(&[r"C:\n\a.md", "--line", "12", "--col", "3"]), |_| true);
        assert_eq!(a.file.as_deref(), Some(Path::new(r"C:\n\a.md")));
        assert_eq!((a.line, a.col), (Some(12), Some(3)));
        let b = parse_with(args(&["--line=7", "x.md"]), |_| true);
        assert_eq!((b.line, b.col), (Some(7), None));
    }

    #[test]
    fn parses_path_suffix_only_when_file_missing() {
        let a = parse_with(args(&[r"C:\n\a.md:12:4"]), |p| p == Path::new(r"C:\n\a.md"));
        assert_eq!(a.file.as_deref(), Some(Path::new(r"C:\n\a.md")));
        assert_eq!((a.line, a.col), (Some(12), Some(4)));

        let b = parse_with(args(&[r"C:\n\a.md:9"]), |_| false);
        assert_eq!((b.file.as_deref(), b.line, b.col), (Some(Path::new(r"C:\n\a.md")), Some(9), None));

        // Plain drive path is never split.
        let c = parse_with(args(&[r"C:\n\a.md"]), |_| false);
        assert_eq!((c.line, c.col), (None, None));
    }

    #[test]
    fn byte_offsets_are_line_and_char_based() {
        let t = "one\r\n中文 abc\nlast";
        assert_eq!(byte_offset_of(t, 1, None), 0);
        assert_eq!(byte_offset_of(t, 2, None), 5);
        assert_eq!(byte_offset_of(t, 2, Some(3)), 5 + "中文".len());
        assert_eq!(byte_offset_of(t, 2, Some(99)), 5 + "中文 abc".len());
        assert_eq!(byte_offset_of(t, 9, None), t.len());
    }

    #[test]
    fn parses_multiple_files_and_new_window_flag() {
        let a = parse_with(
            args(&["--new-window", r"C:\n\a.md", r"C:\n\b.md", "--line", "5"]),
            |_| true,
        );
        assert!(a.new_window);
        assert_eq!(
            a.all_files(),
            vec![PathBuf::from(r"C:\n\a.md"), PathBuf::from(r"C:\n\b.md")]
        );
        assert_eq!(a.file.as_deref(), Some(Path::new(r"C:\n\a.md")));
        assert_eq!(a.line, Some(5));
    }
}
