//! Selecting and copying right-to-left text in the preview.
//!
//! egui assumes that a galley has one cursor position per `char` of its text: it finds the bounds
//! of a word or line in the text, and copies a selection by slicing it. A BiDi galley breaks that.
//! epaint adds extra positions to right-to-left runs, shows their glyphs in the reverse order of
//! the text, and the text itself is in visual order with a line break at every soft wrap.
//!
//! So while a label can be selected, its galley is rebuilt with exactly one position per char and
//! a text in the order the glyphs are shown. On a pass with a Copy event, that text is then
//! replaced with private markers, one per position, and the copied markers are turned into the
//! logical text they stand for. Painting only reads the meshes, so nothing on screen changes.
//!
//! egui also reports a settled selection (for the preview's Copy menu) on the pass of the release
//! that ends it. egui still looks for word bounds in the label text on that pass, so it cannot hold
//! markers: that report is dropped, and made again on the next quiet pass by adding a Copy event.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use egui::epaint::text::{ByteRangeExt, Glyph, PlacedRow};
use egui::text::{ByteIndex, LayoutJob, LayoutSection};
use egui::{Context, Event, Galley, OutputCommand, Plugin, PointerButton, RawInput, Ui};

use crate::bidi::{self, SourceMap};

/// Markers are taken from the unassigned planes 4 to 13, which no real text uses.
const FIRST_MARKER: u32 = 0x40000;
const MARKER_COUNT: u32 = 0xA0000;

/// A galley rebuilt with one cursor position per char.
#[derive(Clone)]
struct Aligned {
    galley: Arc<Galley>,
    /// For each position, the chars of the original job text it stands for.
    chars: Arc<[Range<usize>]>,
}

/// Aligned galleys by the address of the original, which is kept so the address stays its own.
type AlignedGalleys = HashMap<usize, (Arc<Galley>, Aligned)>;

/// One cursor position of a registered galley.
struct Unit {
    group: usize,
    /// Its source offsets, as a range of `BidiCopy::offsets`. Empty for a soft wrap.
    offsets: Range<usize>,
}

/// The logical text behind one or more galleys, such as a paragraph shown as several labels.
struct Group {
    source: Arc<str>,
    /// Source offsets that some galley shows.
    shown: HashSet<u32>,
}

/// Selected characters of one group that egui copied together.
struct Run {
    /// The copied text that came before them.
    before: String,
    group: usize,
    selected: Vec<u32>,
    /// Other widgets' text found among them, each with the source offset it follows.
    inside: Vec<(u32, String)>,
}

#[derive(Default)]
struct BidiCopy {
    /// Whether egui can work with cursor positions in this pass.
    selecting: bool,
    /// Those of this pass and of the pass before.
    aligned: AlignedGalleys,
    previous: AlignedGalleys,
    /// Whether egui copies label text in this pass.
    capturing: bool,
    /// Whether a settled selection still has to be reported.
    report_pending: bool,
    /// Whether the Copy event of this pass was added to make that report.
    reporting: bool,
    pointer_down: bool,
    groups: Vec<Group>,
    group_ids: HashMap<usize, usize>,
    units: Vec<Unit>,
    offsets: Vec<u32>,
}

impl Plugin for BidiCopy {
    fn debug_name(&self) -> &'static str {
        "MyMdBidiCopy"
    }

    fn input_hook(&mut self, _ctx: &Context, input: &mut RawInput) {
        // A new press starts another selection, which is reported by itself. A report still due
        // could find that selection empty, and egui then copies a whole label.
        if input.events.iter().any(|e| {
            matches!(
                e,
                Event::PointerButton {
                    button: PointerButton::Primary,
                    pressed: true,
                    ..
                }
            )
        }) {
            self.report_pending = false;
        }
        // A pointer or key in action may be changing the selection: wait until it is done.
        let busy = self.pointer_down
            || input.events.iter().any(|e| {
                matches!(
                    e,
                    Event::PointerButton { .. } | Event::Key { .. } | Event::Copy | Event::Cut
                )
            });
        self.reporting = self.report_pending && !busy;
        if self.reporting {
            self.report_pending = false;
            input.events.push(Event::Copy);
        }
    }

    fn on_begin_pass(&mut self, ui: &mut Ui) {
        self.groups.clear();
        self.group_ids.clear();
        self.units.clear();
        self.offsets.clear();

        let (copy, down, pressed, released) = ui.input(|i| {
            (
                i.events
                    .iter()
                    .any(|e| matches!(e, Event::Copy | Event::Cut)),
                i.pointer.any_down(),
                i.pointer.any_pressed(),
                i.pointer.any_released(),
            )
        });
        self.capturing = copy;
        self.pointer_down = down;
        self.selecting = copy || down || pressed || released || has_label_selection(ui.ctx());
        if self.selecting {
            std::mem::swap(&mut self.aligned, &mut self.previous);
            self.aligned.clear();
        }
    }

    // Runs after egui's `LabelSelectionState`, which was added first and emits the copied text.
    fn on_end_pass(&mut self, ui: &mut Ui) {
        let selected = has_label_selection(ui.ctx());
        // Without a copy in this pass, label text was read as it is shown.
        let report_again = !self.capturing && !self.aligned.is_empty() && selected;
        let mut dropped = false;
        ui.ctx().output_mut(|output| {
            // A focused text field answers an added Copy event too. egui adds the label
            // selection's copy at the end of the pass, after those of all widgets.
            let mut copies = output
                .commands
                .iter()
                .filter(|command| matches!(command, OutputCommand::CopyText(_)))
                .count();
            output.commands.retain_mut(|command| match command {
                OutputCommand::TextSelectionSettled(_) if report_again => {
                    dropped = true;
                    false
                }
                OutputCommand::CopyText(text) if self.reporting => {
                    // The added Copy event must not reach the clipboard.
                    copies -= 1;
                    if copies > 0 || !selected {
                        return false;
                    }
                    // Text of labels that were never reordered holds no markers.
                    let logical = self.resolve(text).unwrap_or_else(|| std::mem::take(text));
                    *command = OutputCommand::TextSelectionSettled(logical);
                    true
                }
                OutputCommand::CopyText(text) | OutputCommand::TextSelectionSettled(text) => {
                    if let Some(logical) = self.resolve(text) {
                        *text = logical;
                    }
                    true
                }
                _ => true,
            });
        });
        if dropped {
            self.report_pending = true;
            ui.ctx().request_repaint();
        }
        self.reporting = false;
    }
}

fn has_label_selection(ctx: &Context) -> bool {
    ctx.plugin_opt::<egui::text_selection::LabelSelectionState>()
        .is_some_and(|state| state.lock().has_selection())
}

impl BidiCopy {
    fn unit_of(&self, ch: char) -> Option<&Unit> {
        let index = u32::from(ch).checked_sub(FIRST_MARKER)?;
        self.units.get(index as usize)
    }

    /// [`align`], remembered from the pass before.
    fn aligned(&mut self, ui: &Ui, galley: &Arc<Galley>) -> Option<Aligned> {
        let key = Arc::as_ptr(galley) as usize;
        if let Some((_, aligned)) = self.aligned.get(&key) {
            return Some(aligned.clone());
        }
        let entry = match self.previous.remove(&key) {
            Some(entry) => entry,
            None => (Arc::clone(galley), align(ui, galley)?),
        };
        Some(self.aligned.entry(key).or_insert(entry).1.clone())
    }

    /// The markers for the positions of `aligned`.
    fn register(&mut self, aligned: &Aligned, map: &SourceMap) -> Option<String> {
        let positions = &aligned.chars;
        if self.units.len() + positions.len() > MARKER_COUNT as usize {
            return None;
        }

        let key = Arc::as_ptr(&map.source).cast::<u8>() as usize;
        let group = *self.group_ids.entry(key).or_insert_with(|| {
            self.groups.push(Group {
                source: Arc::clone(&map.source),
                shown: HashSet::new(),
            });
            self.groups.len() - 1
        });
        self.groups[group]
            .shown
            .extend(map.chars.iter().flatten().copied());

        let mut markers = String::with_capacity(positions.len() * 4);
        for chars in positions.iter() {
            let start = self.offsets.len();
            self.offsets.extend(
                map.chars
                    .get(chars.clone())
                    .into_iter()
                    .flatten()
                    .filter_map(|&offset| offset),
            );
            let marker = char::from_u32(FIRST_MARKER + self.units.len() as u32)?;
            markers.push(marker);
            self.units.push(Unit {
                group,
                offsets: start..self.offsets.len(),
            });
        }
        Some(markers)
    }

    /// The logical text for `copied`, or `None` if it holds no markers.
    ///
    /// egui joins the labels of a selection, in the order they were added, with spaces and line
    /// breaks. Labels of one group are merged back into logical order and those joints dropped.
    fn resolve(&self, copied: &str) -> Option<String> {
        if !copied.chars().any(|ch| self.unit_of(ch).is_some()) {
            return None;
        }

        let mut runs: Vec<Run> = Vec::new();
        let mut between = String::new();
        let mut last_offset = None;
        for ch in copied.chars() {
            let Some(unit) = self.unit_of(ch) else {
                between.push(ch);
                continue;
            };
            let offsets = &self.offsets[unit.offsets.clone()];
            match runs.last_mut() {
                Some(run) if run.group == unit.group => {
                    // Text of another widget inside the group, such as an image placeholder,
                    // goes between the source offsets on either side of it.
                    let other = between.trim_matches([' ', '\n']);
                    if !other.is_empty() {
                        let at = [last_offset, offsets.first().copied()]
                            .into_iter()
                            .flatten()
                            .min()
                            .unwrap_or(0);
                        run.inside.push((at, other.to_owned()));
                    }
                    between.clear();
                    run.selected.extend_from_slice(offsets);
                }
                _ => {
                    runs.push(Run {
                        before: std::mem::take(&mut between),
                        group: unit.group,
                        selected: offsets.to_vec(),
                        inside: Vec::new(),
                    });
                    last_offset = None;
                }
            }
            last_offset = offsets.last().copied().or(last_offset);
        }

        let mut out = String::new();
        for mut run in runs {
            run.selected.sort_unstable();
            run.selected.dedup();
            run.inside.sort_by_key(|&(at, _)| at);
            let text = self.groups[run.group].logical_text(&run.selected, &run.inside);
            // egui put a space between two labels not knowing what the markers stood for.
            let needless_space = run.before == " "
                && (out.ends_with(char::is_whitespace)
                    || text.starts_with(|c: char| c.is_whitespace() || c.is_ascii_punctuation()));
            if !needless_space {
                out.push_str(&run.before);
            }
            out.push_str(&text);
        }
        out.push_str(&between);
        Some(out)
    }
}

impl Group {
    /// The characters at the sorted `offsets`, with the whitespace that soft wrapping dropped
    /// between them. A visual selection of right-to-left text can be in several parts of the
    /// source; those are kept apart by a space. `inside` is sorted by offset.
    fn logical_text(&self, offsets: &[u32], inside: &[(u32, String)]) -> String {
        let mut inside = inside.iter().peekable();
        let mut out = String::new();
        let mut end = None;
        for &offset in offsets {
            let at = offset as usize;
            let Some(ch) = self.source.get(at..).and_then(|rest| rest.chars().next()) else {
                continue;
            };
            if let Some(end) = end
                && let Some(gap) = self.source.get(end..at)
            {
                let dropped = gap.char_indices().all(|(i, c)| {
                    (c.is_whitespace() || bidi::is_bidi_control(c))
                        && !self.shown.contains(&((end + i) as u32))
                });
                if dropped {
                    out.extend(gap.chars().filter(|&c| !bidi::is_bidi_control(c)));
                } else if !out.ends_with(char::is_whitespace) && !ch.is_whitespace() {
                    out.push(' ');
                }
            }
            out.push(ch);
            end = Some(at + ch.len_utf8());
            while let Some((_, other)) = inside.next_if(|&&(after, _)| after <= offset) {
                out.push_str(other);
            }
        }
        out.extend(inside.map(|(_, other)| other.as_str()));
        out
    }
}

/// `galley` rebuilt with one cursor position per char of its job's text, which becomes the
/// shown characters in the order they are shown. `None` if its glyphs cannot be told apart by
/// section, in which case egui is left with the galley as it is.
///
/// Which glyphs belong to which chars comes from the sections and their glyph counts, never from
/// the glyphs' `chr`: several glyphs of one cluster report the same one.
fn align(ui: &Ui, galley: &Arc<Galley>) -> Option<Aligned> {
    let job = &galley.job;
    let text_of = |section: &LayoutSection| job.text.get(section.byte_range.as_usize());
    let length = job.text.chars().count();
    let positions: usize = galley
        .rows
        .iter()
        .map(|row| row.glyphs.len() + usize::from(row.ends_with_newline))
        .sum();
    let reordered = job
        .sections
        .iter()
        .any(|section| text_of(section).is_some_and(is_reordered));
    // A joined emoji sequence has one position per char as it is, but a selection could end inside.
    if positions == length && !reordered && !job.text.contains('\u{200D}') {
        return Some(Aligned {
            galley: Arc::clone(galley),
            chars: (0..length).map(|i| i..i + 1).collect(),
        });
    }

    let probed = probe(ui, job)?;
    let mut counts = probed.rows.iter().map(|row| &row.glyphs[..]);
    let mut aligned = Galley::clone(galley);
    let mut text = String::with_capacity(job.text.len());
    let mut chars = Vec::with_capacity(length);
    // The row being rebuilt, its new glyphs, and how many of its old ones are used.
    let (mut row, mut glyphs, mut used) = (0, Vec::new(), 0);
    let mut first_char = 0;
    for section in &job.sections {
        let section_text = text_of(section)?;
        let section_chars: Vec<char> = section_text.chars().collect();
        let old = galley.rows.get(row)?;
        if section_text == "\n" {
            if !old.ends_with_newline || used != old.glyphs.len() {
                return None;
            }
            set_glyphs(aligned.rows.get_mut(row)?, std::mem::take(&mut glyphs));
            (row, used) = (row + 1, 0);
            text.push('\n');
            chars.push(first_char..first_char + 1);
        } else {
            let count = counts.next()?.len();
            let run = old.glyphs.get(used..used + count)?;
            used += count;
            let start = glyphs.len();
            if is_reordered(section_text) {
                let clusters = clusters(&section_chars);
                let each: Vec<usize> = clusters
                    .iter()
                    .map(|_| counts.next().map(|run| shaped(run).len()))
                    .collect::<Option<_>>()?;
                let shaped = shaped(run);
                // The glyphs show the letters last to first, also those of one cluster: in lam
                // and alef, the alef is on the left.
                let order: Vec<usize> = letters(&section_chars)
                    .into_iter()
                    .rev()
                    .flatten()
                    .collect();
                if each.iter().sum::<usize>() == shaped.len() {
                    let mut rest = shaped;
                    for (cluster, &count) in clusters.iter().zip(&each).rev() {
                        let (own, after) = rest.split_at_checked(count)?;
                        rest = after;
                        let first = glyphs.len();
                        glyphs.extend(fitted(own, cluster.len())?);
                        let shown: Vec<char> = order[first - start..][..cluster.len()]
                            .iter()
                            .map(|&i| section_chars[i])
                            .collect();
                        place_cursors(&mut glyphs[first..], &shown);
                    }
                } else {
                    // The font merged or split glyphs across letters: the letters share the
                    // width of the whole section.
                    let shown: Vec<char> = order.iter().map(|&i| section_chars[i]).collect();
                    glyphs.extend(fitted(shaped, shown.len())?);
                    place_cursors(&mut glyphs[start..], &shown);
                }
                for i in order {
                    text.push(section_chars[i]);
                    chars.push(first_char + i..first_char + i + 1);
                }
            } else {
                if run.len() < section_chars.len() {
                    return None;
                }
                glyphs.extend(fitted(run, section_chars.len())?);
                for letter in letters(&section_chars) {
                    if letter.len() > 1 {
                        place_cursors(&mut glyphs[start..][letter.clone()], &section_chars[letter]);
                    }
                }
                for (i, &c) in section_chars.iter().enumerate() {
                    text.push(c);
                    chars.push(first_char + i..first_char + i + 1);
                }
            }
        }
        first_char += section_chars.len();
    }
    if row + 1 != galley.rows.len() || used != galley.rows.get(row)?.glyphs.len() {
        return None;
    }
    set_glyphs(aligned.rows.get_mut(row)?, glyphs);
    Arc::make_mut(&mut aligned.job).text = text;
    Some(Aligned {
        galley: Arc::new(aligned),
        chars: chars.into(),
    })
}

/// Whether the glyphs of a section of this text are in another order than its chars.
fn is_reordered(text: &str) -> bool {
    text.chars().nth(1).is_some() && bidi::shapes_rtl(text)
}

/// Whether the pointer has no business between `chars[i]` and the char before it.
fn is_attached(chars: &[char], i: usize) -> bool {
    let c = chars[i];
    bidi::is_combining_mark(c)
        || matches!(
            c,
            '\u{200C}' | '\u{200D}' | '\u{FE00}'..='\u{FE0F}' | '\u{1F3FB}'..='\u{1F3FF}'
        )
        // The next emoji of a sequence held together by a joiner.
        || (i > 0 && chars[i - 1] == '\u{200D}' && c >= '\u{2600}' && !bidi::is_rtl_script_char(c))
}

/// Each letter or emoji with all that is attached to it, as ranges of `chars`.
fn letters(chars: &[char]) -> Vec<Range<usize>> {
    let mut letters: Vec<Range<usize>> = Vec::new();
    for i in 0..chars.len() {
        match letters.last_mut() {
            Some(letter) if is_attached(chars, i) => letter.end = i + 1,
            _ => letters.push(i..i + 1),
        }
    }
    letters
}

/// The letters that are shaped together. Lam and alef are one glyph in many fonts.
fn clusters(chars: &[char]) -> Vec<Range<usize>> {
    let mut clusters: Vec<Range<usize>> = Vec::new();
    for letter in letters(chars) {
        let alef = matches!(
            chars[letter.start],
            '\u{0622}' | '\u{0623}' | '\u{0625}' | '\u{0627}'
        );
        match clusters.last_mut() {
            Some(cluster)
                if alef
                    && chars[cluster.start] == '\u{0644}'
                    && chars[cluster.start + 1..letter.start]
                        .iter()
                        .all(|&mark| bidi::is_combining_mark(mark)) =>
            {
                cluster.end = letter.end;
            }
            _ => clusters.push(letter),
        }
    }
    clusters
}

/// Lays out on a row of its own every section of `job` that is not a line break, followed by each
/// of its clusters if it is reordered. Sections are shaped on their own, so the rows count their
/// glyphs.
fn probe(ui: &Ui, job: &LayoutJob) -> Option<Arc<Galley>> {
    let mut probe = LayoutJob::default();
    probe.wrap.max_width = f32::INFINITY;
    let mut rows = 0;
    for section in &job.sections {
        let text = job.text.get(section.byte_range.as_usize())?;
        if text == "\n" {
            continue;
        }
        if text.contains('\n') {
            return None;
        }
        let mut row = |text: &str| {
            for piece in [text, "\n"] {
                let start = ByteIndex(probe.text.len());
                probe.text.push_str(piece);
                probe.sections.push(LayoutSection {
                    leading_space: section.leading_space,
                    byte_range: start..ByteIndex(probe.text.len()),
                    format: section.format.clone(),
                });
            }
            rows += 1;
        };
        row(text);
        if is_reordered(text) {
            let chars: Vec<char> = text.chars().collect();
            for cluster in clusters(&chars) {
                row(&chars[cluster].iter().collect::<String>());
            }
        }
    }
    let probed = ui.fonts_mut(|f| f.layout_job(probe));
    (probed.rows.len() >= rows).then_some(probed)
}

/// The glyphs of a right-to-left run without the zero-width fillers epaint puts after them.
fn shaped(run: &[Glyph]) -> &[Glyph] {
    let fillers = run
        .iter()
        .rev()
        .take_while(|g| g.advance_width <= 0.0 && g.uv_rect.is_nothing())
        .count()
        .min(run.len().saturating_sub(1));
    &run[..run.len() - fillers]
}

/// Places the cursor positions of glyphs that show `chars` together, such as a letter with its
/// marks or the two letters of a ligature. The letters share the width evenly. The positions of
/// marks are put at the middle of their letter, which egui's hit testing steps over, so that the
/// pointer cannot part the two. Only the cursor moves; the glyphs are already in the mesh.
fn place_cursors(glyphs: &mut [Glyph], chars: &[char]) {
    let (mut left, mut right) = (f32::INFINITY, f32::NEG_INFINITY);
    for glyph in glyphs.iter() {
        left = left.min(glyph.pos.x);
        right = right.max(glyph.max_x());
    }
    let letters = letters(chars);
    let share = (right - left) / letters.len() as f32;
    for (n, letter) in letters.into_iter().enumerate() {
        let x = left + share * n as f32;
        for i in letter.clone() {
            let Some(glyph) = glyphs.get_mut(i) else {
                return;
            };
            (glyph.pos.x, glyph.advance_width) = if i == letter.start {
                (x, share)
            } else {
                (x + share / 2.0, 0.0)
            };
        }
    }
}

/// `glyphs` cut or extended to `len`. Surplus zero-width glyphs go first.
fn fitted(glyphs: &[Glyph], len: usize) -> Option<Vec<Glyph>> {
    let mut glyphs = glyphs.to_vec();
    while glyphs.len() > len {
        match glyphs.iter().rposition(|g| g.advance_width <= 0.0) {
            Some(i) => {
                glyphs.remove(i);
            }
            None => glyphs.truncate(len),
        }
    }
    while glyphs.len() < len {
        glyphs.push(cursor_after(glyphs.last()?));
    }
    Some(glyphs)
}

/// A zero-width glyph that only holds a cursor position at the right edge of `glyph`.
fn cursor_after(glyph: &Glyph) -> Glyph {
    let mut after = *glyph;
    after.pos.x = glyph.max_x();
    after.advance_width = 0.0;
    after.uv_rect = Default::default();
    after
}

fn set_glyphs(placed: &mut PlacedRow, mut glyphs: Vec<Glyph>) {
    let row = Arc::make_mut(&mut placed.row);
    // egui recolors selected text by vertex ranges; a glyph without vertices starts where the
    // next one does.
    let mut next = row.visuals.glyph_vertex_range.end as u32;
    for glyph in glyphs.iter_mut().rev() {
        if glyph.uv_rect.is_nothing() {
            glyph.first_vertex = next;
        }
        next = glyph.first_vertex;
    }
    row.glyphs = glyphs;
}

/// `galley`, ready for a selectable label. `map` is `None` for text that was never reordered.
pub(crate) fn copyable(ui: &Ui, galley: Arc<Galley>, map: Option<&SourceMap>) -> Arc<Galley> {
    let Some(map) = map else {
        return galley;
    };
    let ctx = ui.ctx();
    let Some(plugin) = ctx.plugin_opt::<BidiCopy>() else {
        ctx.add_plugin(BidiCopy::default());
        return galley;
    };
    let mut plugin = plugin.lock();
    if !plugin.selecting {
        return galley;
    }
    let Some(aligned) = plugin.aligned(ui, &galley) else {
        return galley;
    };
    if !plugin.capturing {
        return aligned.galley;
    }
    let Some(markers) = plugin.register(&aligned, map) else {
        return aligned.galley;
    };
    let mut marked = Galley::clone(&aligned.galley);
    Arc::make_mut(&mut marked.job).text = markers;
    Arc::new(marked)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::bidi::{DirHint, StyledSpan, TextDir};
    use crate::fonts::FontManager;
    use egui::{Color32, FontId, TextFormat};

    /// A small seeded generator (xorshift64*).
    pub(crate) struct Rng(pub(crate) u64);

    impl Rng {
        pub(crate) fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % n
        }

        fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
            from[self.below(from.len())]
        }
    }

    const LETTERS: [&[&str]; 3] = [
        &[
            "alpha",
            "beta",
            "Rust",
            "naïve",
            "cafe\u{301}",
            "office",
            "x",
        ],
        &[
            "مرحبا",
            "بالعالم",
            "مَرْحَبًا",
            "لا",
            "للآن",
            "إله",
            "الله",
            "كتاب\u{200C}ها",
            "سلامٌ",
            "شَدَّة",
            "و",
        ],
        &["שלום", "שָׁלוֹם", "עוֹלָם", "אבג", "ו"],
    ];
    const OTHERS: [&str; 17] = [
        "123",
        "2024",
        "١٢٣",
        "۴۵۶",
        "٥٠٪",
        "1,234.5",
        "١٬٢٣٤٫٥",
        "❤️",
        "❤️❤️",
        "⚠️",
        "👨\u{200D}👩\u{200D}👧",
        "👍🏽",
        "🇸🇦",
        "1️⃣",
        "✌🏿",
        "🏳️\u{200D}🌈",
        "e\u{301}\u{301}",
    ];
    const ENDINGS: [&str; 9] = ["", "", "", ".", ",", "!", "؟", "،", ":"];

    /// One paragraph of `words` words that mix scripts, marks, emoji clusters and repetitions.
    pub(crate) fn random_text(rng: &mut Rng, words: usize) -> String {
        let mut text: Vec<String> = Vec::new();
        for i in 0..words {
            if i > 0 && rng.below(6) == 0 {
                let again = text[rng.below(i)].clone();
                text.push(again);
                continue;
            }
            let script = rng.below(LETTERS.len());
            // A letter first, so that the line is never read as a list or a quote.
            let mut word = if i == 0 || rng.below(3) > 0 {
                rng.pick(LETTERS[script]).to_owned()
            } else {
                rng.pick(&OTHERS).to_owned()
            };
            if rng.below(8) == 0 {
                word.push_str(rng.pick(&OTHERS));
            }
            if i > 0 && rng.below(10) == 0 {
                word = format!("({word})");
            }
            word.push_str(rng.pick(&ENDINGS));
            text.push(word);
        }
        text.join(" ")
    }

    #[test]
    fn a_full_selection_of_random_text_copies_the_source() {
        let ctx = Context::default();
        FontManager::new().apply_to_context(&ctx, None, None);
        let mut rng = Rng(0x5EED_CAFE);
        let mut mapped = 0;
        for _batch in 0..10 {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                for _ in 0..100 {
                    let words = 1 + rng.below(12);
                    let mut text = random_text(&mut rng, words);
                    if rng.below(8) == 0 {
                        text = format!("{text}\n{}", random_text(&mut rng, 3));
                    }
                    let format = TextFormat::simple(FontId::proportional(14.0), Color32::BLACK);
                    let dir = [TextDir::Ltr, TextDir::Rtl][rng.below(2)];
                    // Narrow enough to wrap, wide enough for the longest word.
                    let width = [240.0, 420.0, f32::INFINITY][rng.below(3)];
                    let (job, map) = ui.fonts_mut(|f| {
                        let span = StyledSpan::new(text.clone(), format);
                        bidi::build_bidi_layout_job_mapped(
                            f,
                            &[span],
                            width,
                            DirHint::Auto,
                            dir,
                            None,
                        )
                    });
                    let Some(map) = map else { continue };
                    let galley = ui.fonts_mut(|f| f.layout_job(job));
                    let aligned = align(ui, &galley).expect(&text);
                    let mut plugin = BidiCopy::default();
                    let markers = plugin.register(&aligned, &map).expect(&text);
                    let copied = plugin.resolve(&markers).expect(&text);
                    assert_eq!(copied, text, "{dir:?} at {width}");
                    assert!(copied.chars().all(|c| u32::from(c) < FIRST_MARKER));
                    mapped += 1;
                }
            });
            output.textures_delta.clear();
        }
        assert!(mapped > 700, "only {mapped} rounds were reordered");
    }

    #[test]
    fn aligned_galleys_have_one_position_per_char_and_paint_the_same() {
        let ctx = Context::default();
        FontManager::new().apply_to_context(&ctx, None, None);
        for text in [
            "مرحبا بالعالم",
            "مَرْحَبًا بِكُمْ",
            "لا إله، سلامٌ للآن",
            "می\u{200C}شود کتاب\u{200C}ها",
            "שָׁלוֹם עוֹלָם",
            "السعر ١٢٣ ريال (جديد) كيف؟",
            "Hello ❤️ ❤️ مرحبا and goodbye",
            "שלום❤️ ❤️ 👨\u{200D}👩\u{200D}👧 👍🏽 🇸🇦🇸🇦",
            "The discount is ٥٠٪ for all customers today",
            "a مرحبا b ١٬٢٣٤٫٥ c",
            "سطر\nثان",
        ] {
            for dir in [TextDir::Ltr, TextDir::Rtl] {
                let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    let format = TextFormat::simple(FontId::proportional(16.0), Color32::BLACK);
                    let (job, _) = bidi::layout_ui_text_mapped(text, format, dir);
                    let length = job.text.chars().count();
                    let galley = ui.fonts_mut(|f| f.layout_job(job));
                    let aligned = align(ui, &galley).expect(text);

                    assert_eq!(aligned.chars.len(), length, "{text:?} in {dir:?}");
                    assert_eq!(aligned.galley.job.text.chars().count(), length);
                    assert_eq!(aligned.galley.end().index.0, length, "{text:?} in {dir:?}");
                    let mut covered = vec![false; length];
                    for chars in aligned.chars.iter() {
                        covered[chars.clone()].fill(true);
                    }
                    assert!(covered.iter().all(|&c| c), "{text:?} in {dir:?}");
                    for (before, after) in galley.rows.iter().zip(&aligned.galley.rows) {
                        assert_eq!(before.visuals.mesh, after.visuals.mesh, "{text:?}");
                        let mut x = f32::NEG_INFINITY;
                        let mut vertex = 0;
                        for glyph in &after.glyphs {
                            assert!(glyph.pos.x >= x - 1.0, "{text:?}: cursor order");
                            assert!(glyph.first_vertex >= vertex, "{text:?}: vertex order");
                            (x, vertex) = (glyph.pos.x, glyph.first_vertex);
                        }
                    }
                });
                output.textures_delta.clear();
            }
        }
    }
}
