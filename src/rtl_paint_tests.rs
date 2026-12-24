//! Headless paint probes: where the UI actually paints its text, in English (LTR) and Arabic
//! (RTL), at 900x600 with the app's own fonts.

use egui::{
    Button, Checkbox, Color32, Context, FontFamily, FontId, Pos2, Rect, Shape, TextFormat, Ui,
    Vec2,
};

use crate::bidi::{self, DirHint, TextDir};
use crate::compare::CompareSession;
use crate::compare::view::render_compare_view;
use crate::document::Document;
use crate::file_tree::{FileTree, render_file_tree};
use crate::fonts::{AppliedFonts, FontManager};
use crate::i18n::{I18n, LocaleRegistry};
use crate::model::{
    CsvDelimiter, FileType, HeadingAnchor, StructuredViewMode, ThemePalette, ViewMode, ZoomState,
};
use crate::preview::PreviewCache;
use crate::structured::StructuredPreviewCache;
use crate::tab::Tab;
use crate::tab_bar::{TabBarState, render_tab_bar};
use crate::theme::ThemeRegistry;
use crate::toolbar::{
    render_disk_conflict_banner, render_outline_panel, render_status_bar, ui_menu_text,
    ui_widget_text,
};
use crate::updater::UpdateState;

const SCREEN: Vec2 = Vec2::new(900.0, 600.0);
const LOCALES: [&str; 2] = ["en", "ar"];

struct Painted {
    text: String,
    elided: bool,
    rect: Rect,
    clip: Rect,
}

struct Probe {
    ctx: Context,
    fonts: AppliedFonts,
    i18n: I18n,
    palette: ThemePalette,
}

impl Probe {
    fn new(locale: &str) -> Self {
        let ctx = Context::default();
        let fonts = FontManager::new().apply_to_context(&ctx, None, None);
        Self {
            ctx,
            fonts,
            i18n: LocaleRegistry::new_with_builtins().build_i18n(locale),
            palette: ThemeRegistry::new_with_builtins().get("github_light").clone(),
        }
    }

    fn dir(&self) -> TextDir {
        self.i18n.direction()
    }

    /// The painted form of a localized string (RTL strings are in visual section order).
    fn label(&self, key: &str) -> String {
        bidi::layout_ui_text(self.i18n.t(key), TextFormat::default(), self.dir()).text
    }

    /// Run a few frames so sizes settle, and return every text painted in the last one.
    fn paint(&self, mut add: impl FnMut(&mut Ui)) -> Vec<Painted> {
        let mut painted = Vec::new();
        for frame in 0..4 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SCREEN)),
                time: Some(f64::from(frame)),
                ..Default::default()
            };
            let mut output = self.ctx.run_ui(input, |ui| add(ui));
            painted.clear();
            for clipped in &output.shapes {
                collect_text(&clipped.shape, clipped.clip_rect, &mut painted);
            }
            output.textures_delta.clear();
        }
        painted
    }
}

fn collect_text(shape: &Shape, clip: Rect, out: &mut Vec<Painted>) {
    match shape {
        Shape::Vec(shapes) => {
            for inner in shapes {
                collect_text(inner, clip, out);
            }
        }
        Shape::Text(text) => out.push(Painted {
            text: text.galley.job.text.clone(),
            elided: text.galley.elided || text.galley.job.text.contains('…'),
            rect: text.galley.rect.translate(text.pos.to_vec2()),
            clip,
        }),
        _ => {}
    }
}

fn find<'a>(painted: &'a [Painted], needle: &str) -> &'a Painted {
    painted
        .iter()
        .find(|p| p.text.contains(needle))
        .unwrap_or_else(|| {
            let all: Vec<&str> = painted.iter().map(|p| p.text.as_str()).collect();
            panic!("nothing painted contains {needle:?}; painted: {all:?}")
        })
}

/// The whole text is on screen and inside its clip rect.
fn assert_fully_visible(p: &Painted) {
    let screen = Rect::from_min_size(Pos2::ZERO, SCREEN);
    let allowed = p.clip.intersect(screen).expand(1.0);
    assert!(
        allowed.contains_rect(p.rect),
        "{:?} painted at {:?}, outside its clip {:?}",
        p.text,
        p.rect,
        p.clip
    );
}

fn assert_top_at_most(p: &Painted, limit: f32) {
    assert_fully_visible(p);
    assert!(
        p.rect.bottom() <= limit,
        "{:?} painted at {:?}, expected above y={limit}",
        p.text,
        p.rect
    );
}

fn render_structured(
    probe: &Probe,
    cache: &mut StructuredPreviewCache,
    ui: &mut Ui,
    text: &str,
    file_type: FileType,
    mode: StructuredViewMode,
) {
    cache.render(
        ui,
        text,
        1,
        file_type,
        mode,
        ViewMode::PreviewOnly,
        CsvDelimiter::Auto,
        true,
        None,
        &probe.palette,
        ZoomState::default(),
        &probe.i18n,
    );
}

#[test]
fn csv_table_keeps_filter_and_header_at_top_and_cells_inside_their_clip() {
    let csv = "name,city\nمرحبا,שלום\nalice,paris\n";
    for locale in LOCALES {
        let probe = Probe::new(locale);
        let mut cache = StructuredPreviewCache::new();
        let painted = probe.paint(|ui| {
            render_structured(
                &probe,
                &mut cache,
                ui,
                csv,
                FileType::Csv,
                StructuredViewMode::Table,
            );
        });
        assert_top_at_most(find(&painted, &probe.label("table.filter_hint")), 80.0);
        assert_top_at_most(find(&painted, "name"), 120.0);
        for cell in ["alice", "paris", "مرحبا", "שלום"] {
            assert_top_at_most(find(&painted, cell), 220.0);
        }
    }
}

#[test]
fn json_tree_rows_sit_below_a_compact_toolbar_and_rtl_values_follow_their_key() {
    let json = r#"{"greeting":"مرحبا","shalom":"שלום"}"#;
    for locale in LOCALES {
        let probe = Probe::new(locale);
        let mut cache = StructuredPreviewCache::new();
        let painted = probe.paint(|ui| {
            render_structured(
                &probe,
                &mut cache,
                ui,
                json,
                FileType::Json,
                StructuredViewMode::Tree,
            );
        });
        let hint = find(&painted, &probe.label("tree.filter_hint"));
        assert_top_at_most(hint, 80.0);
        for (key, value) in [("greeting", "مرحبا"), ("shalom", "שלום")] {
            let key = find(&painted, key);
            let value = find(&painted, value);
            assert_top_at_most(key, 220.0);
            assert_top_at_most(value, 220.0);
            assert!(key.rect.top() >= hint.rect.bottom(), "row overlaps the toolbar");
            assert!(
                value.rect.left() >= key.rect.right() - 0.5,
                "{locale}: value {:?} overlaps key {:?}",
                value.rect,
                key.rect
            );
        }
    }
}

#[test]
fn compare_view_header_is_compact_and_diff_rows_are_visible() {
    for locale in LOCALES {
        let probe = Probe::new(locale);
        let doc = Document::new_starter_with_type(FileType::PlainText, "alpha\nbravo\n".to_owned());
        let mut session = CompareSession::with_clipboard("alpha\ncharlie\n".to_owned());
        let painted = probe.paint(|ui| {
            render_compare_view(
                ui,
                &mut session,
                &doc,
                &probe.palette,
                ZoomState::default(),
                true,
                &FontFamily::Monospace,
                &probe.i18n,
            );
        });
        assert_top_at_most(find(&painted, &probe.label("compare.pick_file")), 80.0);
        assert_top_at_most(find(&painted, &probe.label("compare.close")), 80.0);
        for row in ["alpha", "bravo", "charlie"] {
            assert_top_at_most(find(&painted, row), 220.0);
        }
    }
}

#[test]
fn file_tree_bars_are_compact_and_rows_are_anchored_at_the_start_edge() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.md"), "a").unwrap();
    std::fs::write(dir.path().join("ملاحظات.md"), "b").unwrap();
    for locale in LOCALES {
        let probe = Probe::new(locale);
        let mut tree = FileTree::new();
        assert!(tree.set_root(&probe.ctx, dir.path().to_path_buf()));
        let painted = probe.paint(|ui| {
            tree.poll(ui.ctx());
            render_file_tree(ui, &mut tree, &probe.palette, &probe.i18n);
        });
        assert_top_at_most(find(&painted, &probe.label("file_tree.filter_hint")), 80.0);
        for name in ["a.md", "ملاحظات"] {
            let row = find(&painted, name);
            assert_top_at_most(row, 200.0);
            if probe.dir().is_rtl() {
                assert!(row.rect.right() > 800.0, "RTL row at {:?}", row.rect);
            } else {
                assert!(row.rect.left() < 100.0, "LTR row at {:?}", row.rect);
            }
        }
    }
}

fn paint_markdown(probe: &Probe, markdown: &str) -> Vec<Painted> {
    let mut cache = PreviewCache::new();
    cache.set_fonts(
        probe.fonts.preview_family.clone(),
        probe.fonts.preview_bold_family.clone(),
        probe.fonts.preview_inline_code_scale,
        probe.fonts.generation,
    );
    probe.paint(|ui| {
        cache.render(
            ui,
            markdown,
            1,
            None,
            None,
            &probe.palette,
            ZoomState::default(),
            &probe.i18n,
        );
    })
}

#[test]
fn preview_code_block_header_is_compact_and_the_code_shows_below_it() {
    for locale in LOCALES {
        let probe = Probe::new(locale);
        let painted = paint_markdown(&probe, "```rust\nfn main() {}\n```\n\nafterwards\n");
        let header = find(&painted, "rust");
        let copy = find(&painted, &probe.label("preview.copy_button"));
        let code = find(&painted, "main");
        assert_top_at_most(header, 80.0);
        assert_top_at_most(copy, 80.0);
        assert_top_at_most(code, 150.0);
        assert!(code.rect.top() >= header.rect.bottom());
        assert_top_at_most(find(&painted, "afterwards"), 220.0);
    }
}

/// `اليوم [space] Rust [space] هنا` from left to right, one space on each side of `Rust`.
fn assert_rtl_line_around_link(painted: &[Painted]) {
    let left = find(painted, "اليوم").rect;
    let link = find(painted, "Rust").rect;
    let right = find(painted, "هنا").rect;
    let gap_left = link.left() - left.right();
    let gap_right = right.left() - link.right();
    assert!(
        gap_left > 1.5 && gap_right > 1.5 && (gap_left - gap_right).abs() <= 1.5,
        "uneven spacing around the link: {gap_left} / {gap_right} ({left:?} {link:?} {right:?})"
    );
}

#[test]
fn mixed_rtl_link_line_keeps_one_space_on_each_side() {
    let line = "هذا هنا [Rust](https://rust-lang.org) اليوم";
    for locale in LOCALES {
        let probe = Probe::new(locale);
        assert_rtl_line_around_link(&paint_markdown(&probe, line));
        // Inside a list item the parent layout is right-aligned; the row must not flip.
        assert_rtl_line_around_link(&paint_markdown(&probe, &format!("- {line}\n")));
    }
}

#[test]
fn disk_conflict_banner_is_compact() {
    for locale in LOCALES {
        let probe = Probe::new(locale);
        let mut height = 0.0;
        let painted = probe.paint(|ui| {
            height = ui
                .scope(|ui| {
                    render_disk_conflict_banner(ui, "notes.md", &probe.palette, &probe.i18n);
                })
                .response
                .rect
                .height();
        });
        assert!(height < 100.0, "{locale}: banner is {height}px tall");
        assert_top_at_most(find(&painted, "notes.md"), 80.0);
        assert_top_at_most(find(&painted, &probe.label("session.conflict_reload")), 80.0);
    }
}

#[test]
fn status_bar_end_cluster_is_anchored_to_the_end_edge() {
    for locale in LOCALES {
        let probe = Probe::new(locale);
        let doc = Document::new_empty();
        let mut height = 0.0;
        let painted = probe.paint(|ui| {
            height = ui
                .scope(|ui| {
                    render_status_bar(
                        ui,
                        &doc,
                        (1, 1),
                        &probe.palette,
                        ZoomState::default(),
                        None,
                        None,
                        &UpdateState::Idle,
                        DirHint::Auto,
                        false,
                        &probe.i18n,
                    );
                })
                .response
                .rect
                .height();
        });
        assert!(height < 60.0, "{locale}: status bar is {height}px tall");
        let zoom = find(&painted, "100%");
        let file_type = find(
            &painted,
            &bidi::layout_ui_text(
                FileType::Markdown.localized_name(&probe.i18n),
                TextFormat::default(),
                probe.dir(),
            )
            .text,
        );
        let encoding = find(&painted, "UTF-8");
        for item in [zoom, file_type, encoding] {
            assert_top_at_most(item, 60.0);
        }
        if probe.dir().is_rtl() {
            assert!(zoom.rect.right() < 200.0, "zoom at {:?}", zoom.rect);
            assert!(file_type.rect.right() < 320.0, "{:?}", file_type.rect);
            assert!(zoom.rect.right() < file_type.rect.left());
            assert!(file_type.rect.right() < encoding.rect.left());
        } else {
            assert!(zoom.rect.left() > 700.0, "zoom at {:?}", zoom.rect);
            assert!(file_type.rect.left() > 580.0, "{:?}", file_type.rect);
            assert!(zoom.rect.left() > file_type.rect.right());
            assert!(file_type.rect.left() > encoding.rect.right());
        }
    }
}

#[test]
fn rtl_button_and_checkbox_text_stays_inside_the_widget() {
    for locale in LOCALES {
        let probe = Probe::new(locale);
        let mut button = Rect::NOTHING;
        let mut checkbox = Rect::NOTHING;
        let mut checked = false;
        let painted = probe.paint(|ui| {
            let text = ui_menu_text(ui, "حفظ الملف", TextDir::Rtl);
            button = ui.add(Button::new(text)).rect;
            let text = ui_widget_text(
                "שמור קובץ",
                FontId::proportional(13.0),
                Color32::BLACK,
                TextDir::Rtl,
            );
            checkbox = ui.add(Checkbox::new(&mut checked, text)).rect;
        });
        for (needle, widget) in [("الملف", button), ("שמור", checkbox)] {
            let text = find(&painted, needle);
            assert!(
                widget.expand(1.0).contains_rect(text.rect),
                "{locale}: {needle:?} painted at {:?}, widget {widget:?}",
                text.rect
            );
        }
    }
}

#[test]
fn tab_titles_are_painted_inside_their_tab() {
    for locale in LOCALES {
        let probe = Probe::new(locale);
        let tabs: Vec<Tab> = ["ملاحظات.md", "readme.md"]
            .iter()
            .map(|name| {
                let mut doc = Document::new_empty();
                doc.path = Some(std::env::temp_dir().join(name));
                Tab::from_document(doc, false, &probe.fonts)
            })
            .collect();
        let mut state = TabBarState::default();
        let painted = probe.paint(|ui| {
            render_tab_bar(ui, &tabs, 0, false, &mut state, &probe.palette, &probe.i18n);
        });
        let first = find(&painted, "ملاحظات");
        let second = find(&painted, "readme");
        for title in [first, second] {
            assert_top_at_most(title, 60.0);
        }
        // Each title stays in its own tab, so the two never overlap.
        assert!(!first.rect.intersects(second.rect));
        assert_eq!(first.rect.left() > second.rect.left(), probe.dir().is_rtl());
    }
}

/// The digits of `text` as painted, read left to right from the shaped glyphs.
fn painted_digits(ctx: &Context, text: &str, dir: Option<TextDir>) -> String {
    let mut digits = String::new();
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        let font = FontId::proportional(16.0);
        let galley = ui.fonts_mut(|f| match dir {
            Some(dir) => f.layout_job(bidi::layout_ui_text(
                text,
                TextFormat::simple(font, Color32::BLACK),
                dir,
            )),
            None => f.layout_no_wrap(text.to_owned(), font, Color32::BLACK),
        });
        let mut glyphs: Vec<(f32, char)> = galley.rows[0]
            .glyphs
            .iter()
            // Right-to-left clusters also carry blank zero-width filler glyphs; skip them.
            .filter(|g| g.advance_width > 0.0)
            .filter(|g| matches!(g.chr, '\u{0660}'..='\u{0669}' | '\u{06F0}'..='\u{06F9}'))
            .map(|g| (g.pos.x, g.chr))
            .collect();
        glyphs.sort_by(|a, b| a.0.total_cmp(&b.0));
        digits = glyphs.into_iter().map(|(_, c)| c).collect();
    });
    output.textures_delta.clear();
    digits
}

#[test]
fn arabic_indic_and_persian_digits_paint_left_to_right() {
    let probe = Probe::new("en");
    for (text, expected) in [
        ("السعر ١٢٣ ريال", "١٢٣"),
        ("۱۴۰۳", "۱۴۰۳"),
        ("Rust ١٢٣", "١٢٣"),
        ("١٢٣ Rust", "١٢٣"),
    ] {
        for dir in [TextDir::Ltr, TextDir::Rtl] {
            assert_eq!(
                painted_digits(&probe.ctx, text, Some(dir)),
                expected,
                "{text:?} in {dir:?}"
            );
        }
    }
    // Control: shaped without the BiDi builder, a lone digit run comes out backwards.
    assert_eq!(painted_digits(&probe.ctx, "۱۴۰۳", None), "۳۰۴۱");
}

/// One painted line of the preview: its visible glyphs from left to right.
struct Line(Vec<(char, Rect)>);

impl Line {
    /// A point just inside the left edge of glyph `i`.
    fn before(&self, i: usize) -> Pos2 {
        Pos2::new(self.0[i].1.left() + 0.5, self.0[i].1.center().y)
    }

    /// A point just inside the right edge of glyph `i`.
    fn after(&self, i: usize) -> Pos2 {
        Pos2::new(self.0[i].1.right() - 0.5, self.0[i].1.center().y)
    }

    fn end(&self) -> Pos2 {
        self.after(self.0.len() - 1)
    }

    /// The first and last glyph of each space-separated word, from left to right.
    fn words(&self) -> Vec<(usize, usize)> {
        let mut words: Vec<(usize, usize)> = Vec::new();
        for (i, &(c, _)) in self.0.iter().enumerate() {
            if c == ' ' {
                continue;
            }
            match words.last_mut() {
                Some((_, last)) if *last + 1 == i => *last = i,
                _ => words.push((i, i)),
            }
        }
        words
    }
}

/// A preview of one document that takes pointer events.
struct Preview {
    probe: Probe,
    cache: PreviewCache,
    markdown: String,
    /// A text field above the preview, as the editor is in split view.
    field: Option<String>,
    /// Tells the cache that `markdown` changed.
    version: u64,
    frame: u32,
}

impl Preview {
    fn new(locale: &str, markdown: &str) -> Self {
        // A fresh context per document: egui's clock must not run backwards.
        let probe = Probe::new(locale);
        let mut cache = PreviewCache::new();
        cache.set_fonts(
            probe.fonts.preview_family.clone(),
            probe.fonts.preview_bold_family.clone(),
            probe.fonts.preview_inline_code_scale,
            probe.fonts.generation,
        );
        Self {
            probe,
            cache,
            markdown: markdown.to_owned(),
            field: None,
            version: 1,
            frame: 0,
        }
    }

    fn run(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.frame += 1;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SCREEN)),
            time: Some(f64::from(self.frame) * 0.05),
            events,
            ..Default::default()
        };
        let Self {
            probe,
            cache,
            markdown,
            field,
            version,
            ..
        } = self;
        let mut output = probe.ctx.run_ui(input, |ui| {
            if let Some(field) = field {
                ui.add(egui::TextEdit::singleline(field).id(egui::Id::unique("field")));
            }
            cache.render(
                ui,
                markdown,
                *version,
                None,
                None,
                &probe.palette,
                ZoomState::default(),
                &probe.i18n,
            );
        });
        output.textures_delta.clear();
        output
    }

    fn lines(&mut self) -> Vec<Line> {
        for _ in 0..3 {
            self.run(Vec::new());
        }
        let mut glyphs: Vec<(char, Rect)> = Vec::new();
        for clipped in self.run(Vec::new()).shapes {
            if let Shape::Text(text) = clipped.shape {
                for row in &text.galley.rows {
                    let origin = text.pos.to_vec2() + row.pos.to_vec2();
                    glyphs.extend(
                        row.glyphs
                            .iter()
                            .filter(|g| g.advance_width > 0.0)
                            .map(|g| (g.chr, g.logical_rect().translate(origin))),
                    );
                }
            }
        }
        glyphs.sort_by(|a, b| a.1.center().y.total_cmp(&b.1.center().y));
        let mut lines: Vec<Line> = Vec::new();
        for glyph in glyphs {
            match lines.last_mut() {
                Some(line) if (line.0[0].1.center().y - glyph.1.center().y).abs() < 6.0 => {
                    line.0.push(glyph);
                }
                _ => lines.push(Line(vec![glyph])),
            }
        }
        for line in &mut lines {
            line.0.sort_by(|a, b| a.1.left().total_cmp(&b.1.left()));
        }
        lines
    }

    fn button(pos: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// Press Copy and return the clipboard text.
    fn copy(&mut self) -> String {
        self.run(vec![egui::Event::Copy])
            .platform_output
            .commands
            .iter()
            .find_map(|command| match command {
                egui::OutputCommand::CopyText(text) => Some(text.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    /// Run `frames`, then Copy. Also checks that the selection egui reports for the preview's
    /// Copy menu is the same text.
    fn gesture_copy(&mut self, frames: Vec<Vec<egui::Event>>) -> String {
        let mut settled = None;
        for events in frames.into_iter().chain([Vec::new(), Vec::new()]) {
            for command in self.run(events).platform_output.commands {
                match command {
                    egui::OutputCommand::TextSelectionSettled(text) => settled = Some(text),
                    egui::OutputCommand::CopyText(text) => panic!("unasked copy of {text:?}"),
                    _ => {}
                }
            }
        }
        let copied = self.copy();
        assert_eq!(settled.as_deref(), Some(copied.as_str()), "Copy menu text");
        copied
    }

    /// Press at `from`, then Copy at every pixel of the way to `to`, as the highlight grows.
    fn copies_along(&mut self, from: Pos2, to: Pos2) -> Vec<String> {
        self.run(vec![egui::Event::PointerMoved(from)]);
        self.run(vec![Self::button(from, true)]);
        let step = (to.x - from.x).signum();
        let copies = (0..=(to.x - from.x).abs().ceil() as u16)
            .map(|i| {
                let at = Pos2::new(from.x + step * f32::from(i), from.y);
                self.run(vec![egui::Event::PointerMoved(at)]);
                self.copy()
            })
            .collect();
        self.run(vec![Self::button(to, false)]);
        copies
    }

    fn drag_copy(&mut self, start: Pos2, end: Pos2) -> String {
        self.gesture_copy(vec![
            vec![egui::Event::PointerMoved(start)],
            vec![Self::button(start, true)],
            vec![egui::Event::PointerMoved(end)],
            vec![Self::button(end, false)],
        ])
    }

    /// Click `count` times at `start`, holding the last press to drag to `end`.
    fn multi_click_copy(&mut self, count: usize, start: Pos2, end: Pos2) -> String {
        let mut frames = vec![vec![egui::Event::PointerMoved(start)]];
        for _ in 1..count {
            frames.push(vec![Self::button(start, true)]);
            frames.push(vec![Self::button(start, false)]);
        }
        frames.push(vec![Self::button(start, true)]);
        if end != start {
            frames.push(vec![egui::Event::PointerMoved(end)]);
        }
        frames.push(vec![Self::button(end, false)]);
        self.gesture_copy(frames)
    }
}

fn assert_copies(markdown: &str, expected: &str) {
    for locale in LOCALES {
        let mut preview = Preview::new(locale, markdown);
        let lines = preview.lines();
        let (first, last) = (&lines[0], &lines[lines.len() - 1]);
        assert_eq!(
            preview.drag_copy(first.before(0), last.end()),
            expected,
            "copy of {markdown:?} in the {locale} UI"
        );
    }
}

#[test]
fn right_to_left_text_copies_in_logical_order() {
    for text in [
        "مرحبا بالعالم",
        "السعر ١٢٣ ريال",
        "هذا (مهم) جدا، أليس كذلك؟",
        "مَرْحَبًا بِكُمْ لا إله",
        "שָׁלוֹם עוֹלָם",
        "مرحبا Rust 2024 اليوم",
    ] {
        assert_copies(text, text);
    }
    assert_copies("شغّل `cargo test` الآن", "شغّل cargo test الآن");
    assert_copies("سطر أول  \nسطر ثان", "سطر أول\nسطر ثان");
}

#[test]
fn a_selection_across_blocks_keeps_their_order() {
    assert_copies(
        "Intro line\n\nمرحبا بالعالم\n\nالسعر ١٢٣ ريال",
        "Intro line\n\nمرحبا بالعالم\n\nالسعر ١٢٣ ريال",
    );
}

#[test]
fn right_to_left_lines_with_links_copy_in_logical_order() {
    assert_copies(
        "هذا هنا [Rust](https://rust-lang.org) اليوم",
        "هذا هنا Rust اليوم",
    );
    assert_copies(
        "السعر ١٢٣ ريال، [التفاصيل هنا](https://example.com) الآن",
        "السعر ١٢٣ ريال، التفاصيل هنا الآن",
    );
    // Wide enough to wrap into several rows of labels.
    let words = "كلمة أخرى ثم رقم ١٢٣ ".repeat(8);
    let words = words.trim();
    assert_copies(
        &format!("{words} [رابط](https://example.com)"),
        &format!("{words} رابط"),
    );
}

#[test]
fn an_image_placeholder_stays_in_its_place_in_copied_right_to_left_text() {
    assert_copies(
        "نص قبل ![شعار](https://example.com/a.png) بعد الصورة",
        "نص قبل شعار بعد الصورة",
    );
}

#[test]
fn numbers_in_english_lines_copy_in_logical_order() {
    for text in ["Pages ١٢-١٥", "Phone ٠٥٠ ١٢٣ ٤٥٦٧"] {
        assert_copies(text, text);
    }
}

#[test]
fn partial_selection_of_a_right_to_left_line_copies_what_is_highlighted() {
    for locale in LOCALES {
        // Painted left to right as the third, second and first word.
        let mut preview = Preview::new(locale, "واحد اثنان ثلاثة");
        let line = &preview.lines()[0];
        let (left, right) = line.words()[1];
        assert_eq!(
            preview.drag_copy(line.before(left), line.after(right)),
            "اثنان"
        );

        // The two rightmost letters are the first two of the word.
        let mut preview = Preview::new(locale, "مرحبا");
        let line = &preview.lines()[0];
        assert_eq!(preview.drag_copy(line.before(3), line.end()), "مر");

        // From the number to the right edge: the first word and the number, in that order.
        let mut preview = Preview::new(locale, "السعر ١٢٣ ريال");
        let line = &preview.lines()[0];
        let (number, _) = line.words()[1];
        assert_eq!(
            preview.drag_copy(line.before(number), line.end()),
            "السعر ١٢٣"
        );
    }
}

#[test]
fn soft_wraps_add_no_line_break_to_copied_text() {
    let arabic = "هذه جملة طويلة فيها رقم ١٢٣ وكلمات أخرى ".repeat(6);
    assert_copies(arabic.trim(), arabic.trim());
    let english = "Call ٠٥٠ ١٢٣ ٤٥٦٧ and then read pages ١٢-١٥ again ".repeat(6);
    assert_copies(english.trim(), english.trim());
    // One number too long for a line is split by the wrapper.
    let number = "١٢٣٤٥٦٧٨٩".repeat(20);
    assert_copies(&number, &number);
}

#[test]
fn a_selection_across_a_soft_wrap_copies_without_a_line_break() {
    for locale in LOCALES {
        // English: from a word on the first row to a word on the second.
        let text = "alpha ١٢٣ bravo ".repeat(12);
        let mut preview = Preview::new(locale, text.trim());
        let lines = preview.lines();
        assert!(lines.len() > 1, "the paragraph wraps");
        let (first, second) = (&lines[0], &lines[1]);
        let from = first.words()[first.words().len() - 3].0;
        let to = second.words()[1].1;
        let copied = preview.drag_copy(first.before(from), second.after(to));
        assert!(!copied.contains('\n'), "{copied:?}");
        assert!(text.contains(&copied), "{copied:?}");
        assert_eq!(copied.split_whitespace().count(), 5, "{copied:?}");

        // Arabic: the highlight is the end of the first row's glyphs (its first words) and the
        // start of the second row's (its last words), so the two parts are joined by a space.
        let words: Vec<String> = (10..40).map(|i| format!("كلمة{i}")).collect();
        let mut preview = Preview::new(locale, &words.join(" "));
        let lines = preview.lines();
        let (first, second) = (&lines[0], &lines[1]);
        let on_first = first.words().len();
        let on_second = second.words().len();
        let from = first.words()[on_first - 2].0;
        let to = second.words()[1].1;
        let mut expected = words[..2].to_vec();
        expected.extend_from_slice(&words[on_first + on_second - 2..on_first + on_second]);
        assert_eq!(
            preview.drag_copy(first.before(from), second.after(to)),
            expected.join(" ")
        );
    }
}

#[test]
fn double_click_still_selects_a_word_in_a_line_with_arabic_digits() {
    let mut preview = Preview::new("en", "Price ١٢٣ USD");
    let line = &preview.lines()[0];
    let (start, _) = line.words()[2];
    let pos = line.before(start + 1);
    preview.run(vec![egui::Event::PointerMoved(pos)]);
    for _ in 0..2 {
        preview.run(vec![Preview::button(pos, true)]);
        preview.run(vec![Preview::button(pos, false)]);
    }
    preview.run(Vec::new());
    assert_eq!(preview.copy(), "USD");
}

#[test]
fn arabic_indic_and_persian_digits_copy_in_logical_order() {
    for text in ["Total price: ١٢٣ USD", "Year ۱۴۰۳ done"] {
        assert_copies(text, text);
    }
}

#[test]
fn arabic_percent_sign_leaves_the_english_after_it_readable() {
    let text = "The discount is ٥٠٪ for all customers today";
    for locale in LOCALES {
        let mut preview = Preview::new(locale, text);
        let painted: String = preview.lines()[0].0.iter().map(|g| g.0).collect();
        assert_eq!(painted, text);
    }
    assert_copies(text, text);
    // The Arabic decimal and thousands separators, too.
    let separated = "Total ١٬٢٣٤٫٥ or so";
    let mut preview = Preview::new("en", separated);
    let painted: String = preview.lines()[0].0.iter().map(|g| g.0).collect();
    assert_eq!(painted, separated);
    assert_copies(separated, separated);
}

#[test]
fn repeated_emoji_clusters_copy_every_word() {
    for text in [
        "Hello ❤️ ❤️ مرحبا and goodbye",
        "مرحبا ❤️ ❤️ بالعالم",
        "שלום❤️ ❤️",
    ] {
        assert_copies(text, text);
    }
}

/// A point in the middle of the word `index`, counted from the left. Just left of it: from the
/// right half of a one-letter word, egui selects on into the next word, in any language.
fn word_center(line: &Line, index: usize) -> Pos2 {
    let (first, last) = line.words()[index];
    let word = line.0[first].1.union(line.0[last].1);
    word.center() - Vec2::new(1.0, 0.0)
}

/// Double-click the word `index` of the first line.
fn double_click_word(locale: &str, text: &str, index: usize) -> String {
    let mut preview = Preview::new(locale, text);
    let lines = preview.lines();
    let at = word_center(&lines[0], index);
    preview.multi_click_copy(2, at, at)
}

#[test]
fn double_click_copies_exactly_the_clicked_word() {
    for (text, words) in [
        (
            "alpha مرحبا beta gamma delta",
            &["alpha", "مرحبا", "beta", "gamma", "delta"][..],
        ),
        (
            "alpha ١ beta gamma delta",
            &["alpha", "١", "beta", "gamma", "delta"],
        ),
        // Left to right, the digit comes before the Arabic word it follows.
        (
            "alpha مرحبا ١ beta gamma delta",
            &["alpha", "١", "مرحبا", "beta", "gamma", "delta"],
        ),
    ] {
        for locale in LOCALES {
            for (index, &word) in words.iter().enumerate() {
                if word == "١" {
                    continue;
                }
                assert_eq!(
                    double_click_word(locale, text, index),
                    word,
                    "word {index} of {text:?} in the {locale} UI"
                );
            }
        }
    }
}

/// egui extends a double click on a one-letter word to a neighbouring word, in any language.
#[test]
fn double_click_on_a_lone_digit_selects_what_it_does_in_english() {
    for locale in LOCALES {
        let arabic = double_click_word(locale, "alpha ١ beta gamma delta", 1);
        let english = double_click_word(locale, "alpha 1 beta gamma delta", 1);
        assert_eq!(arabic, english.replace('1', "١"), "{locale} UI");
    }
}

#[test]
fn triple_click_copies_the_whole_mixed_line() {
    let text = "alpha مرحبا beta gamma delta ١٢٣ epsilon שָׁלוֹם ❤️ ❤️ eta zeta";
    for locale in LOCALES {
        for index in [0, 2, 6] {
            let mut preview = Preview::new(locale, text);
            let lines = preview.lines();
            let at = word_center(&lines[0], index);
            assert_eq!(preview.multi_click_copy(3, at, at), text, "{locale} UI");
        }
    }
}

#[test]
fn double_click_drag_copies_whole_words() {
    let text = "alpha مرحبا beta gamma delta";
    for locale in LOCALES {
        for (from, to, expected) in [
            (2, 4, "beta gamma delta"),
            (4, 2, "beta gamma delta"),
            (0, 2, "alpha مرحبا beta"),
            (1, 3, "مرحبا beta gamma"),
        ] {
            let mut preview = Preview::new(locale, text);
            let lines = preview.lines();
            let (start, end) = (word_center(&lines[0], from), word_center(&lines[0], to));
            assert_eq!(
                preview.multi_click_copy(2, start, end),
                expected,
                "words {from} to {to} in the {locale} UI"
            );
        }
    }
}

#[test]
fn dragging_over_random_paragraphs_copies_the_source() {
    use crate::preview::copy::tests::{Rng, random_text};

    let mut rng = Rng(0x0DD_BA11);
    for locale in LOCALES {
        let mut preview = Preview::new(locale, "");
        for round in 0..30 {
            let words = 2 + rng.below(40);
            preview.markdown = random_text(&mut rng, words);
            preview.version += 1;
            // A click elsewhere drops the last round's selection, and the pause keeps the next
            // press from counting as a double click.
            let outside = Pos2::new(SCREEN.x - 2.0, SCREEN.y - 2.0);
            preview.run(vec![egui::Event::PointerMoved(outside)]);
            preview.run(vec![Preview::button(outside, true)]);
            preview.run(vec![Preview::button(outside, false)]);
            preview.frame += 20;
            let lines = preview.lines();
            let (first, last) = (&lines[0], &lines[lines.len() - 1]);
            let copied = preview.drag_copy(first.before(0), last.end());
            assert_eq!(copied, preview.markdown, "round {round} in the {locale} UI");
        }
    }
}

/// Points at both ends of `text` on the line that shows it, given from left to right.
fn ends_of(lines: &[Line], text: &str) -> (Pos2, Pos2) {
    for line in lines {
        let shown: String = line.0.iter().map(|g| g.0).collect();
        if let Some(at) = shown.find(text) {
            let first = shown[..at].chars().count();
            return (
                line.before(first),
                line.after(first + text.chars().count() - 1),
            );
        }
    }
    panic!("{text:?} is not on screen");
}

#[test]
fn copy_menu_has_the_text_of_plain_labels_beside_right_to_left_ones() {
    let document =
        "Plain English paragraph\n\n- a list item here\n\n```\nlet code = 1;\n```\n\nمرحبا بالعالم";
    let arabic_as_shown: String = "مرحبا بالعالم".chars().rev().collect();
    for locale in LOCALES {
        for (shown, expected) in [
            ("Plain English paragraph", "Plain English paragraph"),
            ("a list item here", "a list item here"),
            ("let code = 1;", "let code = 1;"),
            (arabic_as_shown.as_str(), "مرحبا بالعالم"),
        ] {
            let mut preview = Preview::new(locale, document);
            let (start, end) = ends_of(&preview.lines(), shown);
            // `drag_copy` also compares the Copy menu's text with this.
            assert_eq!(preview.drag_copy(start, end), expected, "{locale} UI");
        }
    }
}

#[test]
fn copy_menu_never_takes_the_text_of_a_focused_field() {
    let mut preview = Preview::new("en", "Plain English paragraph\n\nمرحبا بالعالم");
    preview.field = Some("typed in a field".to_owned());
    preview.lines();
    let id = egui::Id::unique("field");
    let mut state = egui::TextEdit::load_state(&preview.probe.ctx, id).unwrap_or_default();
    let typed =
        egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(5));
    state.cursor.set_char_range(Some(typed));
    state.store(&preview.probe.ctx, id);
    preview
        .probe
        .ctx
        .memory_mut(|memory| memory.request_focus(id));
    let (start, end) = ends_of(&preview.lines(), "Plain English paragraph");

    let mut settled = Vec::new();
    for events in [
        vec![egui::Event::PointerMoved(start)],
        vec![Preview::button(start, true)],
        vec![egui::Event::PointerMoved(end)],
        vec![Preview::button(end, false)],
        Vec::new(),
        Vec::new(),
    ] {
        for command in preview.run(events).platform_output.commands {
            match command {
                egui::OutputCommand::TextSelectionSettled(text) => settled.push(text),
                egui::OutputCommand::CopyText(text) => panic!("unasked copy of {text:?}"),
                _ => {}
            }
        }
    }
    assert_eq!(settled, ["Plain English paragraph"]);
    // The field kept the focus through all this: it still answers a Copy.
    assert_eq!(preview.copy(), "typed");
}

#[test]
fn every_drag_boundary_copies_the_highlighted_letters() {
    use std::collections::BTreeSet;

    // Lam and alef are drawn as one shape, and the vowelled line also has marks and ligatures.
    for text in ["السلام عليكم ولا بأس", "بِسْمِ اللَّهِ الرَّحْمَنِ لَا إِلَٰهَ"]
    {
        let chars: Vec<char> = text.chars().collect();
        // Where a selection may end: before a letter, never before a mark on it.
        let boundaries: Vec<usize> = (0..=chars.len())
            .filter(|&i| i == chars.len() || !bidi::is_combining_mark(chars[i]))
            .collect();
        for locale in LOCALES {
            for from_the_right in [true, false] {
                let mut preview = Preview::new(locale, text);
                let line = &preview.lines()[0];
                let (right, left) = (line.end(), line.before(0));
                let (from, to) = if from_the_right {
                    (right, left)
                } else {
                    (left, right)
                };

                let mut seen = BTreeSet::new();
                for copied in preview.copies_along(from, to) {
                    // The text runs right to left: from the right it is selected from its start.
                    let rest = if from_the_right {
                        text.strip_prefix(&copied)
                    } else {
                        text.strip_suffix(&copied)
                    };
                    assert!(rest.is_some(), "copied {copied:?} of {text:?} in {locale}");
                    seen.insert(copied.chars().count());
                }
                // Every letter boundary is reachable, and nothing else is.
                let expected: BTreeSet<usize> = boundaries
                    .iter()
                    .map(|&i| if from_the_right { i } else { chars.len() - i })
                    .filter(|&len| len > 0)
                    .collect();
                assert_eq!(seen, expected, "{text:?} in the {locale} UI");
            }
        }
    }
}

#[test]
fn a_drag_takes_a_family_emoji_whole_or_not_at_all() {
    const FAMILY: &str = "👨\u{200D}👩\u{200D}👧";
    for text in [
        format!("final {FAMILY} مرحبا"),
        format!("مرحبا final {FAMILY}"),
        format!("مرحبا {FAMILY} بالعالم"),
        // The only right-to-left text is one letter, so nothing is reordered within a section.
        format!("final {FAMILY} و"),
    ] {
        for locale in LOCALES {
            // Over both directions, some selections must have the emoji and some not.
            let (mut whole, mut without) = (false, false);
            for leftwards in [false, true] {
                let mut preview = Preview::new(locale, &text);
                let line = &preview.lines()[0];
                let (left, right) = (line.before(0), line.end());
                let (from, to) = if leftwards {
                    (right, left)
                } else {
                    (left, right)
                };

                for copied in preview.copies_along(from, to) {
                    let parts = copied.chars().filter(|&c| FAMILY.contains(c)).count();
                    assert!(
                        parts == 0 || copied.contains(FAMILY),
                        "copied {copied:?} of {text:?} in the {locale} UI"
                    );
                    whole |= parts > 0;
                    without |= parts == 0;
                }
            }
            assert!(whole && without, "{text:?}: no drag crossed the emoji");
        }
    }
}

fn heading(level: u8, title: &str, line: usize) -> HeadingAnchor {
    HeadingAnchor {
        level,
        title: title.to_owned(),
        slug: title.to_lowercase().replace(' ', "-"),
        byte_offset: line * 16,
        line,
    }
}

#[test]
fn outline_headings_align_to_start_edge_with_consistent_indentation_in_ltr_and_rtl() {
    let headings = vec![
        heading(1, "Welcome to MyMD", 1),
        heading(2, "Short", 5),
        heading(2, "Quick Tips & Shortcuts", 10),
        heading(2, "Interactive Task List", 20),
        heading(3, "Rust Code Example", 30),
        heading(2, "مقدمة عربية", 40),
    ];

    for locale in LOCALES {
        let probe = Probe::new(locale);
        let mut panel_rect = Rect::NOTHING;
        let painted = probe.paint(|ui| {
            let resp = ui.allocate_ui(Vec2::new(240.0, 400.0), |ui| {
                render_outline_panel(ui, &headings, 10, &probe.palette, &probe.i18n);
            });
            panel_rect = resp.response.rect;
        });

        let h1 = find(&painted, "Welcome to MyMD");
        let h2_short = find(&painted, "Short");
        let h2_active = find(&painted, "Quick Tips & Shortcuts");
        let h2_long = find(&painted, "Interactive Task List");
        let h3 = find(&painted, "Rust Code Example");
        let h2_ar = find(
            &painted,
            &bidi::layout_ui_text("مقدمة عربية", TextFormat::default(), TextDir::Rtl).text,
        );

        if probe.dir().is_rtl() {
            // All H2 headings share the exact same right edge regardless of text length or script.
            for other in [h2_active, h2_long, h2_ar] {
                assert!(
                    (h2_short.rect.right() - other.rect.right()).abs() <= 0.5,
                    "RTL H2 headings misaligned: short={:?}, other={:?}",
                    h2_short.rect,
                    other.rect
                );
            }
            assert!(
                (h1.rect.right() - h2_short.rect.right() - 12.0).abs() <= 0.5,
                "RTL H2 indent expected 12px from H1: h1={:?}, h2={:?}",
                h1.rect,
                h2_short.rect
            );
            assert!(
                (h2_short.rect.right() - h3.rect.right() - 12.0).abs() <= 0.5,
                "RTL H3 indent expected 12px from H2: h2={:?}, h3={:?}",
                h2_short.rect,
                h3.rect
            );
            assert!(h1.rect.right() <= panel_rect.right());
        } else {
            // All H2 headings share the exact same left edge regardless of text length or script.
            for other in [h2_active, h2_long, h2_ar] {
                assert!(
                    (h2_short.rect.left() - other.rect.left()).abs() <= 0.5,
                    "LTR H2 headings misaligned: short={:?}, other={:?}",
                    h2_short.rect,
                    other.rect
                );
            }
            assert!(
                (h2_short.rect.left() - h1.rect.left() - 12.0).abs() <= 0.5,
                "LTR H2 indent expected 12px from H1: h1={:?}, h2={:?}",
                h1.rect,
                h2_short.rect
            );
            assert!(
                (h3.rect.left() - h2_short.rect.left() - 12.0).abs() <= 0.5,
                "LTR H3 indent expected 12px from H2: h2={:?}, h3={:?}",
                h2_short.rect,
                h3.rect
            );
            assert!(
                (h1.rect.left() - (panel_rect.left() + 10.0)).abs() <= 1.0,
                "LTR H1 should anchor at start padding 10px: panel={:?}, h1={:?}",
                panel_rect,
                h1.rect
            );
        }
    }
}

#[test]
fn outline_normalizes_relative_depth_and_truncates_long_headings_without_overflow() {
    let headings = vec![
        heading(2, "Section Start", 1),
        heading(
            3,
            "A very long English heading title that must truncate cleanly with an ellipsis inside a narrow sidebar",
            10,
        ),
        heading(
            3,
            "عنوان عربي طويل جدا يجب أن يتم اختصاره بشكل صحيح مع علامة الحذف داخل الشريط الجانبي الضيق",
            20,
        ),
    ];

    for locale in LOCALES {
        let probe = Probe::new(locale);
        let mut panel_rect = Rect::NOTHING;
        let painted = probe.paint(|ui| {
            let resp = ui.allocate_ui(Vec2::new(180.0, 300.0), |ui| {
                render_outline_panel(ui, &headings, 1, &probe.palette, &probe.i18n);
            });
            panel_rect = resp.response.rect;
        });

        let root = find(&painted, "Section Start");
        let long_en = find(&painted, "A very long");
        let long_ar = find(&painted, "عنوان");

        // H2 is the minimum level in this doc, so it sits at depth 0 (10px from start edge).
        if probe.dir().is_rtl() {
            assert!(
                ((panel_rect.right() - 10.0) - root.rect.right()).abs() <= 1.5,
                "RTL min-level heading should have depth 0: panel={:?}, root={:?}",
                panel_rect,
                root.rect
            );
        } else {
            assert!(
                (root.rect.left() - (panel_rect.left() + 10.0)).abs() <= 1.5,
                "LTR min-level heading should have depth 0: panel={:?}, root={:?}",
                panel_rect,
                root.rect
            );
            assert!(
                (long_en.rect.left() - root.rect.left() - 12.0).abs() <= 1.0,
                "LTR H3 should indent 12px from H2 root: root={:?}, h3={:?}",
                root.rect,
                long_en.rect
            );
        }

        // Both overflowing headings must truncate with an ellipsis and stay inside the panel.
        for item in [long_en, long_ar] {
            assert!(
                item.elided,
                "{locale}: expected ellipsis truncation for {:?}",
                item.text
            );
            assert!(
                item.rect.left() >= panel_rect.left() && item.rect.right() <= panel_rect.right(),
                "{locale}: truncated heading {:?} overflowed panel {:?} (painted {:?})",
                item.text,
                panel_rect,
                item.rect
            );
        }
    }
}
