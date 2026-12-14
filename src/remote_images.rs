//! Loads `http(s)` preview images with the system `curl`, so MyMD ships no HTTP or TLS stack of
//! its own (egui's built-in HTTP loader adds about 1.5 MB to the binary). TLS and the trusted
//! certificates come from the OS. Windows 10 1803 and later ship `curl.exe` in System32, and
//! macOS and most Linux distributions have `curl` too.
//!
//! The preview only asks for remote images when "Load Remote Images" is on, so with the
//! default settings nothing here runs.

use std::collections::HashMap;
use std::io::Read as _;
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex as StdMutex};
use std::task::Poll;

use egui::load::{
    Bytes, BytesLoadResult, BytesLoader, BytesPoll, ImageLoadResult, ImageLoader, ImagePoll,
    LoadError, SizeHint,
};
use egui::mutex::Mutex;
use egui::{ColorImage, Context};

/// Largest download accepted, in bytes.
const MAX_BYTES: u64 = 20 * 1024 * 1024;
/// Whole-transfer timeout, in seconds.
const MAX_SECONDS: &str = "30";
/// At most this many `curl` processes run at once (a README can have dozens of badges).
const MAX_CONCURRENT: usize = 4;

const SVG_MIME: &str = "image/svg+xml";

/// Registers the remote loaders on `ctx`. Call once, after `egui_extras::install_image_loaders`,
/// so the SVG loader here is asked before the generic ones.
pub fn install(ctx: &Context) {
    if !ctx.is_loader_installed(CurlLoader::ID) {
        ctx.add_bytes_loader(Arc::new(CurlLoader::default()));
    }
    if !ctx.is_loader_installed(RemoteSvgLoader::ID) {
        ctx.add_image_loader(Arc::new(RemoteSvgLoader::default()));
    }
}

pub fn is_remote_uri(uri: &str) -> bool {
    let head = uri.get(..8).unwrap_or(uri).to_ascii_lowercase();
    head.starts_with("http://") || head.starts_with("https://")
}

// ---------------------------------------------------------------------------------------------
// Bytes: fetch with curl
// ---------------------------------------------------------------------------------------------

#[derive(Clone)]
struct Fetched {
    bytes: Arc<[u8]>,
    mime: Option<String>,
}

type Entry = Poll<Result<Fetched, String>>;

#[derive(Default)]
pub struct CurlLoader {
    cache: Arc<Mutex<HashMap<String, Entry>>>,
}

impl CurlLoader {
    pub const ID: &'static str = egui::generate_loader_id!(CurlLoader);
}

impl BytesLoader for CurlLoader {
    fn id(&self) -> &str {
        Self::ID
    }

    fn load(&self, ctx: &Context, uri: &str) -> BytesLoadResult {
        if !is_remote_uri(uri) {
            return Err(LoadError::NotSupported);
        }

        let mut cache = self.cache.lock();
        if let Some(entry) = cache.get(uri) {
            return match entry.clone() {
                Poll::Ready(Ok(file)) => Ok(BytesPoll::Ready {
                    size: None,
                    bytes: Bytes::Shared(file.bytes),
                    mime: file.mime,
                }),
                Poll::Ready(Err(err)) => Err(LoadError::Loading(err)),
                Poll::Pending => Ok(BytesPoll::Pending { size: None }),
            };
        }
        cache.insert(uri.to_owned(), Poll::Pending);
        drop(cache);

        let uri = uri.to_owned();
        let ctx = ctx.clone();
        let cache = Arc::clone(&self.cache);
        let spawned = std::thread::Builder::new()
            .name("mymd-remote-image".to_owned())
            .spawn(move || {
                let result = {
                    let _permit = Permit::acquire();
                    fetch(&uri)
                };
                let still_wanted = {
                    let mut cache = cache.lock();
                    match cache.get_mut(&uri) {
                        Some(entry) => {
                            *entry = Poll::Ready(result);
                            true
                        }
                        // Forgotten while loading.
                        None => false,
                    }
                };
                if still_wanted {
                    ctx.request_repaint();
                }
            });
        if let Err(err) = spawned {
            return Err(LoadError::Loading(format!("could not start download: {err}")));
        }
        Ok(BytesPoll::Pending { size: None })
    }

    fn forget(&self, uri: &str) {
        self.cache.lock().remove(uri);
    }

    fn forget_all(&self) {
        self.cache.lock().clear();
    }

    fn byte_size(&self) -> usize {
        self.cache
            .lock()
            .values()
            .map(|entry| match entry {
                Poll::Ready(Ok(file)) => file.bytes.len() + file.mime.as_ref().map_or(0, String::len),
                Poll::Ready(Err(err)) => err.len(),
                Poll::Pending => 0,
            })
            .sum()
    }

    fn has_pending(&self) -> bool {
        self.cache.lock().values().any(Poll::is_pending)
    }
}

/// A slot in the global limit on concurrent `curl` processes, released on drop.
struct Permit;

static SLOTS: (StdMutex<usize>, Condvar) = (StdMutex::new(0), Condvar::new());

impl Permit {
    fn acquire() -> Self {
        let (lock, cvar) = &SLOTS;
        let mut running = lock.lock().unwrap_or_else(|e| e.into_inner());
        while *running >= MAX_CONCURRENT {
            running = cvar.wait(running).unwrap_or_else(|e| e.into_inner());
        }
        *running += 1;
        Permit
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let (lock, cvar) = &SLOTS;
        let mut running = lock.lock().unwrap_or_else(|e| e.into_inner());
        *running = running.saturating_sub(1);
        cvar.notify_one();
    }
}

fn curl_program() -> std::path::PathBuf {
    #[cfg(windows)]
    {
        // Use the copy Windows ships rather than whatever `curl` comes first on PATH.
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let system = std::path::Path::new(&root).join("System32").join("curl.exe");
        if system.is_file() {
            return system;
        }
        "curl.exe".into()
    }
    #[cfg(not(windows))]
    {
        "curl".into()
    }
}

/// The arguments for one download. The URL is passed with `--url`, never as a bare argument, and
/// only `http`/`https` are allowed, including on redirects.
fn curl_args(url: &str) -> Vec<String> {
    [
        "--silent",
        "--show-error",
        "--fail",
        "--location",
        "--max-redirs",
        "5",
        "--proto",
        "=http,https",
        "--proto-redir",
        "=http,https",
        "--globoff",
        "--max-time",
        MAX_SECONDS,
        "--max-filesize",
        &MAX_BYTES.to_string(),
        "--url",
        url,
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

fn fetch(url: &str) -> Result<Fetched, String> {
    if !is_remote_uri(url) {
        return Err(format!("not an http(s) URL: {url}"));
    }
    let mut command = Command::new(curl_program());
    command
        .args(curl_args(url))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = command.spawn().map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            "remote images need curl, which was not found".to_owned()
        } else {
            format!("could not run curl: {err}")
        }
    })?;

    // Read at most one byte past the limit, in case curl could not enforce it (no
    // Content-Length), then wait for curl to finish.
    let mut bytes = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        stdout
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|err| format!("reading the download failed: {err}"))?;
    }
    if bytes.len() as u64 > MAX_BYTES {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("{url}: larger than {} MB", MAX_BYTES / (1024 * 1024)));
    }
    let output = child
        .wait_with_output()
        .map_err(|err| format!("curl failed: {err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let reason = stderr.trim();
        return Err(if reason.is_empty() {
            format!("{url}: curl exited with {}", output.status)
        } else {
            format!("{url}: {reason}")
        });
    }

    let mime = sniff_svg(&bytes).then(|| SVG_MIME.to_owned());
    Ok(Fetched {
        bytes: bytes.into(),
        mime,
    })
}

/// True when the bytes look like an SVG document. Raster formats need no MIME type: the image
/// decoder recognises them from their content.
fn sniff_svg(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(1024)];
    let text = String::from_utf8_lossy(head);
    let text = text.trim_start_matches('\u{feff}').trim_start();
    (text.starts_with("<svg") || text.starts_with("<?xml") || text.starts_with("<!--"))
        && text.contains("<svg")
}

// ---------------------------------------------------------------------------------------------
// Images: SVG served without a `.svg` extension
// ---------------------------------------------------------------------------------------------

/// egui_extras' SVG loader only takes URIs ending in `.svg`, but badge services such as
/// shields.io serve SVG from extensionless URLs. This loader decodes those by content.
/// Decoded images per URI, one per size the UI asked for.
type SvgCache = HashMap<String, HashMap<SizeHint, Result<Arc<ColorImage>, String>>>;

#[derive(Default)]
pub struct RemoteSvgLoader {
    cache: Mutex<SvgCache>,
}

impl RemoteSvgLoader {
    pub const ID: &'static str = egui::generate_loader_id!(RemoteSvgLoader);
}

impl ImageLoader for RemoteSvgLoader {
    fn id(&self) -> &str {
        Self::ID
    }

    fn load(&self, ctx: &Context, uri: &str, size_hint: SizeHint) -> ImageLoadResult {
        if !is_remote_uri(uri) || egui::load::has_extension(uri, "svg") {
            return Err(LoadError::NotSupported);
        }
        if let Some(result) = self
            .cache
            .lock()
            .get(uri)
            .and_then(|bucket| bucket.get(&size_hint))
        {
            return match result {
                Ok(image) => Ok(ImagePoll::Ready {
                    image: Arc::clone(image),
                }),
                Err(err) => Err(LoadError::Loading(err.clone())),
            };
        }

        match ctx.try_load_bytes(uri) {
            Ok(BytesPoll::Ready { bytes, mime, .. }) => {
                if mime.as_deref() != Some(SVG_MIME) {
                    return Err(LoadError::NotSupported);
                }
                let result = decode_svg(&bytes, size_hint).map(Arc::new);
                self.cache
                    .lock()
                    .entry(uri.to_owned())
                    .or_default()
                    .insert(size_hint, result.clone());
                match result {
                    Ok(image) => Ok(ImagePoll::Ready { image }),
                    Err(err) => Err(LoadError::Loading(err)),
                }
            }
            Ok(BytesPoll::Pending { size }) => Ok(ImagePoll::Pending { size }),
            Err(err) => Err(err),
        }
    }

    fn forget(&self, uri: &str) {
        self.cache.lock().remove(uri);
    }

    fn forget_all(&self) {
        self.cache.lock().clear();
    }

    fn byte_size(&self) -> usize {
        self.cache
            .lock()
            .values()
            .flat_map(HashMap::values)
            .map(|result| match result {
                Ok(image) => image.pixels.len() * std::mem::size_of::<egui::Color32>(),
                Err(err) => err.len(),
            })
            .sum()
    }
}

fn decode_svg(bytes: &[u8], size_hint: SizeHint) -> Result<ColorImage, String> {
    let text = String::from_utf8_lossy(bytes);
    let options = resvg::usvg::Options {
        // Badge text needs fonts; reuse the curated database the Mermaid renderer loads.
        fontdb: Arc::clone(crate::preview::mermaid::shared_fontdb_for_svg(&text)),
        ..Default::default()
    };
    egui_extras::image::load_svg_bytes_with_size(bytes, size_hint, &options)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_http_and_https_are_remote() {
        assert!(is_remote_uri("https://img.shields.io/badge/a-b-blue"));
        assert!(is_remote_uri("HTTP://example.com/x.png"));
        assert!(!is_remote_uri("file:///C:/x.png"));
        assert!(!is_remote_uri("ftp://example.com/x.png"));
        assert!(!is_remote_uri("data:image/png;base64,AAAA"));
    }

    #[test]
    fn url_is_passed_as_an_option_value_with_protocols_pinned() {
        let args = curl_args("https://example.com/a b.png");
        let url_flag = args.iter().position(|a| a == "--url").expect("--url");
        assert_eq!(args[url_flag + 1], "https://example.com/a b.png");
        assert_eq!(url_flag + 2, args.len());
        let proto = args.iter().position(|a| a == "--proto").expect("--proto");
        assert_eq!(args[proto + 1], "=http,https");
        assert!(args.iter().any(|a| a == "--proto-redir"));
        assert!(args.iter().any(|a| a == "--globoff"));
    }

    #[test]
    fn svg_is_recognised_by_content() {
        assert!(sniff_svg(b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>"));
        assert!(sniff_svg(b"\xef\xbb\xbf <?xml version=\"1.0\"?>\n<svg></svg>"));
        assert!(!sniff_svg(b"\x89PNG\r\n\x1a\n"));
        assert!(!sniff_svg(b"<html><body>404</body></html>"));
    }
}
