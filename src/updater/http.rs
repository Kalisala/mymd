//! Self-contained Windows-native WinHTTP client with safe Rust wrappers,
//! HTTPS redirect support, cooperative cancellation, magic-byte validation,
//! streaming SHA-256 verification, and progress reporting.

use std::io::Write;
use std::sync::atomic::AtomicBool;

use super::sha256::Sha256;

/// Parsed components of an HTTPS URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedHttpsUrl {
    pub host: String,
    pub port: u16,
    pub path_and_query: String,
}

/// Summary returned after a successful streaming download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadResult {
    pub bytes_written: u64,
    pub sha256_hex: String,
}

/// Parse and strictly validate an `https://` URL.
pub fn parse_https_url(url: &str) -> Result<ParsedHttpsUrl, String> {
    let trimmed = url.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("HTTPS://"))
        .ok_or_else(|| "Only HTTPS URLs are allowed for updates.".to_owned())?;

    if rest.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("Update URL contains invalid whitespace or control characters.".to_owned());
    }

    // Strip any `#fragment`
    let without_fragment = rest.split('#').next().unwrap_or(rest);

    let (authority, path_and_query) = match without_fragment.find(['/', '?']) {
        Some(idx) => {
            let auth = &without_fragment[..idx];
            let tail = &without_fragment[idx..];
            let pq = if tail.starts_with('/') {
                tail.to_owned()
            } else {
                format!("/{tail}")
            };
            (auth, pq)
        }
        None => (without_fragment, "/".to_owned()),
    };

    if authority.is_empty() || authority.contains('@') {
        return Err("Update URL has an invalid host authority.".to_owned());
    }

    let (host, port) = if let Some(colon) = authority.rfind(':') {
        let host_part = &authority[..colon];
        let port_part = &authority[colon + 1..];
        let parsed_port = port_part
            .parse::<u16>()
            .map_err(|_| "Update URL has an invalid port number.".to_owned())?;
        if parsed_port == 0 {
            return Err("Update URL port cannot be 0.".to_owned());
        }
        (host_part, parsed_port)
    } else {
        (authority, 443u16)
    };

    if host.is_empty()
        || host.starts_with('.')
        || host.ends_with('.')
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return Err("Update URL contains an invalid hostname.".to_owned());
    }

    Ok(ParsedHttpsUrl {
        host: host.to_ascii_lowercase(),
        port,
        path_and_query,
    })
}

/// Allowlist of trusted GitHub Releases download hosts.
pub fn is_allowed_download_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    matches!(
        h.as_str(),
        "github.com"
            | "api.github.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
            | "github-releases.githubusercontent.com"
    )
}

/// Validate initial magic bytes (e.g. MSI OLE header) and return a clear diagnostic if
/// the server returned an HTML error page instead of the installer binary.
pub fn validate_magic_prefix(prefix: &[u8], expected: &[u8]) -> Result<(), String> {
    if prefix.len() >= expected.len() && &prefix[..expected.len()] == expected {
        return Ok(());
    }

    let trimmed = std::str::from_utf8(prefix).unwrap_or("").trim_start();
    if trimmed.starts_with("<!")
        || trimmed.starts_with("<html")
        || trimmed.starts_with("<HTML")
        || trimmed.starts_with('<')
    {
        return Err(
            "Update server returned a web page instead of the installer (check release URL or network settings)."
                .to_owned(),
        );
    }

    Err("Downloaded file does not have a valid Windows Installer (.msi) header.".to_owned())
}

/// Fetch a UTF-8 text/JSON payload over HTTPS via WinHTTP.
pub fn get_text(url: &str, user_agent: &str, max_bytes: usize) -> Result<String, String> {
    let parsed = parse_https_url(url)?;
    let extra_headers = (parsed.host == "api.github.com")
        .then_some("Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n");
    let cancel = AtomicBool::new(false);
    let mut buf = Vec::with_capacity(4096);
    download_parsed_to_writer(
        &parsed,
        user_agent,
        extra_headers,
        max_bytes as u64,
        None,
        &cancel,
        &mut buf,
        |_, _| {},
    )?;
    String::from_utf8(buf).map_err(|_| "Update server returned invalid UTF-8.".to_owned())
}

/// Stream an HTTPS response into `out` via WinHTTP, optionally checking leading magic bytes,
/// computing SHA-256 on the fly, honoring `cancel`, and reporting `(downloaded, total)` progress.
pub fn download_to_writer<W: Write>(
    url: &str,
    user_agent: &str,
    max_bytes: u64,
    expected_magic: Option<&[u8]>,
    cancel: &AtomicBool,
    out: &mut W,
    on_progress: impl FnMut(u64, Option<u64>),
) -> Result<DownloadResult, String> {
    let parsed = parse_https_url(url)?;
    download_parsed_to_writer(
        &parsed,
        user_agent,
        None,
        max_bytes,
        expected_magic,
        cancel,
        out,
        on_progress,
    )
}

fn download_parsed_to_writer<W: Write>(
    parsed: &ParsedHttpsUrl,
    user_agent: &str,
    extra_headers: Option<&str>,
    max_bytes: u64,
    expected_magic: Option<&[u8]>,
    cancel: &AtomicBool,
    out: &mut W,
    on_progress: impl FnMut(u64, Option<u64>),
) -> Result<DownloadResult, String> {
    #[cfg(windows)]
    {
        winhttp::download_https(
            parsed,
            user_agent,
            extra_headers,
            max_bytes,
            expected_magic,
            cancel,
            out,
            on_progress,
        )
    }
    #[cfg(not(windows))]
    {
        let _ = (
            parsed,
            user_agent,
            extra_headers,
            max_bytes,
            expected_magic,
            cancel,
            out,
            on_progress,
        );
        Err("Automatic updates are only supported on Windows.".to_owned())
    }
}

#[cfg(windows)]
mod winhttp {
    use std::ffi::c_void;
    use std::io::Write;
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::{DownloadResult, ParsedHttpsUrl, Sha256, validate_magic_prefix};

    type HINTERNET = *mut c_void;
    type BOOL = i32;

    const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: u32 = 0;
    const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;

    const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;

    const WINHTTP_OPTION_REDIRECT_POLICY: u32 = 88;
    const WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP: u32 = 1;

    const WINHTTP_QUERY_CONTENT_LENGTH: u32 = 5;
    const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
    const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;

    const READ_CHUNK_SIZE: usize = 64 * 1024;

    #[link(name = "winhttp")]
    unsafe extern "system" {
        fn WinHttpOpen(
            psz_agent_w: *const u16,
            dw_access_type: u32,
            psz_proxy_w: *const u16,
            psz_proxy_bypass_w: *const u16,
            dw_flags: u32,
        ) -> HINTERNET;

        fn WinHttpSetTimeouts(
            h_internet: HINTERNET,
            n_resolve_timeout: i32,
            n_connect_timeout: i32,
            n_send_timeout: i32,
            n_receive_timeout: i32,
        ) -> BOOL;

        fn WinHttpConnect(
            h_session: HINTERNET,
            pswz_server_name: *const u16,
            n_server_port: u16,
            dw_reserved: u32,
        ) -> HINTERNET;

        fn WinHttpOpenRequest(
            h_connect: HINTERNET,
            pwsz_verb: *const u16,
            pwsz_object_name: *const u16,
            pwsz_version: *const u16,
            pwsz_referrer: *const u16,
            ppwsz_accept_types: *const *const u16,
            dw_flags: u32,
        ) -> HINTERNET;

        fn WinHttpSetOption(
            h_internet: HINTERNET,
            dw_option: u32,
            lp_buffer: *const c_void,
            dw_buffer_length: u32,
        ) -> BOOL;

        fn WinHttpSendRequest(
            h_request: HINTERNET,
            lpsz_headers: *const u16,
            dw_headers_length: u32,
            lp_optional: *mut c_void,
            dw_optional_length: u32,
            dw_total_length: u32,
            dw_context: usize,
        ) -> BOOL;

        fn WinHttpReceiveResponse(h_request: HINTERNET, lp_reserved: *mut c_void) -> BOOL;

        fn WinHttpQueryHeaders(
            h_request: HINTERNET,
            dw_info_level: u32,
            pwsz_name: *const u16,
            lp_buffer: *mut c_void,
            lpdw_buffer_length: *mut u32,
            lpdw_index: *mut u32,
        ) -> BOOL;

        fn WinHttpQueryDataAvailable(
            h_request: HINTERNET,
            lpdw_number_of_bytes_available: *mut u32,
        ) -> BOOL;

        fn WinHttpReadData(
            h_request: HINTERNET,
            lp_buffer: *mut c_void,
            dw_number_of_bytes_to_read: u32,
            lpdw_number_of_bytes_read: *mut u32,
        ) -> BOOL;

        fn WinHttpCloseHandle(h_internet: HINTERNET) -> BOOL;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLastError() -> u32;
    }

    struct Handle(HINTERNET);

    impl Handle {
        fn new(raw: HINTERNET, context: &str) -> Result<Self, String> {
            if raw.is_null() {
                Err(win_err(context))
            } else {
                Ok(Self(raw))
            }
        }

        fn raw(&self) -> HINTERNET {
            self.0
        }
    }

    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn win_err(context: &str) -> String {
        let code = unsafe { GetLastError() };
        format!("{context} (WinHTTP error {code})")
    }

    fn query_status_code(request: HINTERNET) -> Result<u32, String> {
        let mut status: u32 = 0;
        let mut len = std::mem::size_of::<u32>() as u32;
        let ok = unsafe {
            WinHttpQueryHeaders(
                request,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                ptr::null(),
                (&mut status as *mut u32).cast::<c_void>(),
                &mut len,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            Err(win_err("Failed to query HTTP status code"))
        } else {
            Ok(status)
        }
    }

    fn query_content_length(request: HINTERNET) -> Option<u64> {
        let mut wide_buf = [0u16; 32];
        let mut byte_len = (wide_buf.len() * std::mem::size_of::<u16>()) as u32;
        let ok = unsafe {
            WinHttpQueryHeaders(
                request,
                WINHTTP_QUERY_CONTENT_LENGTH,
                ptr::null(),
                wide_buf.as_mut_ptr().cast::<c_void>(),
                &mut byte_len,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return None;
        }
        let units = (byte_len as usize) / std::mem::size_of::<u16>();
        let text = String::from_utf16_lossy(&wide_buf[..units.min(wide_buf.len())]);
        text.trim_matches('\0').trim().parse::<u64>().ok()
    }

    pub fn download_https<W: Write>(
        parsed: &ParsedHttpsUrl,
        user_agent: &str,
        extra_headers: Option<&str>,
        max_bytes: u64,
        expected_magic: Option<&[u8]>,
        cancel: &AtomicBool,
        out: &mut W,
        mut on_progress: impl FnMut(u64, Option<u64>),
    ) -> Result<DownloadResult, String> {
        if cancel.load(Ordering::Relaxed) {
            return Err("Download cancelled.".to_owned());
        }

        let agent_w = to_wide_null(user_agent);
        let raw_session = unsafe {
            let h = WinHttpOpen(
                agent_w.as_ptr(),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                ptr::null(),
                ptr::null(),
                0,
            );
            if h.is_null() {
                WinHttpOpen(
                    agent_w.as_ptr(),
                    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                    ptr::null(),
                    ptr::null(),
                    0,
                )
            } else {
                h
            }
        };
        let session = Handle::new(raw_session, "Failed to open WinHTTP session")?;

        unsafe {
            let _ = WinHttpSetTimeouts(session.raw(), 10_000, 15_000, 15_000, 30_000);
        }

        let host_w = to_wide_null(&parsed.host);
        let connect = Handle::new(
            unsafe { WinHttpConnect(session.raw(), host_w.as_ptr(), parsed.port, 0) },
            "Failed to connect to update host",
        )?;

        let verb_w = to_wide_null("GET");
        let path_w = to_wide_null(&parsed.path_and_query);
        let request = Handle::new(
            unsafe {
                WinHttpOpenRequest(
                    connect.raw(),
                    verb_w.as_ptr(),
                    path_w.as_ptr(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    WINHTTP_FLAG_SECURE,
                )
            },
            "Failed to create HTTPS request",
        )?;

        // Follow HTTPS->HTTPS redirects (needed for GitHub Releases asset CDN redirects),
        // while refusing any HTTPS->HTTP downgrade.
        let redirect_policy = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;
        unsafe {
            let _ = WinHttpSetOption(
                request.raw(),
                WINHTTP_OPTION_REDIRECT_POLICY,
                (&redirect_policy as *const u32).cast::<c_void>(),
                std::mem::size_of::<u32>() as u32,
            );
        }

        if cancel.load(Ordering::Relaxed) {
            return Err("Download cancelled.".to_owned());
        }

        let headers_w = extra_headers.filter(|h| !h.is_empty()).map(to_wide_null);
        let (headers_ptr, headers_len) = match &headers_w {
            Some(buf) => (buf.as_ptr(), buf.len().saturating_sub(1) as u32),
            None => (ptr::null(), 0),
        };

        let sent = unsafe {
            WinHttpSendRequest(
                request.raw(),
                headers_ptr,
                headers_len,
                ptr::null_mut(),
                0,
                0,
                0,
            )
        };
        if sent == 0 {
            return Err(win_err("Failed to send HTTPS request"));
        }

        let received = unsafe { WinHttpReceiveResponse(request.raw(), ptr::null_mut()) };
        if received == 0 {
            return Err(win_err("Failed to receive HTTPS response"));
        }

        let status = query_status_code(request.raw())?;
        if !(200..300).contains(&status) {
            return Err(match status {
                403 => "Update server returned HTTP 403 (GitHub API rate limit or access denied)."
                    .to_owned(),
                404 => "Update server returned HTTP 404 (no published release found).".to_owned(),
                _ => format!("Update server returned HTTP {status}."),
            });
        }

        let content_length = query_content_length(request.raw());
        if let Some(len) = content_length
            && len > max_bytes
        {
            return Err(format!(
                "Update payload ({len} bytes) exceeds maximum allowed size ({max_bytes} bytes)."
            ));
        }

        on_progress(0, content_length);

        let mut chunk = vec![0u8; READ_CHUNK_SIZE];
        let mut hasher = Sha256::new();
        let mut total_written: u64 = 0;
        let mut magic_checked = expected_magic.is_none();
        let mut magic_buf: Vec<u8> = Vec::new();

        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err("Download cancelled.".to_owned());
            }

            let mut available: u32 = 0;
            let avail_ok = unsafe { WinHttpQueryDataAvailable(request.raw(), &mut available) };
            if avail_ok == 0 {
                return Err(win_err("Failed while checking response data"));
            }
            if available == 0 {
                break;
            }

            let to_read = (available as usize).min(chunk.len()) as u32;
            let mut bytes_read: u32 = 0;
            let read_ok = unsafe {
                WinHttpReadData(
                    request.raw(),
                    chunk.as_mut_ptr().cast::<c_void>(),
                    to_read,
                    &mut bytes_read,
                )
            };
            if read_ok == 0 {
                return Err(win_err("Failed while reading response data"));
            }
            if bytes_read == 0 {
                break;
            }

            let slice = &chunk[..bytes_read as usize];
            total_written = total_written.saturating_add(slice.len() as u64);
            if total_written > max_bytes {
                return Err(format!(
                    "Update download exceeded maximum allowed size ({max_bytes} bytes)."
                ));
            }

            if !magic_checked
                && let Some(expected) = expected_magic
            {
                let needed = expected.len().saturating_sub(magic_buf.len());
                let take = needed.min(slice.len());
                magic_buf.extend_from_slice(&slice[..take]);
                if magic_buf.len() >= expected.len() {
                    validate_magic_prefix(&magic_buf, expected)?;
                    magic_checked = true;
                }
            }

            hasher.update(slice);
            out.write_all(slice)
                .map_err(|err| format!("Failed to write downloaded update: {err}"))?;
            on_progress(total_written, content_length);
        }

        if !magic_checked
            && let Some(expected) = expected_magic
        {
            validate_magic_prefix(&magic_buf, expected)?;
        }

        out.flush()
            .map_err(|err| format!("Failed to flush downloaded update: {err}"))?;

        Ok(DownloadResult {
            bytes_written: total_written,
            sha256_hex: hasher.finalize_hex(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_https_urls() {
        let parsed =
            parse_https_url("https://api.github.com/repos/Kalisala/mymd/releases/latest").unwrap();
        assert_eq!(parsed.host, "api.github.com");
        assert_eq!(parsed.port, 443);
        assert_eq!(
            parsed.path_and_query,
            "/repos/Kalisala/mymd/releases/latest"
        );

        let with_port = parse_https_url("https://Example.COM:8443/feed#ignored").unwrap();
        assert_eq!(with_port.host, "example.com");
        assert_eq!(with_port.port, 8443);
        assert_eq!(with_port.path_and_query, "/feed");
    }

    #[test]
    fn rejects_non_https_and_malformed_urls() {
        assert!(parse_https_url("http://api.github.com/repos/Kalisala/mymd/releases/latest").is_err());
        assert!(parse_https_url("file:///C:/evil.msi").is_err());
        assert!(parse_https_url("https://user:pass@github.com/x").is_err());
        assert!(parse_https_url("https://github.com/path with space").is_err());
        assert!(parse_https_url("https://").is_err());
    }

    #[test]
    fn allowlists_github_download_hosts() {
        assert!(is_allowed_download_host("github.com"));
        assert!(is_allowed_download_host("GITHUB.COM"));
        assert!(is_allowed_download_host("api.github.com"));
        assert!(is_allowed_download_host("objects.githubusercontent.com"));
        assert!(is_allowed_download_host("release-assets.githubusercontent.com"));
        assert!(is_allowed_download_host("github-releases.githubusercontent.com"));
        assert!(!is_allowed_download_host("drive.usercontent.google.com"));
        assert!(!is_allowed_download_host("evil-github.com"));
        assert!(!is_allowed_download_host("example.org"));
    }

    #[test]
    fn validates_msi_magic_and_detects_html() {
        let msi_header = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
        assert!(validate_magic_prefix(&msi_header, &msi_header).is_ok());

        let html_err = validate_magic_prefix(b"<!DOCTYPE html><html>", &msi_header).unwrap_err();
        assert!(html_err.contains("web page"));

        let garbage_err = validate_magic_prefix(b"NOT_AN_MSI", &msi_header).unwrap_err();
        assert!(garbage_err.contains("header"));
    }
}
