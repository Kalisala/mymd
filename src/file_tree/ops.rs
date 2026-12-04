//! File operations behind the file tree: name checks, create, rename, Recycle Bin, and reveal.

use std::io;
use std::path::{Path, PathBuf};

/// Why a proposed file or folder name was rejected. Each maps to a `file_tree.name_*` locale key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameError {
    Empty,
    InvalidChars,
    Reserved,
    TrailingDotOrSpace,
}

impl NameError {
    pub fn locale_key(self) -> &'static str {
        match self {
            Self::Empty => "file_tree.name_empty",
            Self::InvalidChars => "file_tree.name_invalid_chars",
            Self::Reserved => "file_tree.name_reserved",
            Self::TrailingDotOrSpace => "file_tree.name_trailing",
        }
    }
}

const RESERVED_STEMS: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Check a single path component typed by the user. Rules follow Windows, the strictest target,
/// so names created here stay portable. Returns the name with surrounding whitespace removed.
pub fn validate_name(raw: &str) -> Result<&str, NameError> {
    let name = raw.trim_start();
    if name.trim_end().is_empty() || name == "." || name == ".." {
        return Err(NameError::Empty);
    }
    if name
        .chars()
        .any(|c| c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'))
    {
        return Err(NameError::InvalidChars);
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err(NameError::TrailingDotOrSpace);
    }
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    if RESERVED_STEMS.iter().any(|r| r.eq_ignore_ascii_case(stem)) {
        return Err(NameError::Reserved);
    }
    Ok(name)
}

/// Create an empty file; fails if anything already exists at that name.
pub fn create_file(parent: &Path, name: &str) -> io::Result<PathBuf> {
    let path = parent.join(name);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    Ok(path)
}

/// Create an empty folder; fails if anything already exists at that name.
pub fn create_folder(parent: &Path, name: &str) -> io::Result<PathBuf> {
    let path = parent.join(name);
    std::fs::create_dir(&path)?;
    Ok(path)
}

/// Rename `path` within its folder. A change of letter case only is allowed on case-insensitive
/// file systems; any other existing target is refused rather than overwritten.
pub fn rename(path: &Path, new_name: &str) -> io::Result<PathBuf> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "cannot rename a root"))?;
    let target = parent.join(new_name);
    if target == path {
        return Ok(target);
    }
    let case_only = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|old| old.eq_ignore_ascii_case(new_name));
    if !case_only && std::fs::symlink_metadata(&target).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("'{new_name}' already exists"),
        ));
    }
    std::fs::rename(path, &target)?;
    Ok(target)
}

/// If `path` is `old` or lies inside it, return the same path re-rooted under `new`.
pub fn rebase_path(path: &Path, old: &Path, new: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(old).ok()?;
    Some(if rest.as_os_str().is_empty() {
        new.to_path_buf()
    } else {
        new.join(rest)
    })
}

/// Move a file or folder to the Recycle Bin. Where the volume has no Recycle Bin (network
/// shares, some removable drives) Windows asks before deleting permanently.
#[cfg(windows)]
pub fn move_to_recycle_bin(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;

    #[cfg_attr(target_pointer_width = "32", repr(C, packed(1)))]
    #[cfg_attr(not(target_pointer_width = "32"), repr(C))]
    struct ShFileOpStructW {
        hwnd: *mut core::ffi::c_void,
        w_func: u32,
        p_from: *const u16,
        p_to: *const u16,
        f_flags: u16,
        f_any_operations_aborted: i32,
        h_name_mappings: *mut core::ffi::c_void,
        lpsz_progress_title: *const u16,
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHFileOperationW(op: *mut ShFileOpStructW) -> i32;
    }

    const FO_DELETE: u32 = 3;
    const FOF_SILENT: u16 = 0x0004;
    const FOF_NOCONFIRMATION: u16 = 0x0010;
    const FOF_ALLOWUNDO: u16 = 0x0040;
    const FOF_NOERRORUI: u16 = 0x0400;
    const FOF_WANTNUKEWARNING: u16 = 0x4000;

    let absolute = std::path::absolute(path).map_err(|e| e.to_string())?;
    // pFrom is a list of paths ending in an extra NUL.
    let mut from: Vec<u16> = absolute.as_os_str().encode_wide().collect();
    if from.contains(&0) {
        return Err("path contains a NUL character".to_owned());
    }
    from.extend([0, 0]);

    let mut op = ShFileOpStructW {
        hwnd: std::ptr::null_mut(),
        w_func: FO_DELETE,
        p_from: from.as_ptr(),
        p_to: std::ptr::null(),
        f_flags: FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_WANTNUKEWARNING | FOF_SILENT | FOF_NOERRORUI,
        f_any_operations_aborted: 0,
        h_name_mappings: std::ptr::null_mut(),
        lpsz_progress_title: std::ptr::null(),
    };
    // SAFETY: `op` and the buffer it points to outlive the call.
    let code = unsafe { SHFileOperationW(&mut op) };
    let aborted = op.f_any_operations_aborted;
    if code != 0 {
        return Err(format!("Windows shell error 0x{code:X}"));
    }
    if aborted != 0 {
        return Err("cancelled".to_owned());
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn move_to_recycle_bin(_path: &Path) -> Result<(), String> {
    Err("Moving to the trash is only supported on Windows.".to_owned())
}

/// Show `path` selected in the system file manager.
pub fn reveal_in_file_manager(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let absolute = std::path::absolute(path).map_err(|e| e.to_string())?;
        // Explorer parses its own command line and needs the path quoted after `/select,`.
        std::process::Command::new("explorer.exe")
            .raw_arg(format!("/select,\"{}\"", absolute.display()))
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Failed to launch Explorer: {e}"))
    }
    #[cfg(not(windows))]
    {
        let dir = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        #[cfg(target_os = "macos")]
        let cmd = "open";
        #[cfg(not(target_os = "macos"))]
        let cmd = "xdg-open";
        std::process::Command::new(cmd)
            .arg(dir)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Failed to launch {cmd}: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_name_accepts_ordinary_names() {
        assert_eq!(validate_name("notes.md"), Ok("notes.md"));
        assert_eq!(validate_name("  spaced name.txt"), Ok("spaced name.txt"));
        assert_eq!(validate_name(".gitignore"), Ok(".gitignore"));
        assert_eq!(validate_name("console.md"), Ok("console.md"));
    }

    #[test]
    fn validate_name_rejects_bad_names() {
        assert_eq!(validate_name(""), Err(NameError::Empty));
        assert_eq!(validate_name("   "), Err(NameError::Empty));
        assert_eq!(validate_name(".."), Err(NameError::Empty));
        assert_eq!(validate_name("a/b"), Err(NameError::InvalidChars));
        assert_eq!(validate_name("a\\b"), Err(NameError::InvalidChars));
        assert_eq!(validate_name("what?.md"), Err(NameError::InvalidChars));
        assert_eq!(validate_name("tab\there"), Err(NameError::InvalidChars));
        assert_eq!(validate_name("name."), Err(NameError::TrailingDotOrSpace));
        assert_eq!(validate_name("name "), Err(NameError::TrailingDotOrSpace));
        assert_eq!(validate_name("CON"), Err(NameError::Reserved));
        assert_eq!(validate_name("nul.txt"), Err(NameError::Reserved));
        assert_eq!(validate_name("Com1.md"), Err(NameError::Reserved));
    }

    #[test]
    fn rebase_path_handles_self_children_and_strangers() {
        let old = Path::new("/w/docs");
        let new = Path::new("/w/notes");
        assert_eq!(rebase_path(old, old, new), Some(new.to_path_buf()));
        assert_eq!(
            rebase_path(Path::new("/w/docs/a/b.md"), old, new),
            Some(PathBuf::from("/w/notes/a/b.md"))
        );
        assert_eq!(rebase_path(Path::new("/w/docs2/x.md"), old, new), None);
        assert_eq!(rebase_path(Path::new("/w/other.md"), old, new), None);
    }

    #[test]
    fn create_and_rename_refuse_to_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let a = create_file(dir.path(), "a.md").unwrap();
        assert!(a.is_file());
        assert!(create_file(dir.path(), "a.md").is_err());
        create_file(dir.path(), "b.md").unwrap();
        let err = rename(&a, "b.md").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);

        let renamed = rename(&a, "c.md").unwrap();
        assert!(renamed.is_file());
        assert!(!a.exists());

        let sub = create_folder(dir.path(), "sub").unwrap();
        assert!(sub.is_dir());
        assert!(create_folder(dir.path(), "sub").is_err());
    }

    #[test]
    fn rename_allows_case_only_change() {
        let dir = tempfile::tempdir().unwrap();
        let a = create_file(dir.path(), "readme.md").unwrap();
        let renamed = rename(&a, "README.md").unwrap();
        assert!(renamed.is_file());
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["README.md".to_owned()]);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "leaves an item in the real Recycle Bin; run with --ignored"]
    fn recycle_bin_removes_file() {
        // Uses a temp dir on the system drive, which has a Recycle Bin.
        let dir = tempfile::tempdir().unwrap();
        let f = create_file(dir.path(), "mymd-recycle-test.tmp").unwrap();
        move_to_recycle_bin(&f).unwrap();
        assert!(!f.exists());
    }
}
