//! Crash-safe file replacement: the new content is complete and flushed on disk before the
//! original is touched, so an interrupted save never leaves a truncated file as the only copy.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// Write `bytes` to `path`, replacing any existing file while keeping its permissions, and
/// writing through symlinks and hard links instead of breaking them.
pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let is_symlink = fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink());
    let (target, resolved) = match fs::canonicalize(path) {
        Ok(real) => (real, true),
        Err(_) => (path.to_path_buf(), !is_symlink),
    };

    let existing = match OpenOptions::new().write(true).open(&target) {
        Ok(file) => Some(file),
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        // Read-only, locked, or a directory: fail before writing anything.
        Err(err) => return Err(err),
    };
    let single_link = existing.as_ref().is_none_or(has_single_link);
    let exists = existing.is_some();
    drop(existing);

    let dir = target.parent().filter(|p| !p.as_os_str().is_empty());
    let temp = write_temp(dir.unwrap_or(Path::new(".")), bytes);

    if let Ok(temp) = &temp
        && resolved
        && single_link
    {
        let replaced = if exists {
            replace_existing(temp, &target)
        } else {
            fs::rename(temp, &target)
        };
        if replaced.is_ok() {
            return Ok(());
        }
    }

    // The folder may forbid new files, or the target cannot be swapped (hard link, network
    // share, open in another program). Overwrite it, keeping the copy until that succeeds.
    let copy = match temp {
        Ok(temp) => temp,
        Err(_) => write_temp(&std::env::temp_dir(), bytes)?,
    };
    match overwrite_in_place(&target, bytes) {
        Ok(()) => {
            let _ = fs::remove_file(&copy);
            Ok(())
        }
        Err(err) => Err(io::Error::new(
            err.kind(),
            format!("{err} (your changes are kept in '{}')", copy.display()),
        )),
    }
}

fn write_temp(dir: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    loop {
        let n = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!(".mymd-{}-{n}.tmp", std::process::id()));
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        };
        if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(err);
        }
        return Ok(path);
    }
}

fn overwrite_in_place(target: &Path, bytes: &[u8]) -> io::Result<()> {
    // Not `truncate(true)`: shrink only after every byte is written.
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(target)?;
    file.write_all(bytes)?;
    file.set_len(bytes.len() as u64)?;
    file.sync_all()
}

#[cfg(not(windows))]
fn replace_existing(temp: &Path, target: &Path) -> io::Result<()> {
    fs::set_permissions(temp, fs::metadata(target)?.permissions())?;
    fs::rename(temp, target)
}

/// `ReplaceFileW` carries over the target's ACL, attributes, creation time, and streams.
#[cfg(windows)]
fn replace_existing(temp: &Path, target: &Path) -> io::Result<()> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn ReplaceFileW(
            replaced: *const u16,
            replacement: *const u16,
            backup: *const u16,
            flags: u32,
            exclude: *mut c_void,
            reserved: *mut c_void,
        ) -> i32;
    }

    let wide = |p: &Path| -> Vec<u16> { p.as_os_str().encode_wide().chain([0]).collect() };
    let (target, temp) = (wide(target), wide(temp));
    // SAFETY: both paths are NUL-terminated and outlive the call; null is allowed elsewhere.
    let ok = unsafe {
        ReplaceFileW(
            target.as_ptr(),
            temp.as_ptr(),
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(unix)]
fn has_single_link(file: &File) -> bool {
    use std::os::unix::fs::MetadataExt;
    file.metadata().is_ok_and(|m| m.nlink() == 1)
}

#[cfg(windows)]
fn has_single_link(file: &File) -> bool {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;

    /// `BY_HANDLE_FILE_INFORMATION` as 13 DWORDs; the link count is the eleventh.
    type FileInfo = [u32; 13];
    const LINK_COUNT: usize = 10;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandle(file: *mut c_void, info: *mut FileInfo) -> i32;
    }

    let mut info: FileInfo = [0; 13];
    // SAFETY: the handle is open for the duration of the call and `info` has the right size.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    ok != 0 && info[LINK_COUNT] == 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn creates_and_replaces_without_leaving_temp_files() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("日本 a.txt");
        for content in ["first", "a much longer second version", "", "x"] {
            write(&path, content.as_bytes()).unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), content);
        }
        assert_eq!(names(dir.path()), ["日本 a.txt"]);
    }

    #[test]
    fn read_only_file_fails_untouched() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("a.txt");
        fs::write(&path, "keep").unwrap();
        let original = fs::metadata(&path).unwrap().permissions();
        let mut perms = original.clone();
        perms.set_readonly(true);
        fs::set_permissions(&path, perms).unwrap();
        assert!(write(&path, b"new").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "keep");
        assert_eq!(names(dir.path()), ["a.txt"]);
        fs::set_permissions(&path, original).unwrap();
    }

    #[test]
    fn missing_folder_fails() {
        let dir = tempdir().unwrap();
        assert!(write(&dir.path().join("no/such/a.txt"), b"x").is_err());
        assert!(names(dir.path()).is_empty());
    }

    #[test]
    fn hard_links_keep_sharing_content() {
        let dir = tempdir().unwrap();
        let (a, b) = (dir.path().join("a.txt"), dir.path().join("b.txt"));
        fs::write(&a, "a longer original").unwrap();
        fs::hard_link(&a, &b).unwrap();
        write(&a, b"short").unwrap();
        assert_eq!(fs::read_to_string(&b).unwrap(), "short");
        assert_eq!(names(dir.path()), ["a.txt", "b.txt"]);
    }

    #[cfg(windows)]
    #[test]
    fn falls_back_when_the_file_cannot_be_swapped() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempdir().unwrap();
        let path = dir.path().join("a.txt");
        fs::write(&path, "original").unwrap();
        // Another program has it open, sharing read + write but not delete.
        let other = OpenOptions::new()
            .read(true)
            .share_mode(1 | 2)
            .open(&path)
            .unwrap();
        write(&path, b"new").unwrap();
        drop(other);
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(names(dir.path()), ["a.txt"]);
    }

    #[cfg(windows)]
    #[test]
    fn locked_file_fails_untouched() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempdir().unwrap();
        let path = dir.path().join("a.txt");
        fs::write(&path, "original").unwrap();
        let lock = OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&path)
            .unwrap();
        assert!(write(&path, b"new").is_err());
        drop(lock);
        assert_eq!(fs::read_to_string(&path).unwrap(), "original");
        assert_eq!(names(dir.path()), ["a.txt"]);
    }

    #[cfg(windows)]
    #[test]
    fn replacement_keeps_creation_time_and_attributes() {
        use std::os::windows::fs::MetadataExt;
        let dir = tempdir().unwrap();
        let path = dir.path().join("a.txt");
        fs::write(&path, "original").unwrap();
        let created = fs::metadata(&path).unwrap().creation_time();
        std::thread::sleep(std::time::Duration::from_millis(30));
        write(&path, b"new").unwrap();
        assert_eq!(fs::metadata(&path).unwrap().creation_time(), created);
    }
}
