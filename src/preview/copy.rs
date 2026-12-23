//! Copying right-to-left text from the preview.
//!
//! egui copies a selection by slicing `galley.text()` with the selected cursor positions, one per
//! glyph. For a BiDi galley that text is in visual order, has a line break at every soft wrap, and
//! does not have one character per glyph. So on the passes in which egui reads label text, each
//! label gets a text of private markers instead, one per cursor position, and the copied markers
//! are then replaced with the logical text they stand for. Painting only reads the glyphs, so
//! nothing on screen changes.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use egui::epaint::text::{ByteRangeExt, Glyph};
use egui::{Event, Galley, OutputCommand, Plugin, PointerButton, Ui};

use crate::bidi::{self, SourceMap};

/// Markers are taken from the unassigned planes 4 to 13, which no real text uses.
const FIRST_MARKER: u32 = 0x40000;
const MARKER_COUNT: u32 = 0xA0000;

/// One cursor position of a registered galley.
struct Unit {
    group: usize,
    /// Its source offsets, as a range of `BidiCopy::offsets`. Empty for a filler glyph.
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
    /// Whether egui reads label text in this pass.
    capturing: bool,
    released_last_pass: bool,
    groups: Vec<Group>,
    group_ids: HashMap<usize, usize>,
    units: Vec<Unit>,
    offsets: Vec<u32>,
}

impl Plugin for BidiCopy {
    fn debug_name(&self) -> &'static str {
        "MyMdBidiCopy"
    }

    fn on_begin_pass(&mut self, ui: &mut Ui) {
        self.groups.clear();
        self.group_ids.clear();
        self.units.clear();
        self.offsets.clear();

        let has_selection = ui
            .ctx()
            .plugin_opt::<egui::text_selection::LabelSelectionState>()
            .is_some_and(|state| state.lock().has_selection());
        let (copy, down, released, multi_click, key) = ui.input(|i| {
            let pressed = |e: &Event| matches!(e, Event::Key { pressed: true, .. });
            (
                i.events
                    .iter()
                    .any(|e| matches!(e, Event::Copy | Event::Cut)),
                i.pointer.any_down(),
                i.pointer.any_released(),
                i.pointer.button_double_clicked(PointerButton::Primary)
                    || i.pointer.button_triple_clicked(PointerButton::Primary),
                i.events.iter().any(pressed),
            )
        });
        // egui also reports a settled selection (for the preview's Copy menu) on the pass of the
        // release or the one after it. A double or triple click, and a key that moves by words,
        // look for word boundaries in the label text, so those passes must see the real text.
        let settling = !down && !multi_click && !key && (released || self.released_last_pass);
        self.capturing = copy || (settling && has_selection);
        self.released_last_pass = released || key;
    }

    // Runs after egui's `LabelSelectionState`, which was added first and emits the copied text.
    fn on_end_pass(&mut self, ui: &mut Ui) {
        if self.units.is_empty() {
            return;
        }
        ui.ctx().output_mut(|output| {
            for command in &mut output.commands {
                if let OutputCommand::CopyText(text) | OutputCommand::TextSelectionSettled(text) =
                    command
                    && let Some(logical) = self.resolve(text)
                {
                    *text = logical;
                }
            }
        });
    }
}

impl BidiCopy {
    fn unit_of(&self, ch: char) -> Option<&Unit> {
        let index = u32::from(ch).checked_sub(FIRST_MARKER)?;
        self.units.get(index as usize)
    }

    fn register(&mut self, galley: &Galley, map: &SourceMap) -> Option<String> {
        let positions = chars_per_position(galley);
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
        for chars in positions {
            let start = self.offsets.len();
            self.offsets.extend(
                map.chars
                    .get(chars)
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

/// For each cursor position of `galley` (one per glyph and one per line break), the range of
/// `char`s of the job's text that it stands for.
fn chars_per_position(galley: &Galley) -> Vec<Range<usize>> {
    // `None` is a line break.
    let mut glyphs: Vec<Option<&Glyph>> = Vec::new();
    for row in &galley.rows {
        glyphs.extend(row.glyphs.iter().map(Some));
        if row.ends_with_newline {
            glyphs.push(None);
        }
    }

    let mut positions = vec![0..0; glyphs.len()];
    let mut next = 0;
    let mut first_char = 0;
    for section in &galley.job.sections {
        let range = section.byte_range.as_usize();
        let Some(text) = galley.job.text.get(range) else {
            break;
        };
        let chars: Vec<char> = text.chars().collect();
        let (rest, out) = (&glyphs[next..], &mut positions[next..]);
        if text == "\n" {
            if let (Some(None), Some(position)) = (rest.first(), out.first_mut()) {
                *position = first_char..first_char + 1;
                next += 1;
            }
        } else if bidi::shapes_rtl(text) {
            next += claim_rtl(rest, &chars, first_char, out);
        } else {
            next += claim_ltr(rest, &chars, first_char, out);
        }
        first_char += chars.len();
    }
    positions
}

/// Match the leading glyphs of `glyphs` to the `chars` of a section shaped left to right, whose
/// first char is number `base` of the job. Returns how many glyphs the section has.
fn claim_ltr(
    glyphs: &[Option<&Glyph>],
    chars: &[char],
    base: usize,
    positions: &mut [Range<usize>],
) -> usize {
    let mut claimed = 0;
    let mut used = 0;
    let mut last: Option<usize> = None;
    while claimed < chars.len()
        && let Some(Some(glyph)) = glyphs.get(used)
    {
        if let Some(skipped) = chars[claimed..].iter().position(|&c| c == glyph.chr) {
            let at = claimed + skipped;
            // A char the shaper gave no glyph goes with the glyph before it.
            if let Some(last) = last {
                positions[last].end = base + at;
            }
            let start = if last.is_none() { 0 } else { at };
            positions[used] = base + start..base + at + 1;
            claimed = at + 1;
            last = Some(used);
        } else if claimed == 0 || glyph.chr != chars[claimed - 1] {
            break;
        }
        used += 1;
    }
    if let Some(last) = last {
        positions[last].end = base + chars.len();
    }
    used
}

/// [`claim_ltr`] for a section shaped right to left. Its glyphs come in visual order, the reverse
/// of `chars`, followed by the zero-width fillers epaint adds.
fn claim_rtl(
    glyphs: &[Option<&Glyph>],
    chars: &[char],
    base: usize,
    positions: &mut [Range<usize>],
) -> usize {
    // `chars[..unclaimed]` have no glyph yet.
    let mut unclaimed = chars.len();
    let mut used = 0;
    let mut last = None;
    let mut after_mark = false;
    while let Some(Some(glyph)) = glyphs.get(used) {
        if after_mark && chars.get(unclaimed) == Some(&glyph.chr) {
            // The base letter of the mark before it.
            positions[used] = positions[used - 1].clone();
        } else if let Some(at) = chars[..unclaimed].iter().rposition(|&c| c == glyph.chr) {
            positions[used] = base + at..base + unclaimed;
            unclaimed = at;
            last = Some(used);
        } else {
            break;
        }
        after_mark = glyph.advance_width <= 0.0;
        used += 1;
    }
    if unclaimed > 0
        && let Some(last) = last
    {
        positions[last].start = base;
    }

    let mut fillers = 1;
    while fillers < chars.len()
        && let Some(Some(glyph)) = glyphs.get(used)
        && glyph.advance_width <= 0.0
        && glyph.uv_rect.is_nothing()
    {
        fillers += 1;
        used += 1;
    }
    used
}

/// `galley`, ready for a selectable label. On the passes in which egui copies label text its text
/// is replaced by markers, which are turned into the logical text of `map` after the pass.
/// `map` is `None` for text that was never reordered.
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
    if !plugin.capturing {
        return galley;
    }
    let Some(markers) = plugin.register(&galley, map) else {
        return galley;
    };
    let mut marked = Arc::unwrap_or_clone(galley);
    Arc::make_mut(&mut marked.job).text = markers;
    Arc::new(marked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bidi::TextDir;
    use crate::fonts::FontManager;
    use egui::{Color32, Context, FontId, TextFormat};

    #[test]
    fn every_cursor_position_maps_to_the_chars_of_its_glyph() {
        let ctx = Context::default();
        FontManager::new().apply_to_context(&ctx, None, None);
        for text in [
            "مرحبا بالعالم",
            "مَرْحَبًا بِكُمْ",
            "لا إله، سلام",
            "می\u{200C}شود کتاب\u{200C}ها",
            "שָׁלוֹם עוֹלָם",
            "السعر ١٢٣ ريال (جديد)",
            "بب اا",
            "The discount is ٥٠٪ for all customers today",
            "a مرحبا b ١٬٢٣٤٫٥ c",
            "سطر\nثان",
        ] {
            for dir in [TextDir::Ltr, TextDir::Rtl] {
                let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    let format = TextFormat::simple(FontId::proportional(16.0), Color32::BLACK);
                    let (job, map) = bidi::layout_ui_text_mapped(text, format, dir);
                    assert_eq!(job.text.chars().count(), map.chars.len(), "{text:?}");
                    let galley = ui.fonts_mut(|f| f.layout_job(job));
                    let chars: Vec<char> = galley.job.text.chars().collect();
                    let glyphs: Vec<Option<char>> = galley
                        .rows
                        .iter()
                        .flat_map(|row| {
                            let newline = row.ends_with_newline.then_some(None);
                            row.glyphs.iter().map(|g| Some(g.chr)).chain(newline)
                        })
                        .collect();
                    let positions = chars_per_position(&galley);
                    assert_eq!(positions.len(), glyphs.len(), "{text:?}");
                    let mut covered = vec![false; chars.len()];
                    for (position, glyph) in positions.iter().zip(&glyphs) {
                        if !position.is_empty() {
                            let glyph = glyph.unwrap_or('\n');
                            assert_eq!(chars[position.start], glyph, "{text:?} in {dir:?}");
                        }
                        covered[position.clone()].fill(true);
                    }
                    assert!(
                        covered.iter().all(|&c| c),
                        "{text:?} in {dir:?}: {positions:?}"
                    );
                });
                output.textures_delta.clear();
            }
        }
    }
}
