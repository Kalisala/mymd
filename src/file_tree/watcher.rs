//! Live folder watching with `ReadDirectoryChangesW`.
//!
//! One background thread per watched root sleeps in the kernel until something under the root is
//! created, deleted or renamed, so an idle watcher costs no CPU. The thread records which folders
//! changed and asks egui for a repaint once the burst has had time to settle; the UI thread then
//! re-lists only those folders. Content edits are not watched, since the tree does not show them.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long the tree waits after the last change before re-listing, so a `git checkout` or a
/// build that touches hundreds of files causes one refresh instead of hundreds.
pub const DEBOUNCE: Duration = Duration::from_millis(200);

#[derive(Debug, Default)]
struct Pending {
    dirs: HashSet<PathBuf>,
    /// The change buffer overflowed or the watch broke, so every listed folder may be stale.
    everything: bool,
    last_event: Option<Instant>,
    stopped: bool,
}

/// Folders to re-list, handed over once changes have settled.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub dirs: HashSet<PathBuf>,
    pub everything: bool,
}

pub enum Poll {
    Idle,
    /// Changes are arriving; check again after this long.
    Settling(Duration),
    Ready(Changes),
}

pub struct DirWatcher {
    pending: Arc<Mutex<Pending>>,
    #[cfg(windows)]
    stop_event: isize,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl DirWatcher {
    /// Start watching `root` and everything below it. Returns `None` where watching is not
    /// supported or the folder cannot be opened; the tree then refreshes when the window regains
    /// focus instead.
    pub fn start(root: &Path, ctx: egui::Context) -> Option<Self> {
        #[cfg(windows)]
        {
            win::start(root, ctx)
        }
        #[cfg(not(windows))]
        {
            let _ = (root, ctx);
            None
        }
    }

    /// False once the watch has ended on its own (for example, the root was deleted).
    pub fn is_alive(&self) -> bool {
        !self.pending.lock().map(|p| p.stopped).unwrap_or(true)
    }

    pub fn poll(&self) -> Poll {
        let Ok(mut pending) = self.pending.lock() else {
            return Poll::Idle;
        };
        if pending.dirs.is_empty() && !pending.everything {
            return Poll::Idle;
        }
        let elapsed = pending
            .last_event
            .map(|t| t.elapsed())
            .unwrap_or(DEBOUNCE);
        if elapsed < DEBOUNCE {
            return Poll::Settling(DEBOUNCE - elapsed);
        }
        Poll::Ready(Changes {
            dirs: std::mem::take(&mut pending.dirs),
            everything: std::mem::take(&mut pending.everything),
        })
    }
}

impl Drop for DirWatcher {
    fn drop(&mut self) {
        #[cfg(windows)]
        win::signal_stop(self.stop_event);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        #[cfg(windows)]
        win::close(self.stop_event);
    }
}

/// Record a batch of changed paths (absolute) as their parent folders.
fn record(pending: &Mutex<Pending>, changed: impl IntoIterator<Item = PathBuf>, everything: bool) {
    if let Ok(mut p) = pending.lock() {
        for path in changed {
            if let Some(parent) = path.parent() {
                p.dirs.insert(parent.to_path_buf());
            }
        }
        p.everything |= everything;
        p.last_event = Some(Instant::now());
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use core::ffi::c_void;
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    type Handle = *mut c_void;

    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        h_event: Handle,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            security: *mut c_void,
            disposition: u32,
            flags: u32,
            template: Handle,
        ) -> Handle;
        fn CreateEventW(security: *mut c_void, manual_reset: i32, initial: i32, name: *const u16)
        -> Handle;
        fn SetEvent(event: Handle) -> i32;
        fn ResetEvent(event: Handle) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
        fn ReadDirectoryChangesW(
            dir: Handle,
            buffer: *mut c_void,
            len: u32,
            subtree: i32,
            filter: u32,
            returned: *mut u32,
            overlapped: *mut Overlapped,
            completion: *mut c_void,
        ) -> i32;
        fn WaitForMultipleObjects(count: u32, handles: *const Handle, all: i32, ms: u32) -> u32;
        fn GetOverlappedResult(h: Handle, ov: *mut Overlapped, bytes: *mut u32, wait: i32) -> i32;
        fn CancelIoEx(h: Handle, ov: *mut Overlapped) -> i32;
    }

    const FILE_LIST_DIRECTORY: u32 = 0x0001;
    const FILE_SHARE_ALL: u32 = 0x1 | 0x2 | 0x4;
    const OPEN_EXISTING: u32 = 3;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
    const FILE_NOTIFY_CHANGE_FILE_NAME: u32 = 0x1;
    const FILE_NOTIFY_CHANGE_DIR_NAME: u32 = 0x2;
    const INFINITE: u32 = 0xFFFF_FFFF;
    const WAIT_OBJECT_0: u32 = 0;
    const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;
    /// 64 KiB is the largest buffer ReadDirectoryChangesW accepts for network shares.
    const BUFFER_WORDS: usize = 16 * 1024;

    pub(super) fn start(root: &Path, ctx: egui::Context) -> Option<DirWatcher> {
        let mut wide: Vec<u16> = root.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return None;
        }
        wide.push(0);
        // SAFETY: plain Win32 calls with valid, NUL-terminated arguments; results are checked.
        let dir = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_LIST_DIRECTORY,
                FILE_SHARE_ALL,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                std::ptr::null_mut(),
            )
        };
        if dir == INVALID_HANDLE_VALUE || dir.is_null() {
            return None;
        }
        let io_event = unsafe { CreateEventW(std::ptr::null_mut(), 1, 0, std::ptr::null()) };
        let stop_event = unsafe { CreateEventW(std::ptr::null_mut(), 1, 0, std::ptr::null()) };
        if io_event.is_null() || stop_event.is_null() {
            unsafe {
                CloseHandle(dir);
                if !io_event.is_null() {
                    CloseHandle(io_event);
                }
                if !stop_event.is_null() {
                    CloseHandle(stop_event);
                }
            }
            return None;
        }

        let pending = Arc::new(Mutex::new(Pending::default()));
        let shared = Arc::clone(&pending);
        let root = root.to_path_buf();
        let (dir_raw, io_raw, stop_raw) = (dir as isize, io_event as isize, stop_event as isize);
        // Changes are only buffered once the first request is queued, so wait for that before
        // returning; otherwise a file created right after `start` would go unnoticed.
        let (armed_tx, armed_rx) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("mymd-file-watch".to_owned())
            .stack_size(128 * 1024)
            .spawn(move || {
                run(
                    &root,
                    dir_raw as Handle,
                    io_raw as Handle,
                    stop_raw as Handle,
                    &shared,
                    &ctx,
                    armed_tx,
                );
                unsafe {
                    CloseHandle(dir_raw as Handle);
                    CloseHandle(io_raw as Handle);
                }
                if let Ok(mut p) = shared.lock() {
                    p.stopped = true;
                    p.everything = true;
                    p.last_event = Some(Instant::now());
                }
                ctx.request_repaint_after(DEBOUNCE);
            });
        match thread {
            Ok(thread) => {
                let _ = armed_rx.recv_timeout(Duration::from_secs(1));
                Some(DirWatcher {
                pending,
                stop_event: stop_raw,
                thread: Some(thread),
                })
            }
            Err(_) => {
                unsafe {
                    CloseHandle(dir);
                    CloseHandle(io_event);
                    CloseHandle(stop_event);
                }
                None
            }
        }
    }

    fn run(
        root: &Path,
        dir: Handle,
        io_event: Handle,
        stop_event: Handle,
        pending: &Mutex<Pending>,
        ctx: &egui::Context,
        armed: std::sync::mpsc::Sender<()>,
    ) {
        let mut armed = Some(armed);
        let mut buffer = vec![0u32; BUFFER_WORDS];
        let byte_len = (BUFFER_WORDS * 4) as u32;
        loop {
            let mut ov = Overlapped {
                internal: 0,
                internal_high: 0,
                offset: 0,
                offset_high: 0,
                h_event: io_event,
            };
            // SAFETY: `buffer` and `ov` stay alive until the request completes or is cancelled
            // and waited for below.
            let issued = unsafe {
                ResetEvent(io_event);
                ReadDirectoryChangesW(
                    dir,
                    buffer.as_mut_ptr().cast(),
                    byte_len,
                    1,
                    FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME,
                    std::ptr::null_mut(),
                    &mut ov,
                    std::ptr::null_mut(),
                )
            };
            if issued == 0 {
                return;
            }
            if let Some(tx) = armed.take() {
                let _ = tx.send(());
            }
            let handles = [io_event, stop_event];
            let woke = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
            let mut bytes = 0u32;
            if woke != WAIT_OBJECT_0 {
                // Stop requested (or the wait failed): cancel and wait so the kernel is done
                // with `buffer` before it is freed.
                unsafe {
                    CancelIoEx(dir, &mut ov);
                    GetOverlappedResult(dir, &mut ov, &mut bytes, 1);
                }
                return;
            }
            if unsafe { GetOverlappedResult(dir, &mut ov, &mut bytes, 0) } == 0 {
                return;
            }
            if bytes == 0 {
                // Too many changes to fit the buffer. Also what a deleted root looks like.
                if !root.is_dir() {
                    return;
                }
                record(pending, std::iter::empty(), true);
            } else {
                let bytes_view = unsafe {
                    std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), bytes as usize)
                };
                record(pending, parse_notifications(root, bytes_view), false);
            }
            ctx.request_repaint_after(DEBOUNCE);
        }
    }

    /// Decode a buffer of `FILE_NOTIFY_INFORMATION` records into absolute paths.
    pub(super) fn parse_notifications(root: &Path, buf: &[u8]) -> Vec<PathBuf> {
        let read_u32 = |at: usize| -> Option<u32> {
            buf.get(at..at + 4)
                .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        };
        let mut out = Vec::new();
        let mut offset = 0usize;
        while let (Some(next), Some(name_len)) = (read_u32(offset), read_u32(offset + 8)) {
            let start = offset + 12;
            let Some(name_bytes) = buf.get(start..start + name_len as usize) else {
                break;
            };
            let wide: Vec<u16> = name_bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            out.push(root.join(OsString::from_wide(&wide)));
            if next == 0 {
                break;
            }
            offset += next as usize;
        }
        out
    }

    pub(super) fn signal_stop(event: isize) {
        unsafe {
            SetEvent(event as Handle);
        }
    }

    pub(super) fn close(event: isize) {
        unsafe {
            CloseHandle(event as Handle);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn record_bytes(next: u32, action: u32, name: &str) -> Vec<u8> {
            let wide: Vec<u16> = name.encode_utf16().collect();
            let mut out = Vec::new();
            out.extend(next.to_le_bytes());
            out.extend(action.to_le_bytes());
            out.extend(((wide.len() * 2) as u32).to_le_bytes());
            for w in wide {
                out.extend(w.to_le_bytes());
            }
            while out.len() % 4 != 0 {
                out.push(0);
            }
            out
        }

        #[test]
        fn parses_chained_records() {
            let mut buf = record_bytes(0, 2, "b.md");
            let next = buf.len() as u32;
            buf[0..4].copy_from_slice(&next.to_le_bytes());
            buf.extend(record_bytes(0, 1, "docs\\a.md"));
            let root = Path::new("C:\\w");
            let paths = parse_notifications(root, &buf);
            assert_eq!(
                paths,
                vec![PathBuf::from("C:\\w\\b.md"), PathBuf::from("C:\\w\\docs\\a.md")]
            );
        }

        #[test]
        fn ignores_truncated_buffer() {
            let mut buf = record_bytes(0, 1, "long-name.md");
            buf.truncate(14);
            assert!(parse_notifications(Path::new("C:\\w"), &buf).is_empty());
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn wait_ready(w: &DirWatcher) -> Changes {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Poll::Ready(c) = w.poll() {
                return c;
            }
            assert!(Instant::now() < deadline, "watcher reported nothing");
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    #[test]
    fn reports_parent_folder_of_created_and_nested_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::create_dir(root.join("sub")).unwrap();
        let w = DirWatcher::start(&root, egui::Context::default()).expect("watch starts");
        assert!(matches!(w.poll(), Poll::Idle));

        std::fs::write(root.join("a.md"), "x").unwrap();
        std::fs::write(root.join("sub").join("b.md"), "y").unwrap();
        // The two events may arrive in one batch or two.
        let mut dirs = HashSet::new();
        while !(dirs.contains(&root) && dirs.contains(&root.join("sub"))) {
            dirs.extend(wait_ready(&w).dirs);
        }
        assert!(w.is_alive());
        drop(w);
    }
}
