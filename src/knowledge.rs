//! Knowledge-engine integration (MyMagni K2).
//!
//! MyMD never builds its own index: backlinks, link resolution and `[[` completion come from the
//! MyMagni daemon (`magnid`) over its Named Pipe, via the vendored `magni-proto` client. All IPC
//! runs on a background worker thread; the UI only polls results. When the daemon is not running
//! MyMD keeps working: the Backlinks tab is hidden, and wikilinks / `[[` completion fall back to
//! a small scan of the current document's folder.
//!
//! K3: with a protocol v3 daemon, the file's MyMagni tags and note are shown read-only above the
//! backlinks (they are edited in MyMagni).
//!
//! K4: with a protocol v4 daemon, the Related tab shows semantic + link neighbours for the current
//! document.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use magni_proto::{
    BacklinksResponse, Client, ClientError, FileAnnotations, LinkCompletion, LinkTarget,
    RelatedResponse, MIN_ANNOTATIONS_PROTO, MIN_LINKS_PROTO, MIN_SEMANTIC_PROTO,
};

/// How often the Backlinks list refreshes while visible (other notes may change).
const BACKLINKS_REFRESH: Duration = Duration::from_secs(3);
/// How often the Related list refreshes while visible.
const RELATED_REFRESH: Duration = Duration::from_secs(5);
/// Max related items requested for the Related sidebar tab.
const RELATED_LIMIT: usize = 15;
/// How often `[[` completion candidates (and daemon availability) refresh.
const COMPLETIONS_REFRESH: Duration = Duration::from_secs(10);
/// Max candidates fetched for local `[[` filtering.
const COMPLETION_FETCH_LIMIT: usize = 5000;
/// How often to look for the daemon while no note is open and it has not answered yet.
const IDLE_PROBE_INTERVAL: Duration = Duration::from_secs(5);
/// Local fallback scan bounds (no daemon).
const LOCAL_SCAN_MAX_FILES: usize = 3000;
const LOCAL_SCAN_MAX_DEPTH: usize = 4;

const AVAIL_UNKNOWN: u8 = 0;
const AVAIL_NO: u8 = 1;
const AVAIL_YES: u8 = 2;

/// A `[[` completion candidate, independent of where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WikiNote {
    /// Text inserted between `[[` and `]]`.
    pub insert: String,
    /// Shown in the popup.
    pub label: String,
    /// Secondary text (relative path or "alias of ...").
    pub detail: String,
}

#[derive(Debug)]
enum Job {
    /// Handshake only, so the Backlinks / Related tabs appear even before a note is opened.
    Probe,
    Backlinks(PathBuf),
    Annotations(PathBuf),
    Related(PathBuf),
    Completions(PathBuf),
    Resolve { from: PathBuf, target: String, anchor: Option<String> },
}

#[derive(Debug)]
enum Event {
    Backlinks { path: PathBuf, result: Result<BacklinksResponse, String> },
    Annotations { path: PathBuf, result: Option<FileAnnotations> },
    Related { path: PathBuf, result: Result<RelatedResponse, String> },
    Completions { path: PathBuf, items: Option<Vec<LinkCompletion>> },
    Resolved { target: String, anchor: Option<String>, result: Result<LinkTarget, String> },
}

/// Outcome of following a wikilink, for the app to act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WikiOpen {
    Open { path: PathBuf, anchor: Option<String> },
    Ambiguous { target: String, candidates: Vec<String> },
    NotFound { target: String },
}

/// Backlinks panel state for the current document.
#[derive(Debug, Clone)]
pub enum BacklinksState {
    Idle,
    Loading,
    Ready(BacklinksResponse),
    /// Engine reachable but the document is not in a note collection (or another error).
    Unavailable(String),
}

/// Related panel state for the current document (K4).
#[derive(Debug, Clone)]
pub enum RelatedState {
    Idle,
    Loading,
    Ready(RelatedResponse),
    Unavailable(String),
}

pub struct Knowledge {
    jobs: Sender<Job>,
    events: Receiver<Event>,
    available: Arc<AtomicU8>,
    /// Protocol version of the daemon from the last handshake (0 = unknown / down).
    proto: Arc<AtomicU32>,
    doc_path: Option<PathBuf>,
    pub backlinks: BacklinksState,
    /// MyMagni tags / note of the current document (read-only here).
    pub annotations: Option<FileAnnotations>,
    /// Semantic + link neighbours for the current document (K4).
    pub related: RelatedState,
    notes: Vec<WikiNote>,
    notes_from_engine: bool,
    notes_revision: u64,
    last_backlinks_req: Option<Instant>,
    last_related_req: Option<Instant>,
    last_completions_req: Option<Instant>,
    last_probe_req: Option<Instant>,
    opens: VecDeque<WikiOpen>,
}

impl Knowledge {
    pub fn spawn(ctx: egui::Context) -> Self {
        let (job_tx, job_rx) = mpsc::channel::<Job>();
        let (evt_tx, evt_rx) = mpsc::channel::<Event>();
        let available = Arc::new(AtomicU8::new(AVAIL_UNKNOWN));
        let proto = Arc::new(AtomicU32::new(0));
        let avail = Arc::clone(&available);
        let proto_bg = Arc::clone(&proto);
        let _ = std::thread::Builder::new()
            .name("mymd-knowledge".into())
            .spawn(move || worker(job_rx, evt_tx, avail, proto_bg, ctx));
        let _ = job_tx.send(Job::Probe);
        Self {
            jobs: job_tx,
            events: evt_rx,
            available,
            proto,
            doc_path: None,
            backlinks: BacklinksState::Idle,
            annotations: None,
            related: RelatedState::Idle,
            notes: Vec::new(),
            notes_from_engine: false,
            notes_revision: 0,
            last_backlinks_req: None,
            last_related_req: None,
            last_completions_req: None,
            last_probe_req: Some(Instant::now()),
            opens: VecDeque::new(),
        }
    }

    /// True once the initial daemon handshake attempt has finished.
    pub fn probe_done(&self) -> bool {
        self.available.load(Ordering::Relaxed) != AVAIL_UNKNOWN
    }

    /// True once the daemon answered a link-graph capable handshake.
    pub fn engine_available(&self) -> bool {
        self.available.load(Ordering::Relaxed) == AVAIL_YES
    }

    /// True if the daemon can answer annotation requests (MyMagni K3, protocol v3+).
    pub fn annotations_available(&self) -> bool {
        self.engine_available() && self.proto.load(Ordering::Relaxed) >= MIN_ANNOTATIONS_PROTO
    }

    /// True if the daemon can answer Related requests (MyMagni K4, protocol v4+).
    pub fn semantic_available(&self) -> bool {
        self.engine_available() && self.proto.load(Ordering::Relaxed) >= MIN_SEMANTIC_PROTO
    }

    /// Call once per frame with the current document.
    pub fn tick(
        &mut self,
        ctx: &egui::Context,
        doc_path: Option<&Path>,
        is_markdown: bool,
        backlinks_visible: bool,
        related_visible: bool,
    ) {
        self.drain_events();

        let doc_path = doc_path.filter(|_| is_markdown).map(Path::to_path_buf);
        if doc_path != self.doc_path {
            self.doc_path = doc_path.clone();
            self.backlinks = BacklinksState::Idle;
            self.annotations = None;
            self.related = RelatedState::Idle;
            self.last_backlinks_req = None;
            self.last_related_req = None;
            self.last_completions_req = None;
            self.notes.clear();
            self.notes_from_engine = false;
            self.notes_revision += 1;
            if let Some(p) = &doc_path {
                if !self.engine_available() {
                    // Instant local candidates; replaced if the engine answers.
                    self.set_notes(scan_local_notes(p), false);
                }
            }
        }
        let Some(path) = doc_path else {
            // No note open: keep checking for the daemon so its tabs show up once it is running.
            if !self.engine_available() {
                let now = Instant::now();
                if self
                    .last_probe_req
                    .is_none_or(|t| now.duration_since(t) >= IDLE_PROBE_INTERVAL)
                {
                    self.last_probe_req = Some(now);
                    let _ = self.jobs.send(Job::Probe);
                }
                ctx.request_repaint_after(IDLE_PROBE_INTERVAL);
            }
            return;
        };

        let now = Instant::now();
        if self
            .last_completions_req
            .is_none_or(|t| now.duration_since(t) >= COMPLETIONS_REFRESH)
        {
            self.last_completions_req = Some(now);
            let _ = self.jobs.send(Job::Completions(path.clone()));
        }
        if backlinks_visible
            && self
                .last_backlinks_req
                .is_none_or(|t| now.duration_since(t) >= BACKLINKS_REFRESH)
        {
            if self.last_backlinks_req.is_none() {
                self.backlinks = BacklinksState::Loading;
            }
            self.last_backlinks_req = Some(now);
            if self.annotations_available() {
                let _ = self.jobs.send(Job::Annotations(path.clone()));
            }
            let _ = self.jobs.send(Job::Backlinks(path.clone()));
        }
        if related_visible
            && self.semantic_available()
            && self
                .last_related_req
                .is_none_or(|t| now.duration_since(t) >= RELATED_REFRESH)
        {
            if self.last_related_req.is_none() {
                self.related = RelatedState::Loading;
            }
            self.last_related_req = Some(now);
            let _ = self.jobs.send(Job::Related(path));
        }
        // Keep polling while there is something to refresh (cheap; no work when idle otherwise).
        let next = if backlinks_visible && self.engine_available() {
            BACKLINKS_REFRESH
        } else if related_visible && self.semantic_available() {
            RELATED_REFRESH
        } else {
            COMPLETIONS_REFRESH
        };
        ctx.request_repaint_after(next);
    }

    /// Force a refresh soon (e.g. after saving).
    pub fn invalidate(&mut self) {
        self.last_backlinks_req = None;
        self.last_related_req = None;
        self.last_completions_req = None;
    }

    /// `[[` completion candidates for the current document, and a revision counter that changes
    /// whenever the list does.
    pub fn wiki_notes(&self) -> (&[WikiNote], u64) {
        (&self.notes, self.notes_revision)
    }

    /// Follow `[[target#anchor]]` written in `from`.
    pub fn follow_wikilink(&mut self, from: Option<&Path>, raw: &str) {
        let (target, anchor) = split_target(raw);
        if let (Some(from), true) = (from, self.engine_available()) {
            let _ = self.jobs.send(Job::Resolve {
                from: from.to_path_buf(),
                target: target.clone(),
                anchor,
            });
            return;
        }
        self.opens.push_back(resolve_locally(from, &target, anchor, &self.notes));
    }

    /// Wikilink navigation results ready to act on.
    pub fn take_opens(&mut self) -> Vec<WikiOpen> {
        self.drain_events();
        self.opens.drain(..).collect()
    }

    fn set_notes(&mut self, notes: Vec<WikiNote>, from_engine: bool) {
        if notes != self.notes || from_engine != self.notes_from_engine {
            self.notes = notes;
            self.notes_from_engine = from_engine;
            self.notes_revision += 1;
        }
    }

    fn drain_events(&mut self) {
        while let Ok(evt) = self.events.try_recv() {
            match evt {
                Event::Backlinks { path, result } => {
                    if self.doc_path.as_deref() != Some(path.as_path()) {
                        continue;
                    }
                    self.backlinks = match result {
                        Ok(r) => BacklinksState::Ready(r),
                        Err(e) => BacklinksState::Unavailable(e),
                    };
                }
                Event::Annotations { path, result } => {
                    if self.doc_path.as_deref() == Some(path.as_path()) {
                        self.annotations = result;
                    }
                }
                Event::Related { path, result } => {
                    if self.doc_path.as_deref() != Some(path.as_path()) {
                        continue;
                    }
                    self.related = match result {
                        Ok(r) => RelatedState::Ready(r),
                        Err(e) => RelatedState::Unavailable(e),
                    };
                }
                Event::Completions { path, items } => {
                    if self.doc_path.as_deref() != Some(path.as_path()) {
                        continue;
                    }
                    match items {
                        Some(items) => {
                            let notes = items.into_iter().map(note_from_completion).collect();
                            self.set_notes(notes, true);
                        }
                        // Engine gone or doc not in a collection: local fallback.
                        None if self.notes_from_engine || self.notes.is_empty() => {
                            self.set_notes(scan_local_notes(&path), false);
                        }
                        None => {}
                    }
                }
                Event::Resolved { target, anchor, result } => {
                    let open = match result {
                        Ok(LinkTarget::Resolved { full_path, .. }) => WikiOpen::Open {
                            path: PathBuf::from(full_path),
                            anchor,
                        },
                        Ok(LinkTarget::Ambiguous { candidates }) => {
                            WikiOpen::Ambiguous { target, candidates }
                        }
                        Ok(LinkTarget::Unresolved) => WikiOpen::NotFound { target },
                        // Not in a collection / engine error: try the local fallback.
                        Err(_) => resolve_locally(self.doc_path.as_deref(), &target, anchor, &self.notes),
                    };
                    self.opens.push_back(open);
                }
            }
        }
    }
}

fn worker(
    jobs: Receiver<Job>,
    events: Sender<Event>,
    available: Arc<AtomicU8>,
    proto: Arc<AtomicU32>,
    ctx: egui::Context,
) {
    let client = match std::env::var("MAGNI_PIPE") {
        Ok(p) if !p.is_empty() => Client::with_pipe("mymd", p),
        _ => Client::new("mymd"),
    };
    let mut last_probe: Option<Instant> = None;
    while let Ok(first) = jobs.recv() {
        // Coalesce bursts: keep only the newest Backlinks/Completions job per path.
        let mut batch = vec![first];
        while let Ok(more) = jobs.try_recv() {
            batch.push(more);
        }
        let mut seen_bl = Vec::<PathBuf>::new();
        let mut seen_cp = Vec::<PathBuf>::new();
        let mut seen_an = Vec::<PathBuf>::new();
        let mut seen_rel = Vec::<PathBuf>::new();
        batch.reverse();
        batch.retain(|j| match j {
            Job::Backlinks(p) if seen_bl.contains(p) => false,
            Job::Backlinks(p) => {
                seen_bl.push(p.clone());
                true
            }
            Job::Annotations(p) if seen_an.contains(p) => false,
            Job::Annotations(p) => {
                seen_an.push(p.clone());
                true
            }
            Job::Related(p) if seen_rel.contains(p) => false,
            Job::Related(p) => {
                seen_rel.push(p.clone());
                true
            }
            Job::Completions(p) if seen_cp.contains(p) => false,
            Job::Completions(p) => {
                seen_cp.push(p.clone());
                true
            }
            Job::Resolve { .. } => true,
            Job::Probe => true,
        });
        batch.reverse();

        // (Re)probe availability at most every few seconds.
        let stale = last_probe.is_none_or(|t| t.elapsed() >= Duration::from_secs(5));
        if stale || available.load(Ordering::Relaxed) != AVAIL_YES {
            if last_probe.is_none_or(|t| t.elapsed() >= Duration::from_secs(2)) {
                let version = client.hello().unwrap_or(0);
                proto.store(version, Ordering::Relaxed);
                let ok = version >= MIN_LINKS_PROTO;
                available.store(if ok { AVAIL_YES } else { AVAIL_NO }, Ordering::Relaxed);
                last_probe = Some(Instant::now());
            }
        }
        let up = available.load(Ordering::Relaxed) == AVAIL_YES;

        for job in batch {
            let evt = match job {
                Job::Probe => continue,
                Job::Backlinks(path) => {
                    let result = if up {
                        client.backlinks(&path).map_err(|e| err_text(&e))
                    } else {
                        Err(err_text(&ClientError::NotRunning))
                    };
                    if matches!(&result, Err(_)) && up {
                        mark_if_down(&client, &available);
                    }
                    Event::Backlinks { path, result }
                }
                Job::Annotations(path) => {
                    let result = (up && proto.load(Ordering::Relaxed) >= MIN_ANNOTATIONS_PROTO)
                        .then(|| client.annotations(&path).ok())
                        .flatten();
                    Event::Annotations { path, result }
                }
                Job::Related(path) => {
                    let result = if up && proto.load(Ordering::Relaxed) >= MIN_SEMANTIC_PROTO {
                        client.related(&path, RELATED_LIMIT).map_err(|e| err_text(&e))
                    } else {
                        Err(err_text(&ClientError::NotRunning))
                    };
                    if matches!(&result, Err(_)) && up {
                        mark_if_down(&client, &available);
                    }
                    Event::Related { path, result }
                }
                Job::Completions(path) => {
                    let items = if up {
                        client.complete_link(&path, "", COMPLETION_FETCH_LIMIT).ok()
                    } else {
                        None
                    };
                    Event::Completions { path, items }
                }
                Job::Resolve { from, target, anchor } => {
                    let result = if up {
                        client.resolve_link(&from, &target).map_err(|e| err_text(&e))
                    } else {
                        Err(err_text(&ClientError::NotRunning))
                    };
                    Event::Resolved { target, anchor, result }
                }
            };
            if events.send(evt).is_err() {
                return;
            }
        }
        ctx.request_repaint();
    }
}

fn mark_if_down(client: &Client, available: &AtomicU8) {
    if !client.supports_links() {
        available.store(AVAIL_NO, Ordering::Relaxed);
    }
}

fn err_text(e: &ClientError) -> String {
    e.to_string()
}

fn note_from_completion(c: LinkCompletion) -> WikiNote {
    let detail = match &c.via_alias {
        Some(_) => format!("alias · {}", c.rel_path),
        None => c.rel_path.clone(),
    };
    WikiNote {
        insert: c.insert,
        label: c.label,
        detail,
    }
}

/// Split `Target#anchor|alias` into (`Target`, `anchor`).
pub fn split_target(raw: &str) -> (String, Option<String>) {
    let raw = raw.split('|').next().unwrap_or(raw).trim_end_matches('\\');
    match raw.split_once('#') {
        Some((t, a)) => (
            t.trim().to_string(),
            Some(a.trim().to_string()).filter(|a| !a.is_empty()),
        ),
        None => (raw.trim().to_string(), None),
    }
}

/// Without the engine: `target(.md)` next to the document, then a unique name match among the
/// locally scanned notes.
fn resolve_locally(from: Option<&Path>, target: &str, anchor: Option<String>, notes: &[WikiNote]) -> WikiOpen {
    let Some(base) = from.and_then(Path::parent) else {
        return WikiOpen::NotFound { target: target.to_string() };
    };
    if target.is_empty() {
        if let Some(f) = from {
            return WikiOpen::Open { path: f.to_path_buf(), anchor };
        }
    }
    let direct = base.join(target);
    for candidate in [direct.clone(), with_md(&direct)] {
        if candidate.is_file() {
            return WikiOpen::Open { path: candidate, anchor };
        }
    }
    let want = target.trim_end_matches(".md").to_lowercase();
    let matches: Vec<&WikiNote> = notes
        .iter()
        .filter(|n| {
            let stem = n.insert.rsplit('/').next().unwrap_or(&n.insert);
            stem.to_lowercase() == want || n.insert.to_lowercase() == want
        })
        .collect();
    match matches.as_slice() {
        [one] => WikiOpen::Open {
            path: with_md(&base.join(&one.insert)),
            anchor,
        },
        [] => WikiOpen::NotFound { target: target.to_string() },
        many => WikiOpen::Ambiguous {
            target: target.to_string(),
            candidates: many.iter().map(|n| n.insert.clone()).collect(),
        },
    }
}

fn with_md(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(".md");
    PathBuf::from(s)
}

/// Bounded scan of Markdown notes under the document's folder (fallback without the engine).
pub fn scan_local_notes(doc: &Path) -> Vec<WikiNote> {
    let Some(base) = doc.parent() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut stack = vec![(base.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            if out.len() >= LOCAL_SCAN_MAX_FILES {
                return finish_local(out);
            }
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name == "node_modules" || name == "target" {
                continue;
            }
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_dir() {
                if depth < LOCAL_SCAN_MAX_DEPTH {
                    stack.push((path, depth + 1));
                }
            } else if name.to_lowercase().ends_with(".md") {
                let rel = path
                    .strip_prefix(base)
                    .map(|r| r.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_else(|_| name.clone());
                let insert = rel.trim_end_matches(".md").trim_end_matches(".MD").to_string();
                out.push(WikiNote {
                    label: name.trim_end_matches(".md").to_string(),
                    detail: rel,
                    insert,
                });
            }
        }
    }
    finish_local(out)
}

fn finish_local(mut out: Vec<WikiNote>) -> Vec<WikiNote> {
    out.sort_by(|a, b| a.insert.cmp(&b.insert));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_target_anchor_alias() {
        assert_eq!(split_target("Plan#Goals|the plan"), ("Plan".into(), Some("Goals".into())));
        assert_eq!(split_target("Plan"), ("Plan".into(), None));
        assert_eq!(split_target("Note\\|x"), ("Note".into(), None));
    }

    #[test]
    fn local_fallback_resolves_siblings_and_unique_names() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("home.md"), "").unwrap();
        std::fs::write(dir.path().join("Sibling.md"), "").unwrap();
        std::fs::write(dir.path().join("sub/Deep.md"), "").unwrap();
        let from = dir.path().join("home.md");
        let notes = scan_local_notes(&from);
        assert_eq!(notes.len(), 3);

        match resolve_locally(Some(&from), "Sibling", None, &notes) {
            WikiOpen::Open { path, .. } => assert!(path.ends_with("Sibling.md")),
            other => panic!("{other:?}"),
        }
        match resolve_locally(Some(&from), "deep", Some("h".into()), &notes) {
            WikiOpen::Open { path, anchor } => {
                assert!(path.ends_with("sub/Deep.md") || path.ends_with("sub\\Deep.md"));
                assert_eq!(anchor.as_deref(), Some("h"));
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            resolve_locally(Some(&from), "Missing", None, &notes),
            WikiOpen::NotFound { .. }
        ));
    }
}
