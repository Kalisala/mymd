//! Non-blocking Google Drive / Google Apps Script auto-updater using Windows-native WinHTTP.
//!
//! Startup behavior:
//! - Construction (`UpdaterController::new()`) performs zero I/O and spawns zero threads.
//! - Startup checks and temp-folder cleanup are deferred until after the app has rendered
//!   and loaded its initial file, then execute strictly off the UI thread.
//! - The `egui` render loop only drains `mpsc::Receiver::try_recv()`, never blocking.

pub mod http;
pub mod sha256;

use std::fmt;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::model::{AppConfig, PendingUpdateRecord};

/// Deployed Google Apps Script Web App `/exec` URL serving the latest MyMD release
/// manifest from Google Drive.
///
/// You can also override it at runtime without recompiling by setting `"update_feed_url"`
/// in `%APPDATA%\mymd\config.json`.
pub const DEFAULT_UPDATE_FEED_URL: &str = "https://script.google.com/macros/s/AKfycbw2ZSHZrXNbkOtpc9c39FIcEgGsKdIX291oRuV1HHQ_M53viNUxzue40To6urIYkmIOQw/exec";

/// Current compiled package version (matches Cargo.toml and WiX MSI version).
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Throttle automatic startup checks to once every 24 hours.
pub const AUTO_CHECK_INTERVAL_SECS: u64 = 24 * 60 * 60;

/// Delay after app launch before dispatching any background update work so startup
/// and initial document loading are never affected.
pub const STARTUP_CHECK_DELAY: Duration = Duration::from_secs(2);

/// How long the subtle "Up to date" status indicator remains visible in the bottom
/// status bar before quietly clearing back to idle.
pub const UP_TO_DATE_DISPLAY_DURATION: Duration = Duration::from_secs(8);

/// Windows Installer (OLE Compound File) magic header.
pub const MSI_MAGIC_HEADER: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

/// Maximum JSON manifest size accepted from Apps Script (256 KiB).
const MAX_MANIFEST_BYTES: usize = 256 * 1024;

/// Maximum MSI download size accepted (100 MiB).
const MAX_MSI_BYTES: u64 = 100 * 1024 * 1024;

/// Minimum progress delta between UI repaint notifications during MSI download.
const PROGRESS_REPORT_STEP_BYTES: u64 = 32 * 1024;

/// Return the architecture label matching `wix/build-msi.ps1`.
pub const fn current_arch() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else if cfg!(target_arch = "x86") {
        "x86"
    } else {
        "x86_64"
    }
}

/// Simple `major.minor.patch` semantic version comparator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl SemVer {
    pub fn parse(input: &str) -> Option<Self> {
        let trimmed = input.trim();
        let without_v = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);
        let core = without_v.split(['-', '+']).next()?;
        let mut parts = core.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch = parts.next()?.parse::<u64>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
        })
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// JSON payload returned by the Google Apps Script Web App.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct UpdateManifest {
    pub version: String,
    #[serde(default)]
    pub arch: String,
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default)]
    pub sha256: String,
    pub download_url: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub published_at: String,
}

#[derive(Debug, Deserialize)]
struct FeedErrorEnvelope {
    error: String,
}

/// Parse an Apps Script JSON response into an `UpdateManifest` (or surface an `{ "error": ... }` envelope).
pub fn parse_manifest_json(raw: &str) -> Result<UpdateManifest, String> {
    let raw = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
    if let Ok(err_env) = serde_json::from_str::<FeedErrorEnvelope>(raw)
        && !err_env.error.trim().is_empty()
    {
        return Err(err_env.error);
    }

    let manifest: UpdateManifest = serde_json::from_str(raw)
        .map_err(|err| format!("Invalid update manifest JSON: {err}"))?;

    if SemVer::parse(&manifest.version).is_none() {
        return Err(format!(
            "Update manifest contains an invalid version: '{}'",
            manifest.version
        ));
    }
    if !is_valid_sha256_hex(&manifest.sha256) {
        return Err("Update manifest is missing a valid SHA-256 checksum.".to_owned());
    }
    let parsed_url = http::parse_https_url(&manifest.download_url)?;
    if !http::is_allowed_download_host(&parsed_url.host) {
        return Err(format!(
            "Refusing update download from untrusted host '{}'.",
            parsed_url.host
        ));
    }

    Ok(manifest)
}

pub fn is_valid_sha256_hex(s: &str) -> bool {
    let trimmed = s.trim();
    trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Determine whether `candidate` is strictly newer than `current`.
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (SemVer::parse(current), SemVer::parse(candidate)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

/// Resolve the active Apps Script feed URL from config override or compiled default.
pub fn effective_feed_url(config: &AppConfig) -> Option<String> {
    config
        .update_feed_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let d = DEFAULT_UPDATE_FEED_URL.trim();
            (!d.is_empty()).then_some(d)
        })
        .map(ToOwned::to_owned)
}

/// Append `?arch=<arch>` (or `&arch=<arch>`) to the Apps Script feed URL.
pub fn build_feed_request_url(base_url: &str, arch: &str) -> String {
    let sep = if base_url.contains('?') { '&' } else { '?' };
    format!("{base_url}{sep}arch={arch}")
}

/// Current UI-facing state of the updater.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateState {
    Idle,
    Checking {
        manual: bool,
    },
    UpToDate,
    Available(UpdateManifest),
    Downloading {
        manifest: UpdateManifest,
        downloaded: u64,
        total: Option<u64>,
    },
    ReadyToInstall {
        manifest: UpdateManifest,
        msi_path: PathBuf,
    },
    Installing {
        version: String,
    },
    Succeeded {
        from_version: String,
        to_version: String,
        notes: String,
    },
    Error {
        message: String,
        retry_manifest: Option<UpdateManifest>,
    },
}

/// One-shot subtle toast notifications emitted by `UpdaterController::poll` / `check_now`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateNotice {
    UpToDate,
    FeedNotConfigured,
    DownloadCancelled,
}

enum UpdateEvent {
    CheckSucceeded {
        manual: bool,
        manifest: UpdateManifest,
    },
    CheckFailed {
        manual: bool,
        error: String,
    },
    DownloadProgress {
        downloaded: u64,
        total: Option<u64>,
    },
    DownloadSucceeded {
        manifest: UpdateManifest,
        msi_path: PathBuf,
    },
    DownloadCancelled {
        manifest: UpdateManifest,
    },
    DownloadFailed {
        manifest: UpdateManifest,
        error: String,
    },
}

/// Non-blocking controller stored inside `MyMdApp`.
pub struct UpdaterController {
    state: UpdateState,
    toast_dismissed: bool,
    show_notes_modal: bool,
    up_to_date_since: Option<(Instant, bool)>,
    startup_started_at: Instant,
    startup_check_dispatched: bool,
    startup_repaint_scheduled: bool,
    rx: Option<Receiver<UpdateEvent>>,
    cancel_flag: Option<Arc<AtomicBool>>,
}

impl Default for UpdaterController {
    fn default() -> Self {
        Self::new()
    }
}

impl UpdaterController {
    /// Create a new updater controller without performing any I/O or spawning any threads.
    pub fn new() -> Self {
        Self {
            state: UpdateState::Idle,
            toast_dismissed: false,
            show_notes_modal: false,
            up_to_date_since: None,
            startup_started_at: Instant::now(),
            startup_check_dispatched: false,
            startup_repaint_scheduled: false,
            rx: None,
            cancel_flag: None,
        }
    }

    pub fn state(&self) -> &UpdateState {
        &self.state
    }

    pub fn is_checking(&self) -> bool {
        matches!(self.state, UpdateState::Checking { .. })
    }

    pub fn is_downloading(&self) -> bool {
        matches!(self.state, UpdateState::Downloading { .. })
    }

    pub fn is_updating(&self) -> bool {
        matches!(
            self.state,
            UpdateState::Downloading { .. } | UpdateState::Installing { .. }
        )
    }

    pub fn is_busy(&self) -> bool {
        self.is_checking() || self.is_updating()
    }

    /// Whether the interactive floating update toast card should be shown above the status bar.
    /// Checking and UpToDate stay subtle in the status bar (plus an auto-fading info toast for UpToDate).
    pub fn should_show_update_toast(&self) -> bool {
        if self.toast_dismissed {
            return false;
        }
        matches!(
            self.state,
            UpdateState::Available(_)
                | UpdateState::Downloading { .. }
                | UpdateState::ReadyToInstall { .. }
                | UpdateState::Installing { .. }
                | UpdateState::Succeeded { .. }
                | UpdateState::Error { .. }
        )
    }

    /// Handle a click on the subtle update indicator in the bottom status bar.
    pub fn handle_status_click(&mut self) {
        match self.state {
            UpdateState::UpToDate => {
                self.state = UpdateState::Idle;
                self.up_to_date_since = None;
            }
            UpdateState::Available(_)
            | UpdateState::Downloading { .. }
            | UpdateState::ReadyToInstall { .. }
            | UpdateState::Installing { .. }
            | UpdateState::Succeeded { .. }
            | UpdateState::Error { .. } => {
                self.toast_dismissed = !self.toast_dismissed;
            }
            UpdateState::Idle | UpdateState::Checking { .. } => {}
        }
    }

    /// Auto-expire the subtle "Up to date" status bar indicator without busy-looping.
    pub fn tick(&mut self, ctx: &egui::Context) {
        if matches!(self.state, UpdateState::UpToDate) {
            if let Some((since, repaint_scheduled)) = &mut self.up_to_date_since {
                let elapsed = since.elapsed();
                if elapsed >= UP_TO_DATE_DISPLAY_DURATION {
                    self.state = UpdateState::Idle;
                    self.up_to_date_since = None;
                } else if !*repaint_scheduled {
                    *repaint_scheduled = true;
                    ctx.request_repaint_after(UP_TO_DATE_DISPLAY_DURATION - elapsed);
                }
            }
        }
    }

    pub fn show_notes_modal(&self) -> bool {
        self.show_notes_modal
    }

    pub fn set_show_notes_modal(&mut self, show: bool) {
        self.show_notes_modal = show;
    }

    pub fn current_manifest(&self) -> Option<&UpdateManifest> {
        match &self.state {
            UpdateState::Available(m)
            | UpdateState::Downloading { manifest: m, .. }
            | UpdateState::ReadyToInstall { manifest: m, .. } => Some(m),
            UpdateState::Error {
                retry_manifest: Some(m),
                ..
            } => Some(m),
            _ => None,
        }
    }

    /// Return `(version, notes, show_download_btn)` for the release notes modal.
    pub fn notes_preview(&self) -> Option<(&str, &str, bool)> {
        match &self.state {
            UpdateState::Available(m) => {
                (!m.notes.trim().is_empty()).then_some((m.version.as_str(), m.notes.as_str(), true))
            }
            UpdateState::Downloading { manifest: m, .. }
            | UpdateState::ReadyToInstall { manifest: m, .. } => (!m.notes.trim().is_empty())
                .then_some((m.version.as_str(), m.notes.as_str(), false)),
            UpdateState::Succeeded {
                to_version, notes, ..
            } => (!notes.trim().is_empty()).then_some((to_version.as_str(), notes.as_str(), false)),
            _ => None,
        }
    }

    pub fn mark_installing(&mut self, version: String) {
        self.toast_dismissed = false;
        self.show_notes_modal = false;
        self.up_to_date_since = None;
        self.state = UpdateState::Installing { version };
    }

    pub fn mark_install_failed(&mut self, error: String) {
        let retry_manifest = self.current_manifest().cloned();
        self.toast_dismissed = false;
        self.up_to_date_since = None;
        self.state = UpdateState::Error {
            message: error,
            retry_manifest,
        };
    }

    /// Inspect `config.pending_update` (set right before launching `msiexec`) to show a clear
    /// Update Succeeded or Update Failed indicator after MyMD relaunches.
    /// Returns `true` if `config.pending_update` was consumed and config should be persisted.
    /// Does zero extra disk I/O on normal startups when `pending_update` is `None`.
    pub fn consume_pending_update_outcome(&mut self, config: &mut AppConfig) -> bool {
        let Some(pending) = config.pending_update.take() else {
            return false;
        };
        let outcome =
            evaluate_pending_update(&pending, CURRENT_VERSION, read_and_clear_install_error());
        self.up_to_date_since = None;
        match outcome {
            PendingUpdateOutcome::Succeeded {
                from_version,
                to_version,
                notes,
            } => {
                self.toast_dismissed = false;
                self.state = UpdateState::Succeeded {
                    from_version,
                    to_version,
                    notes,
                };
            }
            PendingUpdateOutcome::Failed { message } => {
                self.toast_dismissed = false;
                self.state = UpdateState::Error {
                    message,
                    retry_manifest: None,
                };
            }
        }
        true
    }

    pub fn dismiss_update_toast(&mut self) {
        self.toast_dismissed = true;
        self.show_notes_modal = false;
        if matches!(
            self.state,
            UpdateState::UpToDate | UpdateState::Succeeded { .. } | UpdateState::Error { .. }
        ) {
            self.state = UpdateState::Idle;
            self.up_to_date_since = None;
        }
    }

    pub fn skip_current_version(&mut self, config: &mut AppConfig) {
        if let Some(m) = self.current_manifest() {
            config.skipped_update_version = Some(m.version.clone());
        }
        self.toast_dismissed = true;
        self.show_notes_modal = false;
        self.up_to_date_since = None;
        self.state = UpdateState::Idle;
    }

    /// Deferred startup trigger. Never runs during `MyMdApp::new()` or first-frame file load;
    /// waits until `STARTUP_CHECK_DELAY` has elapsed, then runs cleanup + optional check off-thread.
    pub fn maybe_schedule_startup_check(&mut self, ctx: &egui::Context, config: &AppConfig) {
        if self.startup_check_dispatched {
            return;
        }

        let elapsed = self.startup_started_at.elapsed();
        if elapsed < STARTUP_CHECK_DELAY {
            if !self.startup_repaint_scheduled {
                self.startup_repaint_scheduled = true;
                ctx.request_repaint_after(STARTUP_CHECK_DELAY - elapsed);
            }
            return;
        }

        self.startup_check_dispatched = true;

        let should_check = config.auto_check_updates
            && matches!(self.state, UpdateState::Idle)
            && effective_feed_url(config).is_some()
            && now_unix_secs().saturating_sub(config.last_update_check_unix)
                >= AUTO_CHECK_INTERVAL_SECS;

        if should_check && let Some(feed_url) = effective_feed_url(config) {
            self.spawn_check(ctx.clone(), feed_url, false, true);
        } else {
            // Still clean up stale temp MSI downloads off the UI thread.
            std::thread::spawn(cleanup_stale_update_files);
        }
    }

    /// Manually check for updates (triggered from File menu or About modal).
    pub fn check_now(&mut self, ctx: &egui::Context, config: &AppConfig) -> Option<UpdateNotice> {
        if self.is_busy() {
            return None;
        }
        let Some(feed_url) = effective_feed_url(config) else {
            return Some(UpdateNotice::FeedNotConfigured);
        };
        self.toast_dismissed = false;
        self.up_to_date_since = None;
        self.spawn_check(ctx.clone(), feed_url, true, false);
        None
    }

    fn spawn_check(
        &mut self,
        ctx: egui::Context,
        feed_url: String,
        manual: bool,
        run_cleanup: bool,
    ) {
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.cancel_flag = None;
        self.state = UpdateState::Checking { manual };

        let request_url = build_feed_request_url(&feed_url, current_arch());
        let user_agent = format!("MyMD/{CURRENT_VERSION}");

        std::thread::spawn(move || {
            if run_cleanup {
                cleanup_stale_update_files();
            }

            let result = http::get_text(&request_url, &user_agent, MAX_MANIFEST_BYTES)
                .and_then(|body| parse_manifest_json(&body));

            let event = match result {
                Ok(manifest) => UpdateEvent::CheckSucceeded { manual, manifest },
                Err(error) => UpdateEvent::CheckFailed { manual, error },
            };
            let _ = tx.send(event);
            ctx.request_repaint();
        });
    }

    /// Begin downloading the available MSI on a background thread with WinHTTP progress reporting.
    pub fn start_download(&mut self, ctx: &egui::Context) {
        let Some(manifest) = self.current_manifest().cloned() else {
            return;
        };
        if self.is_downloading() {
            return;
        }

        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.rx = Some(rx);
        self.cancel_flag = Some(Arc::clone(&cancel));
        self.toast_dismissed = false;
        self.show_notes_modal = false;
        self.up_to_date_since = None;

        let initial_total = (manifest.size_bytes > 0).then_some(manifest.size_bytes);
        self.state = UpdateState::Downloading {
            manifest: manifest.clone(),
            downloaded: 0,
            total: initial_total,
        };

        let ctx_clone = ctx.clone();
        let user_agent = format!("MyMD/{CURRENT_VERSION}");

        std::thread::spawn(move || {
            let outcome = download_and_verify_msi(&manifest, &user_agent, &cancel, |done, total| {
                let effective_total = total.or((manifest.size_bytes > 0).then_some(manifest.size_bytes));
                let _ = tx.send(UpdateEvent::DownloadProgress {
                    downloaded: done,
                    total: effective_total,
                });
                ctx_clone.request_repaint();
            });

            let event = match outcome {
                Ok(msi_path) => UpdateEvent::DownloadSucceeded { manifest, msi_path },
                Err(_) if cancel.load(Ordering::Relaxed) => {
                    UpdateEvent::DownloadCancelled { manifest }
                }
                Err(error) => UpdateEvent::DownloadFailed { manifest, error },
            };
            let _ = tx.send(event);
            ctx_clone.request_repaint();
        });
    }

    /// Cooperatively cancel an active MSI download.
    pub fn cancel_download(&mut self) {
        if let Some(flag) = &self.cancel_flag {
            flag.store(true, Ordering::Relaxed);
        }
    }

    /// Non-blocking drain of background updater events. Call once per frame in `MyMdApp::ui()`.
    pub fn poll(&mut self, config: &mut AppConfig) -> Vec<UpdateNotice> {
        let mut notices = Vec::new();
        let mut finished_channel = false;

        if let Some(rx) = &self.rx {
            loop {
                match rx.try_recv() {
                    Ok(event) => match event {
                        UpdateEvent::CheckSucceeded { manual, manifest } => {
                            finished_channel = true;
                            config.last_update_check_unix = now_unix_secs();

                            if is_newer_version(CURRENT_VERSION, &manifest.version) {
                                let is_skipped = !manual
                                    && config.skipped_update_version.as_deref()
                                        == Some(manifest.version.as_str());
                                if is_skipped {
                                    self.state = UpdateState::Idle;
                                } else {
                                    self.toast_dismissed = false;
                                    self.up_to_date_since = None;
                                    self.state = UpdateState::Available(manifest);
                                }
                            } else if manual {
                                self.toast_dismissed = true;
                                self.up_to_date_since = Some((Instant::now(), false));
                                self.state = UpdateState::UpToDate;
                                notices.push(UpdateNotice::UpToDate);
                            } else {
                                self.state = UpdateState::Idle;
                            }
                        }
                        UpdateEvent::CheckFailed { manual, error } => {
                            finished_channel = true;
                            if manual {
                                self.toast_dismissed = false;
                                self.up_to_date_since = None;
                                self.state = UpdateState::Error {
                                    message: error,
                                    retry_manifest: None,
                                };
                            } else {
                                self.state = UpdateState::Idle;
                            }
                        }
                        UpdateEvent::DownloadProgress { downloaded, total } => {
                            if let UpdateState::Downloading {
                                downloaded: d,
                                total: t,
                                ..
                            } = &mut self.state
                            {
                                *d = downloaded;
                                if total.is_some() {
                                    *t = total;
                                }
                            }
                        }
                        UpdateEvent::DownloadSucceeded { manifest, msi_path } => {
                            finished_channel = true;
                            self.cancel_flag = None;
                            self.toast_dismissed = false;
                            self.up_to_date_since = None;
                            self.state = UpdateState::ReadyToInstall { manifest, msi_path };
                        }
                        UpdateEvent::DownloadCancelled { manifest } => {
                            finished_channel = true;
                            self.cancel_flag = None;
                            self.toast_dismissed = true;
                            self.state = UpdateState::Available(manifest);
                            notices.push(UpdateNotice::DownloadCancelled);
                        }
                        UpdateEvent::DownloadFailed { manifest, error } => {
                            finished_channel = true;
                            self.cancel_flag = None;
                            self.toast_dismissed = false;
                            self.up_to_date_since = None;
                            self.state = UpdateState::Error {
                                message: error,
                                retry_manifest: Some(manifest),
                            };
                        }
                    },
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        finished_channel = true;
                        break;
                    }
                }
            }
        }

        if finished_channel {
            self.rx = None;
        }

        notices
    }
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn update_temp_dir() -> PathBuf {
    std::env::temp_dir().join("mymd-update")
}

fn install_error_marker_path() -> PathBuf {
    update_temp_dir().join("install_error.json")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct InstallErrorMarker {
    exit_code: i32,
    #[serde(default)]
    detail: Option<String>,
}

fn read_and_clear_install_error() -> Option<InstallErrorMarker> {
    let path = install_error_marker_path();
    let raw = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    let trimmed = raw.strip_prefix('\u{FEFF}').unwrap_or(&raw);
    serde_json::from_str::<InstallErrorMarker>(trimmed).ok()
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PendingUpdateOutcome {
    Succeeded {
        from_version: String,
        to_version: String,
        notes: String,
    },
    Failed {
        message: String,
    },
}

fn evaluate_pending_update(
    pending: &PendingUpdateRecord,
    running_version: &str,
    installer_error: Option<InstallErrorMarker>,
) -> PendingUpdateOutcome {
    if is_newer_version(&pending.from_version, running_version) {
        PendingUpdateOutcome::Succeeded {
            from_version: pending.from_version.clone(),
            to_version: running_version.to_owned(),
            notes: pending.notes.clone(),
        }
    } else {
        let message = match installer_error {
            Some(InstallErrorMarker {
                exit_code: 1602, ..
            }) => format!(
                "Update to v{} was cancelled before completing.",
                pending.to_version
            ),
            Some(InstallErrorMarker {
                exit_code: 1618, ..
            }) => format!(
                "Update to v{} could not start because another Windows Installer is currently running (exit code 1618).",
                pending.to_version
            ),
            Some(InstallErrorMarker {
                exit_code: 1619, ..
            }) => format!(
                "Update to v{} failed because Windows Installer could not open the MSI package (exit code 1619).",
                pending.to_version
            ),
            Some(InstallErrorMarker {
                exit_code: 1625, ..
            }) => format!(
                "Update to v{} was blocked by system policy (exit code 1625).",
                pending.to_version
            ),
            Some(InstallErrorMarker {
                detail: Some(detail),
                ..
            }) if !detail.trim().is_empty() => format!(
                "Update to v{} failed: {}",
                pending.to_version,
                detail.trim()
            ),
            Some(InstallErrorMarker { exit_code, .. }) => format!(
                "Update to v{} failed (Windows Installer exit code {exit_code}).",
                pending.to_version
            ),
            None => format!(
                "Update to v{} did not complete (still running v{running_version}).",
                pending.to_version
            ),
        };
        PendingUpdateOutcome::Failed { message }
    }
}

fn sanitize_msi_filename(manifest: &UpdateManifest) -> String {
    let candidate = manifest.file_name.trim();
    let valid = !candidate.is_empty()
        && candidate.ends_with(".msi")
        && !candidate.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        && !candidate.contains("..");
    if valid {
        candidate.to_owned()
    } else {
        format!("mymd-{}-{}.msi", manifest.version, current_arch())
    }
}

fn download_and_verify_msi(
    manifest: &UpdateManifest,
    user_agent: &str,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf, String> {
    let parsed = http::parse_https_url(&manifest.download_url)?;
    if !http::is_allowed_download_host(&parsed.host) {
        return Err(format!(
            "Refusing update download from untrusted host '{}'.",
            parsed.host
        ));
    }

    let dir = update_temp_dir();
    std::fs::create_dir_all(&dir)
        .map_err(|err| format!("Failed to create temp update folder: {err}"))?;

    let file_name = sanitize_msi_filename(manifest);
    let final_path = dir.join(&file_name);
    let part_path = dir.join(format!("{file_name}.part"));

    let _ = std::fs::remove_file(&part_path);

    let mut last_reported: u64 = 0;
    let download_res = {
        let mut file = File::create(&part_path)
            .map_err(|err| format!("Failed to create temp installer file: {err}"))?;

        http::download_to_writer(
            &manifest.download_url,
            user_agent,
            MAX_MSI_BYTES,
            Some(&MSI_MAGIC_HEADER),
            cancel,
            &mut file,
            |downloaded, total| {
                if downloaded == 0
                    || downloaded.saturating_sub(last_reported) >= PROGRESS_REPORT_STEP_BYTES
                    || total.is_some_and(|t| downloaded >= t)
                {
                    last_reported = downloaded;
                    on_progress(downloaded, total);
                }
            },
        )
    };

    let stats = match download_res {
        Ok(stats) => stats,
        Err(err) => {
            let _ = std::fs::remove_file(&part_path);
            return Err(err);
        }
    };

    if manifest.size_bytes > 0 && stats.bytes_written != manifest.size_bytes {
        let _ = std::fs::remove_file(&part_path);
        return Err(format!(
            "Downloaded size mismatch (expected {} bytes, got {} bytes).",
            manifest.size_bytes, stats.bytes_written
        ));
    }

    if !stats
        .sha256_hex
        .eq_ignore_ascii_case(manifest.sha256.trim())
    {
        let _ = std::fs::remove_file(&part_path);
        return Err("Downloaded installer failed SHA-256 integrity check.".to_owned());
    }

    let _ = std::fs::remove_file(&final_path);
    std::fs::rename(&part_path, &final_path).map_err(|err| {
        let _ = std::fs::remove_file(&part_path);
        format!("Failed to finalize downloaded installer: {err}")
    })?;

    Ok(final_path)
}

/// Remove finished helper copies immediately and prune stale temp update files older than 1 day
/// from `%TEMP%\mymd-update`.
fn cleanup_stale_update_files() {
    let dir = update_temp_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let cutoff = SystemTime::now()
        .checked_sub(Duration::from_secs(24 * 60 * 60))
        .unwrap_or(UNIX_EPOCH);

    for entry in entries.flatten() {
        let path = entry.path();
        let is_old_helper = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("mymd-updater-helper-") && n.ends_with(".exe"));
        let is_stale = is_old_helper
            || entry
                .metadata()
                .and_then(|m| m.modified())
                .map_or(true, |modified| modified < cutoff);
        if is_stale {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Format a byte count into a compact human-readable string (e.g. `1.8 MB`).
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Strip Windows verbatim `\\?\` prefix so external tools like `msiexec.exe` accept the path.
fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(stripped) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{stripped}"))
    } else if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        path.to_path_buf()
    }
}

/// Resolve the `mymd.exe` path to relaunch after MSI installation finishes.
fn resolve_relaunch_exe(preferred: &Path) -> Option<PathBuf> {
    if preferred.is_file() {
        return Some(preferred.to_path_buf());
    }
    for env_key in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(base) = std::env::var_os(env_key) {
            let candidate = PathBuf::from(base).join("MyMD").join("mymd.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(windows)]
const UPDATE_HELPER_FLAG: &str = "--apply-update-helper";

/// Launch the downloaded MSI via a pure-Rust detached self-helper copied into `%TEMP%\mymd-update`.
///
/// Using a native copy of `mymd.exe` instead of `powershell.exe` avoids:
/// - Windows PowerShell 5.1 `Start-Process -ArgumentList` breaking on spaces in usernames/`%TEMP%`
/// - Windows PowerShell 5.1 UTF-8 BOM issues on `install_error.json`
/// - Antivirus / Defender / AppLocker blocking hidden inline `powershell.exe -Command`
/// - Folder locks caused by inheriting `C:\Program Files\MyMD` as the helper's working directory
#[cfg(windows)]
pub fn launch_msi_installer(msi_path: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let msi_path = strip_verbatim_prefix(msi_path);
    if !msi_path.is_file() {
        return Err("Downloaded installer file is no longer available.".to_owned());
    }

    let current_exe = strip_verbatim_prefix(
        &std::env::current_exe()
            .map_err(|err| format!("Unable to locate current executable: {err}"))?,
    );
    let current_pid = std::process::id();

    let temp_dir = update_temp_dir();
    std::fs::create_dir_all(&temp_dir)
        .map_err(|err| format!("Failed to prepare temp update folder: {err}"))?;

    let error_marker = install_error_marker_path();
    let _ = std::fs::remove_file(&error_marker);

    // Copy this executable into %TEMP%\mymd-update so the installed mymd.exe is unlocked once we exit.
    let helper_exe = temp_dir.join(format!("mymd-updater-helper-{current_pid}.exe"));
    let _ = std::fs::remove_file(&helper_exe);
    std::fs::copy(&current_exe, &helper_exe)
        .map_err(|err| format!("Failed to prepare native update helper: {err}"))?;

    Command::new(&helper_exe)
        .arg(UPDATE_HELPER_FLAG)
        .arg(current_pid.to_string())
        .arg(&msi_path)
        .arg(&current_exe)
        .current_dir(&temp_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|err| format!("Failed to start native update helper: {err}"))?;

    Ok(())
}

/// Entry point invoked at the very start of `main()` before any UI/OpenGL initialization.
/// Returns `true` when invoked as the detached update helper and the process should exit.
#[cfg(windows)]
pub fn maybe_run_update_helper() -> bool {
    let mut args = std::env::args_os();
    let _self_exe = args.next();
    let Some(flag) = args.next() else {
        return false;
    };
    if flag != std::ffi::OsStr::new(UPDATE_HELPER_FLAG) {
        return false;
    }

    let parent_pid = args
        .next()
        .and_then(|s| s.to_str().and_then(|v| v.parse::<u32>().ok()))
        .unwrap_or(0);
    let msi_path = args.next().map(PathBuf::from);
    let relaunch_exe = args.next().map(PathBuf::from);

    run_update_helper_windows(parent_pid, msi_path, relaunch_exe);
    true
}

#[cfg(windows)]
fn run_update_helper_windows(
    parent_pid: u32,
    msi_path: Option<PathBuf>,
    relaunch_exe: Option<PathBuf>,
) {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let temp_dir = update_temp_dir();
    let _ = std::fs::create_dir_all(&temp_dir);
    let log_path = temp_dir.join("update-helper.log");
    let mut log_file = File::create(&log_path).ok();

    let mut log = |msg: &str| {
        if let Some(f) = log_file.as_mut() {
            let _ = writeln!(f, "[{}] {msg}", now_unix_secs());
            let _ = f.flush();
        }
    };

    log(&format!(
        "Helper started: parent_pid={parent_pid}, msi={:?}, relaunch={:?}",
        msi_path, relaunch_exe
    ));

    // 1. Wait for the parent mymd.exe process to exit completely so its binary is unlocked.
    if parent_pid != 0 {
        let waited = wait_for_pid_exit_windows(parent_pid, 30_000);
        log(&format!("Parent wait result: {waited}"));
        std::thread::sleep(Duration::from_millis(350));
    }

    // 2. Run msiexec.exe with properly quoted UTF-16 arguments and verbose MSI logging.
    let msi_log_path = temp_dir.join("msiexec.log");
    let msiexec_exe = std::env::var_os("SystemRoot")
        .map(|root| PathBuf::from(root).join("System32").join("msiexec.exe"))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("msiexec.exe"));

    let write_error = |exit_code: i32, detail: Option<String>| {
        let marker = InstallErrorMarker { exit_code, detail };
        if let Ok(json) = serde_json::to_string(&marker) {
            let _ = std::fs::write(install_error_marker_path(), json.as_bytes());
        }
    };

    match msi_path.as_deref() {
        Some(msi) if msi.is_file() => {
            log(&format!(
                "Launching {} /i {:?} /qb /l*v {:?}",
                msiexec_exe.display(),
                msi,
                msi_log_path
            ));
            match Command::new(&msiexec_exe)
                .arg("/i")
                .arg(msi)
                .arg("/qb")
                .arg("/l*v")
                .arg(&msi_log_path)
                .current_dir(&temp_dir)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
            {
                Ok(status) => {
                    let code = status.code().unwrap_or(-1);
                    log(&format!("msiexec exited with code {code}"));
                    // 0 = success, 3010 = success (reboot required), 1641 = success (reboot initiated)
                    if code != 0 && code != 3010 && code != 1641 {
                        write_error(code, None);
                    }
                }
                Err(err) => {
                    let msg = format!("Failed to launch Windows Installer: {err}");
                    log(&msg);
                    write_error(-1, Some(msg));
                }
            }
            let _ = std::fs::remove_file(msi);
        }
        other => {
            let msg = format!("Installer package not found: {:?}", other);
            log(&msg);
            write_error(1619, Some(msg));
        }
    }

    // 3. Relaunch MyMD (preferring the original install path, falling back to Program Files).
    let target_exe = relaunch_exe
        .as_deref()
        .and_then(resolve_relaunch_exe)
        .or_else(|| resolve_relaunch_exe(Path::new("")));

    if let Some(exe) = target_exe {
        log(&format!("Relaunching {}", exe.display()));
        let mut cmd = Command::new(&exe);
        if let Some(parent) = exe.parent() {
            cmd.current_dir(parent);
        }
        match cmd.spawn() {
            Ok(child) => log(&format!("Relaunched MyMD (pid={})", child.id())),
            Err(err) => log(&format!("Failed to relaunch MyMD: {err}")),
        }
    } else {
        log("Unable to locate MyMD executable to relaunch.");
    }
}

#[cfg(windows)]
fn wait_for_pid_exit_windows(pid: u32, timeout_ms: u32) -> &'static str {
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const WAIT_OBJECT_0: u32 = 0x0000_0000;
    const WAIT_TIMEOUT: u32 = 0x0000_0102;

    unsafe extern "system" {
        fn OpenProcess(
            desired_access: u32,
            inherit_handle: i32,
            process_id: u32,
        ) -> *mut std::ffi::c_void;
        fn WaitForSingleObject(handle: *mut std::ffi::c_void, milliseconds: u32) -> u32;
        fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
    }

    // SAFETY: Standard Win32 synchronization APIs on a process ID; handle is checked for null
    // and closed before returning.
    unsafe {
        let handle = OpenProcess(SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return "already_exited_or_inaccessible";
        }
        let wait_res = WaitForSingleObject(handle, timeout_ms);
        let _ = CloseHandle(handle);
        match wait_res {
            WAIT_OBJECT_0 => "exited",
            WAIT_TIMEOUT => "timeout",
            _ => "wait_failed",
        }
    }
}

#[cfg(not(windows))]
pub fn launch_msi_installer(_msi_path: &Path) -> Result<(), String> {
    Err("MSI installation is only supported on Windows.".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parsing_and_ordering() {
        assert_eq!(
            SemVer::parse("0.5.3"),
            Some(SemVer {
                major: 0,
                minor: 5,
                patch: 3
            })
        );
        assert_eq!(
            SemVer::parse("v1.2.10-rc.1"),
            Some(SemVer {
                major: 1,
                minor: 2,
                patch: 10
            })
        );
        assert!(is_newer_version("0.5.3", "0.5.4"));
        assert!(is_newer_version("0.5.9", "0.5.10"));
        assert!(is_newer_version("0.9.9", "0.10.0"));
        assert!(is_newer_version("0.5.3", "1.0.0"));
        assert!(!is_newer_version("0.5.3", "0.5.3"));
        assert!(!is_newer_version("0.5.4", "0.5.3"));
        assert_eq!(SemVer::parse("0.5"), None);
        assert_eq!(SemVer::parse("not-a-version"), None);
    }

    #[test]
    fn parses_valid_manifest_and_rejects_bad_ones() {
        let valid = r#"{
            "version": "0.5.4",
            "arch": "x86_64",
            "file_name": "mymd-0.5.4-x86_64.msi",
            "size_bytes": 3530752,
            "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "download_url": "https://drive.usercontent.google.com/download?id=abc123&export=download&confirm=t",
            "notes": "Bug fixes"
        }"#;
        let m = parse_manifest_json(valid).unwrap();
        assert_eq!(m.version, "0.5.4");
        assert_eq!(m.notes, "Bug fixes");

        // Apps Script error envelope
        let err_json = r#"{"error": "No release found for arch: x86_64"}"#;
        assert!(parse_manifest_json(err_json).unwrap_err().contains("No release found"));

        // Untrusted host rejected
        let evil_host = valid.replace("drive.usercontent.google.com", "evil.example.com");
        assert!(parse_manifest_json(&evil_host).unwrap_err().contains("untrusted host"));

        // Bad SHA-256 rejected
        let bad_sha = valid.replace(
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "short",
        );
        assert!(parse_manifest_json(&bad_sha).unwrap_err().contains("SHA-256"));
    }

    #[test]
    fn feed_url_resolution_and_query_building() {
        let mut cfg = AppConfig::default();
        cfg.update_feed_url = Some("https://script.google.com/macros/s/test/exec".to_owned());
        let url = effective_feed_url(&cfg).unwrap();
        assert_eq!(
            build_feed_request_url(&url, "x86_64"),
            "https://script.google.com/macros/s/test/exec?arch=x86_64"
        );
        assert_eq!(
            build_feed_request_url("https://script.google.com/exec?foo=1", "aarch64"),
            "https://script.google.com/exec?foo=1&arch=aarch64"
        );
    }

    #[test]
    fn format_bytes_human_readable() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(4096), "4 KB");
        assert_eq!(format_bytes(3_530_752), "3.4 MB");
    }

    #[test]
    fn evaluates_pending_update_success_and_failure() {
        let pending = PendingUpdateRecord {
            from_version: "0.5.5".to_owned(),
            to_version: "0.5.6".to_owned(),
            notes: "New features".to_owned(),
        };

        assert_eq!(
            evaluate_pending_update(&pending, "0.5.6", None),
            PendingUpdateOutcome::Succeeded {
                from_version: "0.5.5".to_owned(),
                to_version: "0.5.6".to_owned(),
                notes: "New features".to_owned(),
            }
        );

        let cancelled = evaluate_pending_update(
            &pending,
            "0.5.5",
            Some(InstallErrorMarker {
                exit_code: 1602,
                detail: None,
            }),
        );
        assert!(matches!(cancelled, PendingUpdateOutcome::Failed { message } if message.contains("cancelled")));

        let failed = evaluate_pending_update(
            &pending,
            "0.5.5",
            Some(InstallErrorMarker {
                exit_code: 1603,
                detail: None,
            }),
        );
        assert!(matches!(failed, PendingUpdateOutcome::Failed { message } if message.contains("1603")));

        let open_failed = evaluate_pending_update(
            &pending,
            "0.5.5",
            Some(InstallErrorMarker {
                exit_code: 1619,
                detail: None,
            }),
        );
        assert!(matches!(open_failed, PendingUpdateOutcome::Failed { message } if message.contains("1619")));

        let detailed = evaluate_pending_update(
            &pending,
            "0.5.5",
            Some(InstallErrorMarker {
                exit_code: -1,
                detail: Some("Access denied".to_owned()),
            }),
        );
        assert!(matches!(detailed, PendingUpdateOutcome::Failed { message } if message.contains("Access denied")));

        let incomplete = evaluate_pending_update(&pending, "0.5.5", None);
        assert!(matches!(incomplete, PendingUpdateOutcome::Failed { message } if message.contains("0.5.5")));
    }

    #[test]
    fn strips_windows_verbatim_path_prefixes() {
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\C:\Users\John Doe\Temp\mymd.msi")),
            PathBuf::from(r"C:\Users\John Doe\Temp\mymd.msi")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\UNC\server\share\mymd.msi")),
            PathBuf::from(r"\\server\share\mymd.msi")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"C:\Program Files\MyMD\mymd.exe")),
            PathBuf::from(r"C:\Program Files\MyMD\mymd.exe")
        );
    }

    #[test]
    fn distinguishes_checking_updating_up_to_date_and_succeeded_states() {
        let mut ctrl = UpdaterController::new();
        assert!(!ctrl.is_checking());
        assert!(!ctrl.is_updating());
        assert!(!ctrl.should_show_update_toast());

        ctrl.state = UpdateState::Checking { manual: true };
        assert!(ctrl.is_checking());
        assert!(!ctrl.is_updating());
        assert!(ctrl.is_busy());
        assert!(!ctrl.should_show_update_toast());

        ctrl.state = UpdateState::UpToDate;
        assert!(!ctrl.is_checking());
        assert!(!ctrl.is_updating());
        assert!(!ctrl.should_show_update_toast());
        ctrl.handle_status_click();
        assert_eq!(*ctrl.state(), UpdateState::Idle);

        ctrl.state = UpdateState::Succeeded {
            from_version: "0.5.5".to_owned(),
            to_version: "0.5.6".to_owned(),
            notes: "Notes".to_owned(),
        };
        ctrl.toast_dismissed = false;
        assert!(ctrl.should_show_update_toast());
        ctrl.handle_status_click();
        assert!(!ctrl.should_show_update_toast());
        ctrl.handle_status_click();
        assert!(ctrl.should_show_update_toast());
        ctrl.dismiss_update_toast();
        assert_eq!(*ctrl.state(), UpdateState::Idle);

        ctrl.mark_installing("0.5.7".to_owned());
        assert!(!ctrl.is_checking());
        assert!(ctrl.is_updating());
        assert!(ctrl.is_busy());
        assert!(ctrl.should_show_update_toast());
    }
}
