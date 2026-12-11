//! Single-instance IPC forwarding so double-clicking files in Explorer or opening hits from
//! MyMagni adds them as tabs in the already-running MyMD window instead of spawning a duplicate.

use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use crate::launch::LaunchArgs;

/// Result of attempting to acquire the single-instance endpoint at startup.
pub enum SingleInstanceRole {
    /// We are the primary window; hold this listener handle for the lifetime of the app.
    Primary(InstanceListener),
    /// Arguments were forwarded to an already-running MyMD window; this process should exit.
    Forwarded,
}

/// Receives [`LaunchArgs`] forwarded from secondary MyMD launches.
pub struct InstanceListener {
    rx: mpsc::Receiver<LaunchArgs>,
    wake_ctx: Arc<Mutex<Option<egui::Context>>>,
    #[cfg(not(windows))]
    socket_path: Option<std::path::PathBuf>,
}

impl InstanceListener {
    /// Attach the `egui::Context` once eframe creates it so incoming IPC requests immediately
    /// wake the UI thread even when the window is idle/minimized.
    pub fn attach_egui_context(&self, ctx: egui::Context) {
        if let Ok(mut guard) = self.wake_ctx.lock() {
            *guard = Some(ctx);
        }
    }

    /// Non-blocking drain of all forwarded launch requests arrived since the last frame.
    pub fn drain(&self) -> Vec<LaunchArgs> {
        let mut out = Vec::new();
        while let Ok(args) = self.rx.try_recv() {
            out.push(args);
        }
        out
    }
}

#[cfg(not(windows))]
impl Drop for InstanceListener {
    fn drop(&mut self) {
        if let Some(path) = self.socket_path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Try to forward `args` to an already-running MyMD instance, or become the primary listener.
pub fn acquire_or_forward(args: &LaunchArgs) -> SingleInstanceRole {
    let endpoint = default_endpoint_name();
    acquire_or_forward_named(&endpoint, args)
}

fn fnv1a_hex(input: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in input.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

fn default_endpoint_name() -> String {
    let user = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "default".to_owned());
    let tag = fnv1a_hex(&user.to_ascii_lowercase());
    #[cfg(windows)]
    {
        format!(r"\\.\pipe\mymd-ipc-{tag}")
    }
    #[cfg(not(windows))]
    {
        let dir = std::env::var_os("XDG_RUNTIME_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        dir.join(format!("mymd-ipc-{tag}.sock"))
            .to_string_lossy()
            .into_owned()
    }
}

// ============================================================================
// Windows Named Pipe implementation (zero extra crate dependencies)
// ============================================================================
#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex};

    use super::{InstanceListener, SingleInstanceRole};
    use crate::launch::LaunchArgs;

    type Handle = *mut c_void;
    const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const OPEN_EXISTING: u32 = 3;

    const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;
    const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
    const PIPE_TYPE_BYTE: u32 = 0x0000_0000;
    const PIPE_READMODE_BYTE: u32 = 0x0000_0000;
    const PIPE_WAIT: u32 = 0x0000_0000;
    const PIPE_REJECT_REMOTE_CLIENTS: u32 = 0x0000_0008;

    const ERROR_PIPE_CONNECTED: u32 = 535;
    const ERROR_PIPE_BUSY: u32 = 231;

    unsafe extern "system" {
        fn CreateNamedPipeW(
            name: *const u16,
            open_mode: u32,
            pipe_mode: u32,
            max_instances: u32,
            out_buf_size: u32,
            in_buf_size: u32,
            default_timeout: u32,
            security_attrs: *mut c_void,
        ) -> Handle;
        fn ConnectNamedPipe(pipe: Handle, overlapped: *mut c_void) -> i32;
        fn DisconnectNamedPipe(pipe: Handle) -> i32;
        fn WaitNamedPipeW(name: *const u16, timeout_ms: u32) -> i32;
        fn CreateFileW(
            name: *const u16,
            desired_access: u32,
            share_mode: u32,
            security_attrs: *mut c_void,
            creation_disposition: u32,
            flags_and_attrs: u32,
            template: Handle,
        ) -> Handle;
        fn ReadFile(
            file: Handle,
            buf: *mut u8,
            to_read: u32,
            read: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        fn WriteFile(
            file: Handle,
            buf: *const u8,
            to_write: u32,
            written: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        fn FlushFileBuffers(file: Handle) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
        fn GetLastError() -> u32;
        fn GetCurrentProcessId() -> u32;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn AllowSetForegroundWindow(process_id: u32) -> i32;
    }

    fn to_wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct OwnedHandle(Handle);
    unsafe impl Send for OwnedHandle {}
    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    fn write_all(h: Handle, mut data: &[u8]) -> bool {
        while !data.is_empty() {
            let mut written: u32 = 0;
            let ok = unsafe {
                WriteFile(
                    h,
                    data.as_ptr(),
                    data.len().min(u32::MAX as usize) as u32,
                    &mut written,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 || written == 0 {
                return false;
            }
            data = &data[written as usize..];
        }
        unsafe {
            FlushFileBuffers(h);
        }
        true
    }

    fn read_line(h: Handle, max_bytes: usize) -> Option<String> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 512];
        while buf.len() < max_bytes {
            let mut n: u32 = 0;
            let ok = unsafe {
                ReadFile(
                    h,
                    chunk.as_mut_ptr(),
                    chunk.len() as u32,
                    &mut n,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 || n == 0 {
                break;
            }
            let slice = &chunk[..n as usize];
            if let Some(pos) = slice.iter().position(|&b| b == b'\n') {
                buf.extend_from_slice(&slice[..pos]);
                break;
            }
            buf.extend_from_slice(slice);
        }
        if buf.is_empty() {
            None
        } else {
            String::from_utf8(buf).ok()
        }
    }

    fn try_connect_and_forward(wide_name: &[u16], args: &LaunchArgs) -> bool {
        for attempt in 0..3 {
            let h = unsafe {
                CreateFileW(
                    wide_name.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    std::ptr::null_mut(),
                    OPEN_EXISTING,
                    0,
                    std::ptr::null_mut(),
                )
            };
            if h != INVALID_HANDLE_VALUE {
                let handle = OwnedHandle(h);
                let Ok(mut payload) = serde_json::to_string(args) else {
                    return false;
                };
                payload.push('\n');
                if !write_all(handle.0, payload.as_bytes()) {
                    return false;
                }
                if let Some(pid_line) = read_line(handle.0, 64)
                    && let Ok(pid) = pid_line.trim().parse::<u32>()
                {
                    unsafe {
                        AllowSetForegroundWindow(pid);
                    }
                }
                return true;
            }
            let err = unsafe { GetLastError() };
            if err == ERROR_PIPE_BUSY && attempt < 2 {
                unsafe {
                    WaitNamedPipeW(wide_name.as_ptr(), 1500);
                }
                continue;
            }
            return false;
        }
        false
    }

    pub fn acquire_or_forward_named(endpoint: &str, args: &LaunchArgs) -> SingleInstanceRole {
        let wide_name = to_wide_nul(endpoint);

        // Try creating the first-instance pipe atomically.
        let pipe = unsafe {
            CreateNamedPipeW(
                wide_name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                4096,
                65536,
                0,
                std::ptr::null_mut(),
            )
        };

        if pipe == INVALID_HANDLE_VALUE {
            // Another instance already owns this pipe; forward our LaunchArgs to it.
            if try_connect_and_forward(&wide_name, args) {
                return SingleInstanceRole::Forwarded;
            }
            // Forwarding failed (stale/closing instance); fall through as a standalone listener.
            let (tx, rx) = mpsc::channel();
            drop(tx);
            return SingleInstanceRole::Primary(InstanceListener {
                rx,
                wake_ctx: Arc::new(Mutex::new(None)),
            });
        }

        let (tx, rx) = mpsc::channel();
        let wake_ctx: Arc<Mutex<Option<egui::Context>>> = Arc::new(Mutex::new(None));
        let wake_clone = Arc::clone(&wake_ctx);
        let server_pipe = OwnedHandle(pipe);

        let _ = std::thread::Builder::new()
            .name("mymd-ipc-server".to_owned())
            .spawn(move || {
                let server_pipe = server_pipe;
                let my_pid = unsafe { GetCurrentProcessId() };
                let pid_reply = format!("{my_pid}\n");
                loop {
                    let connected = unsafe { ConnectNamedPipe(server_pipe.0, std::ptr::null_mut()) };
                    let ok = connected != 0 || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
                    if ok {
                        if let Some(line) = read_line(server_pipe.0, 256 * 1024)
                            && let Ok(parsed) = serde_json::from_str::<LaunchArgs>(&line)
                        {
                            let _ = write_all(server_pipe.0, pid_reply.as_bytes());
                            if tx.send(parsed).is_err() {
                                unsafe {
                                    DisconnectNamedPipe(server_pipe.0);
                                }
                                break;
                            }
                            if let Ok(guard) = wake_clone.lock()
                                && let Some(ctx) = guard.as_ref()
                            {
                                ctx.request_repaint();
                            }
                        }
                        unsafe {
                            DisconnectNamedPipe(server_pipe.0);
                        }
                    } else {
                        break;
                    }
                }
            });

        SingleInstanceRole::Primary(InstanceListener { rx, wake_ctx })
    }
}

// ============================================================================
// Unix Domain Socket implementation (Linux / macOS)
// ============================================================================
#[cfg(not(windows))]
mod platform {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex};

    use super::{InstanceListener, SingleInstanceRole};
    use crate::launch::LaunchArgs;

    pub fn acquire_or_forward_named(endpoint: &str, args: &LaunchArgs) -> SingleInstanceRole {
        let sock_path = PathBuf::from(endpoint);
        if let Ok(mut stream) = UnixStream::connect(&sock_path) {
            if let Ok(mut payload) = serde_json::to_string(args) {
                payload.push('\n');
                if stream.write_all(payload.as_bytes()).is_ok() {
                    return SingleInstanceRole::Forwarded;
                }
            }
        }

        // Remove stale socket file if no listener answered.
        let _ = std::fs::remove_file(&sock_path);
        let Ok(listener) = UnixListener::bind(&sock_path) else {
            let (tx, rx) = mpsc::channel();
            drop(tx);
            return SingleInstanceRole::Primary(InstanceListener {
                rx,
                wake_ctx: Arc::new(Mutex::new(None)),
                socket_path: None,
            });
        };

        let (tx, rx) = mpsc::channel();
        let wake_ctx: Arc<Mutex<Option<egui::Context>>> = Arc::new(Mutex::new(None));
        let wake_clone = Arc::clone(&wake_ctx);

        let _ = std::thread::Builder::new()
            .name("mymd-ipc-server".to_owned())
            .spawn(move || {
                for incoming in listener.incoming().flatten() {
                    let mut reader = BufReader::new(incoming);
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_ok()
                        && let Ok(parsed) = serde_json::from_str::<LaunchArgs>(line.trim())
                    {
                        if tx.send(parsed).is_err() {
                            break;
                        }
                        if let Ok(guard) = wake_clone.lock()
                            && let Some(ctx) = guard.as_ref()
                        {
                            ctx.request_repaint();
                        }
                    }
                }
            });

        SingleInstanceRole::Primary(InstanceListener {
            rx,
            wake_ctx,
            socket_path: Some(sock_path),
        })
    }
}

pub fn acquire_or_forward_named(endpoint: &str, args: &LaunchArgs) -> SingleInstanceRole {
    platform::acquire_or_forward_named(endpoint, args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;

    #[test]
    fn ipc_forwards_launch_args_to_primary() {
        let unique = format!(
            "test-{}-{}",
            std::process::id(),
            crate::session::generate_session_tab_id()
        );
        #[cfg(windows)]
        let endpoint = format!(r"\\.\pipe\mymd-ipc-{unique}");
        #[cfg(not(windows))]
        let endpoint = std::env::temp_dir()
            .join(format!("mymd-ipc-{unique}.sock"))
            .to_string_lossy()
            .into_owned();

        let primary_args = LaunchArgs::default();
        let listener = match acquire_or_forward_named(&endpoint, &primary_args) {
            SingleInstanceRole::Primary(l) => l,
            SingleInstanceRole::Forwarded => panic!("expected primary role"),
        };

        let mut forwarded = LaunchArgs::default();
        forwarded.files = vec![PathBuf::from(r"C:\notes\a.md"), PathBuf::from(r"C:\notes\b.md")];
        forwarded.file = forwarded.files.first().cloned();
        forwarded.line = Some(42);
        forwarded.col = Some(7);

        match acquire_or_forward_named(&endpoint, &forwarded) {
            SingleInstanceRole::Forwarded => {}
            SingleInstanceRole::Primary(_) => panic!("expected forwarded role"),
        }

        // Wait briefly for the server thread to enqueue the received message.
        let mut received = Vec::new();
        for _ in 0..40 {
            received.extend(listener.drain());
            if !received.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        assert_eq!(received.len(), 1);
        assert_eq!(received[0], forwarded);
    }
}
