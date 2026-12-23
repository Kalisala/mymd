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
    CsvDelimiter, FileType, StructuredViewMode, ThemePalette, ViewMode, ZoomState,
};
use crate::preview::PreviewCache;
use crate::structured::StructuredPreviewCache;
use crate::tab::Tab;
use crate::tab_bar::{TabBarState, render_tab_bar};
use crate::theme::ThemeRegistry;
use crate::toolbar::{
    render_disk_conflict_banner, render_status_bar, ui_menu_text, ui_widget_text,
};
use crate::updater::UpdateState;

const SCREEN: Vec2 = Vec2::new(900.0, 600.0);
const LOCALES: [&str; 2] = ["en", "ar"];

struct Painted {
    text: String,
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

/// Drag across the preview label holding the only painted `needle`, press Copy, and return what
/// lands on the clipboard.
fn drag_copy_preview(probe: &Probe, markdown: &str, needle: &str) -> String {
    let mut cache = PreviewCache::new();
    cache.set_fonts(
        probe.fonts.preview_family.clone(),
        probe.fonts.preview_bold_family.clone(),
        probe.fonts.preview_inline_code_scale,
        probe.fonts.generation,
    );
    let mut frame = 0;
    let mut run = |events: Vec<egui::Event>| {
        frame += 1;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SCREEN)),
            time: Some(f64::from(frame) * 0.1),
            events,
            ..Default::default()
        };
        let mut output = probe.ctx.run_ui(input, |ui| {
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
        });
        output.textures_delta.clear();
        output
    };
    let mut painted = Vec::new();
    for _ in 0..4 {
        painted.clear();
        for clipped in &run(Vec::new()).shapes {
            collect_text(&clipped.shape, clipped.clip_rect, &mut painted);
        }
    }
    let rect = find(&painted, needle).rect;
    let start = Pos2::new(rect.left() + 0.5, rect.center().y);
    let end = Pos2::new(rect.right() + 20.0, rect.center().y);
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    run(vec![egui::Event::PointerMoved(start)]);
    run(vec![button(start, true)]);
    run(vec![egui::Event::PointerMoved(end)]);
    run(vec![button(end, false)]);
    run(vec![egui::Event::Copy])
        .platform_output
        .commands
        .iter()
        .find_map(|command| match command {
            egui::OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

#[test]
fn arabic_indic_and_persian_digits_copy_in_logical_order() {
    for (text, needle) in [("Total price: ١٢٣ USD", "USD"), ("Year ۱۴۰۳ done", "done")] {
        // A fresh context per string: egui's clock must not run backwards between them.
        let probe = Probe::new("en");
        let job = bidi::layout_ui_text(text, TextFormat::default(), TextDir::Ltr);
        assert_eq!(job.text, text, "job.text of {text:?}");
        assert_eq!(
            drag_copy_preview(&probe, text, needle),
            text,
            "copy of {text:?}"
        );
    }
}
