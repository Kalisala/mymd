//! Drawing and interaction for the Files view of the sidebar.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::text::{CCursor, CCursorRange};
use egui::{
    Align, Button, Color32, CornerRadius, FontId, Frame, Galley, Id, Key, Margin, Modal, RichText,
    ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui, WidgetInfo, accesskit::Role, vec2,
};

use super::icons::{TreeIcon, icon_button, paint_icon};
use super::ops;
use super::{EditKind, FileTree, InlineEdit, MAX_FILTER_ROWS, Row};
use crate::i18n::I18n;
use crate::model::ThemePalette;

const ROW_H: f32 = 22.0;
const INDENT: f32 = 14.0;
const FONT_SIZE: f32 = 12.5;

/// What the app must do after the user worked in the tree. File system changes have already
/// happened by the time these are returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileTreeAction {
    Open(PathBuf),
    CompareWithCurrent(PathBuf),
    /// A file or folder was renamed; the open document may live at or below `old`.
    Renamed { old: PathBuf, new: PathBuf },
    /// A file or folder went to the Recycle Bin; the open document may have been inside it.
    Deleted(PathBuf),
    CopyPath(PathBuf),
    Toast { message: String, error: bool },
}

/// Header buttons shown next to the sidebar tabs while the Files view is active.
pub fn render_file_tree_header(
    ui: &mut Ui,
    tree: &mut FileTree,
    palette: &ThemePalette,
    i18n: &I18n,
) {
    let has_root = tree.root().is_some();
    if icon_button(ui, TreeIcon::Collapse, i18n.t("file_tree.collapse_all"), has_root, palette)
        .clicked()
    {
        tree.collapse_all();
    }
    if icon_button(ui, TreeIcon::Refresh, i18n.t("file_tree.refresh"), has_root, palette).clicked()
    {
        tree.refresh_all();
    }
    let target = tree.folder_for(tree.selected.as_deref());
    if icon_button(ui, TreeIcon::NewFolder, i18n.t("file_tree.new_folder"), has_root, palette)
        .clicked()
        && let Some(parent) = target.clone()
    {
        tree.start_edit(EditKind::NewFolder { parent });
    }
    if icon_button(ui, TreeIcon::NewFile, i18n.t("file_tree.new_file"), has_root, palette)
        .clicked()
        && let Some(parent) = target
    {
        tree.start_edit(EditKind::NewFile { parent });
    }
}

/// The path bar, filter bar, and the tree itself.
pub fn render_file_tree(
    ui: &mut Ui,
    tree: &mut FileTree,
    palette: &ThemePalette,
    i18n: &I18n,
) -> Vec<FileTreeAction> {
    let mut actions = Vec::new();
    path_bar(ui, tree, palette, i18n, &mut actions);
    ui.add_space(4.0);
    filter_bar(ui, tree, palette, i18n);
    ui.add_space(4.0);

    if let Some(err) = tree.root_error() {
        ui.label(
            RichText::new(i18n.tf("file_tree.cannot_read", &[("error", err)]))
                .size(12.0)
                .color(palette.ui.danger.to_color32()),
        );
        return actions;
    }

    // New file / new folder name field sits above the list, naming the target folder.
    if matches!(
        tree.edit.as_ref().map(|e| &e.kind),
        Some(EditKind::NewFile { .. } | EditKind::NewFolder { .. })
    ) {
        create_field(ui, tree, palette, i18n, &mut actions);
    }

    tree.ensure_filter_scan(ui.ctx());
    if tree.is_filter_scanning() {
        ui.add_space(8.0);
        ui.label(
            RichText::new(i18n.t("file_tree.filter_scanning"))
                .size(FONT_SIZE)
                .color(palette.ui.text_muted.to_color32()),
        );
        delete_modal(ui.ctx(), tree, palette, i18n, &mut actions);
        return actions;
    }

    let row_count = tree.rows().len();
    let tree_kb_id = Id::unique("mymd_file_tree_keyboard");
    let mut scroll_to_selected = false;
    if row_count > 0
        && tree.edit.is_none()
        && tree.confirm_delete.is_none()
        && ui.memory(|m| m.has_focus(tree_kb_id))
    {
        scroll_to_selected = handle_tree_keyboard(ui, tree, &mut actions);
    }
    if tree.is_filter_truncated() {
        let cap = MAX_FILTER_ROWS.to_string();
        ui.label(
            RichText::new(i18n.tf("file_tree.filter_truncated", &[("count", &cap)]))
                .size(11.5)
                .color(palette.ui.text_muted.to_color32()),
        );
        ui.add_space(2.0);
    }

    if row_count == 0 && tree.is_filtered() {
        ui.add_space(8.0);
        ui.label(
            RichText::new(i18n.t("file_tree.no_matches"))
                .size(FONT_SIZE)
                .color(palette.ui.text_muted.to_color32()),
        );
        let rest = ui.available_size_before_wrap().max(vec2(0.0, ROW_H * 2.0));
        let (_, resp) = ui.allocate_exact_size(rest, Sense::click());
        resp.context_menu(|ui| background_menu(ui, tree, i18n, &mut actions));
    } else {
        ui.spacing_mut().item_spacing.y = 0.0;
        let viewport_w = ui.available_width();
        ScrollArea::both()
            .id_salt("mymd_file_tree_scroll")
            .auto_shrink([false, false])
            .show_rows(ui, ROW_H, row_count, |ui, range| {
                let rows: Vec<Row> = tree.rows()[range].to_vec();
                let font = FontId::proportional(FONT_SIZE);
                let primary = palette.ui.text_primary.to_color32();
                let accent = palette.ui.accent.to_color32();
                let mut laid_out: Vec<(Row, Arc<Galley>, Color32)> =
                    Vec::with_capacity(rows.len());
                let mut row_w = viewport_w;
                for row in rows {
                    let color = if tree.open_doc.as_ref() == Some(&row.path) {
                        accent
                    } else {
                        primary
                    };
                    let galley = ui
                        .painter()
                        .layout_no_wrap(row.name.clone(), font.clone(), color);
                    let needed = 2.0 + row.depth as f32 * INDENT + 34.0 + galley.size().x + 12.0;
                    if needed > row_w {
                        row_w = needed;
                    }
                    laid_out.push((row, galley, color));
                }
                for (row, galley, color) in &laid_out {
                    tree_row(
                        ui,
                        tree,
                        row,
                        galley,
                        *color,
                        row_w,
                        tree_kb_id,
                        scroll_to_selected,
                        palette,
                        i18n,
                        &mut actions,
                    );
                }
                // The rest of the area takes clicks for the folder-level context menu.
                let rest = ui
                    .available_size_before_wrap()
                    .max(vec2(row_w, ROW_H * 2.0));
                let (_, resp) = ui.allocate_exact_size(rest, Sense::click());
                resp.context_menu(|ui| background_menu(ui, tree, i18n, &mut actions));
            });
    }

    delete_modal(ui.ctx(), tree, palette, i18n, &mut actions);
    actions
}

fn path_bar(
    ui: &mut Ui,
    tree: &mut FileTree,
    palette: &ThemePalette,
    i18n: &I18n,
    actions: &mut Vec<FileTreeAction>,
) {
    let id = Id::unique("mymd_file_tree_path");
    let focused = ui.memory(|m| m.has_focus(id));
    if !focused
        && !tree.path_input_error
        && let Some(root) = tree.root()
    {
        let shown = root.display().to_string();
        if tree.path_input != shown {
            tree.path_input = shown;
        }
    }

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let parent = tree.root().and_then(Path::parent).map(Path::to_path_buf);
        if icon_button(ui, TreeIcon::Up, i18n.t("file_tree.up"), parent.is_some(), palette)
            .clicked()
            && let Some(parent) = parent
        {
            tree.set_root(ui.ctx(), parent);
        }
        let resp = ui.add(
            TextEdit::singleline(&mut tree.path_input)
                .id(id)
                .hint_text(i18n.t("file_tree.path_hint"))
                .font(FontId::proportional(FONT_SIZE))
                .desired_width(ui.available_width()),
        );
        if tree.path_input_error {
            ui.painter().rect_stroke(
                resp.rect,
                CornerRadius::same(3),
                Stroke::new(1.0, palette.ui.danger.to_color32()),
                StrokeKind::Inside,
            );
        }
        let resp = resp.on_hover_text(if tree.path_input_error {
            i18n.t("file_tree.path_not_found")
        } else {
            i18n.t("file_tree.path_tooltip")
        });
        if resp.changed() {
            tree.path_input_error = false;
        }
        if resp.lost_focus() {
            if ui.input(|i| i.key_pressed(Key::Enter)) {
                go_to_path(ui.ctx(), tree, actions);
            } else {
                tree.path_input_error = false;
            }
        }
    });
}

fn go_to_path(ctx: &egui::Context, tree: &mut FileTree, actions: &mut Vec<FileTreeAction>) {
    let typed = tree.path_input.trim().trim_matches('"').trim();
    if typed.is_empty() {
        tree.path_input_error = false;
        return;
    }
    let path = PathBuf::from(typed);
    if path.is_dir() {
        tree.set_root(ctx, path);
    } else if path.is_file() {
        // A file path opens the file; the tree follows it to its folder.
        if let Some(parent) = path.parent() {
            tree.set_root(ctx, parent.to_path_buf());
        }
        actions.push(FileTreeAction::Open(path));
    } else {
        tree.path_input_error = true;
    }
}

fn filter_bar(ui: &mut Ui, tree: &mut FileTree, palette: &ThemePalette, i18n: &I18n) {
    let id = Id::unique("mymd_file_tree_filter");
    let has_text = !tree.filter.is_empty();
    let clear_reserve = if has_text { 26.0 } else { 0.0 };

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let (icon_rect, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
        let icon_color = if tree.is_filtered() {
            palette.ui.accent.to_color32()
        } else {
            palette.ui.text_muted.to_color32()
        };
        paint_icon(ui, TreeIcon::Search, icon_rect.center(), 14.0, icon_color);

        let field_width = (ui.available_width() - clear_reserve).max(40.0);
        let resp = ui
            .add(
                TextEdit::singleline(&mut tree.filter)
                    .id(id)
                    .hint_text(i18n.t("file_tree.filter_hint"))
                    .font(FontId::proportional(FONT_SIZE))
                    .desired_width(field_width),
            )
            .on_hover_text(i18n.t("file_tree.filter_tooltip"));

        if resp.changed() {
            tree.on_filter_changed();
        }
        if resp.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
            if !tree.filter.is_empty() {
                tree.set_filter(String::new());
            } else {
                resp.surrender_focus();
            }
        }
        if has_text
            && icon_button(
                ui,
                TreeIcon::Clear,
                i18n.t("file_tree.clear_filter"),
                true,
                palette,
            )
            .clicked()
        {
            tree.set_filter(String::new());
        }
    });
}

/// Process keyboard navigation while the file tree owns focus.
/// Returns `true` when selection moved and should scroll into view.
fn handle_tree_keyboard(
    ui: &mut Ui,
    tree: &mut FileTree,
    actions: &mut Vec<FileTreeAction>,
) -> bool {
    let rows: Vec<Row> = tree.rows().to_vec();
    if rows.is_empty() {
        return false;
    }
    let cur_idx = tree
        .selected
        .as_ref()
        .and_then(|sel| rows.iter().position(|r| &r.path == sel));

    let mut moved = false;
    let mut delta: Option<isize> = None;
    let mut right = false;
    let mut left = false;
    let mut enter = false;
    let mut f2 = false;
    let mut del = false;

    ui.ctx().input_mut(|i| {
        if i.consume_key(egui::Modifiers::NONE, Key::ArrowDown) {
            delta = Some(1);
        } else if i.consume_key(egui::Modifiers::NONE, Key::ArrowUp) {
            delta = Some(-1);
        } else if i.consume_key(egui::Modifiers::NONE, Key::ArrowRight) {
            right = true;
        } else if i.consume_key(egui::Modifiers::NONE, Key::ArrowLeft) {
            left = true;
        } else if i.consume_key(egui::Modifiers::NONE, Key::Enter) {
            enter = true;
        } else if i.consume_key(egui::Modifiers::NONE, Key::F2) {
            f2 = true;
        } else if i.consume_key(egui::Modifiers::NONE, Key::Delete) {
            del = true;
        }
    });

    if let Some(step) = delta {
        let next = match cur_idx {
            Some(idx) => ((idx as isize) + step).clamp(0, (rows.len() - 1) as isize) as usize,
            None => 0,
        };
        tree.selected = Some(rows[next].path.clone());
        moved = true;
    } else if let Some(idx) = cur_idx {
        let row = rows[idx].clone();
        if right {
            if row.is_dir && !row.expanded {
                tree.toggle_expanded(&row.path);
            } else if row.is_dir && row.expanded && idx + 1 < rows.len() {
                tree.selected = Some(rows[idx + 1].path.clone());
                moved = true;
            }
        } else if left {
            if row.is_dir && row.expanded {
                tree.toggle_expanded(&row.path);
            } else if let Some(parent) = row.path.parent()
                && let Some(p_idx) = rows.iter().position(|r| r.path == parent)
            {
                tree.selected = Some(rows[p_idx].path.clone());
                moved = true;
            }
        } else if enter {
            if row.is_dir {
                tree.toggle_expanded(&row.path);
            } else if tree.open_doc.as_ref() != Some(&row.path) {
                actions.push(FileTreeAction::Open(row.path));
            }
        } else if f2 {
            tree.start_edit(EditKind::Rename(row.path));
        } else if del {
            tree.confirm_delete = Some(row.path);
        }
    }
    moved
}

#[allow(clippy::too_many_arguments)]
fn tree_row(
    ui: &mut Ui,
    tree: &mut FileTree,
    row: &Row,
    galley: &Arc<Galley>,
    text_color: Color32,
    row_w: f32,
    tree_kb_id: Id,
    scroll_to_selected: bool,
    palette: &ThemePalette,
    i18n: &I18n,
    actions: &mut Vec<FileTreeAction>,
) {
    let renaming = matches!(
        tree.edit.as_ref().map(|e| &e.kind),
        Some(EditKind::Rename(p)) if *p == row.path
    );
    let (rect, resp) = ui.allocate_exact_size(vec2(row_w, ROW_H), Sense::click());
    let selected = tree.selected.as_ref() == Some(&row.path);
    let is_open = tree.open_doc.as_ref() == Some(&row.path);
    if selected && scroll_to_selected {
        resp.scroll_to_me(None);
    }
    resp.widget_info(|| WidgetInfo::selected(Role::TreeItem, true, selected, &row.name));

    let painter = ui.painter();
    let fill = if selected {
        palette.ui.selection_bg.to_color32()
    } else if resp.hovered() {
        palette.ui.hover_bg.to_color32()
    } else {
        Color32::TRANSPARENT
    };
    if fill != Color32::TRANSPARENT {
        painter.rect_filled(rect, CornerRadius::same(4), fill);
    }

    // Subtle vertical indent guides for nested entries.
    if row.depth > 0 {
        let guide_color = palette.ui.border.to_color32().gamma_multiply(0.45);
        for level in 0..row.depth {
            let gx = (rect.left() + 8.0 + level as f32 * INDENT).round() + 0.5;
            painter.vline(gx, rect.top()..=rect.bottom(), Stroke::new(1.0, guide_color));
        }
    }

    let muted = palette.ui.text_muted.to_color32();
    let mut x = rect.left() + 2.0 + row.depth as f32 * INDENT;
    let cy = rect.center().y;
    if row.is_dir {
        let chevron = if row.expanded {
            TreeIcon::ChevronDown
        } else {
            TreeIcon::ChevronRight
        };
        paint_icon(ui, chevron, egui::pos2(x + 6.0, cy), 12.0, muted);
    }
    x += 14.0;
    let (icon, tint) = match (row.is_dir, row.expanded) {
        (true, true) => (TreeIcon::FolderOpen, palette.ui.accent.to_color32()),
        (true, false) => (TreeIcon::Folder, palette.ui.accent.to_color32()),
        (false, _) => (TreeIcon::File, muted),
    };
    paint_icon(ui, icon, egui::pos2(x + 8.0, cy), 15.0, tint);
    x += 20.0;

    let name_rect = egui::Rect::from_min_max(egui::pos2(x, rect.top()), rect.right_bottom());
    if renaming {
        let mut field_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(name_rect.shrink2(vec2(0.0, 1.0)))
                .layout(egui::Layout::left_to_right(Align::Center)),
        );
        inline_edit_field(&mut field_ui, tree, palette, i18n, actions);
    } else {
        let pos = egui::pos2(x, cy - galley.size().y * 0.5);
        ui.painter().galley(pos, Arc::clone(galley), text_color);
    }

    if resp.clicked() && !renaming {
        ui.memory_mut(|m| m.request_focus(tree_kb_id));
        tree.selected = Some(row.path.clone());
        if row.is_dir {
            tree.toggle_expanded(&row.path);
        } else if !is_open {
            actions.push(FileTreeAction::Open(row.path.clone()));
        }
    }
    let resp = resp.on_hover_ui(|ui| {
        ui.label(row.path.display().to_string());
    });
    resp.context_menu(|ui| row_menu(ui, tree, row, i18n, actions));
}

fn row_menu(
    ui: &mut Ui,
    tree: &mut FileTree,
    row: &Row,
    i18n: &I18n,
    actions: &mut Vec<FileTreeAction>,
) {
    tree.selected = Some(row.path.clone());
    if row.is_dir && ui.button(i18n.t("file_tree.focus_folder")).clicked() {
        tree.set_root(ui.ctx(), row.path.clone());
        ui.close();
    }
    if !row.is_dir && ui.button(i18n.t("file_tree.open")).clicked() {
        actions.push(FileTreeAction::Open(row.path.clone()));
        ui.close();
    }
    if !row.is_dir && ui.button(i18n.t("file_tree.compare_with_current")).clicked() {
        actions.push(FileTreeAction::CompareWithCurrent(row.path.clone()));
        ui.close();
    }
    if ui.button(i18n.t("file_tree.reveal")).clicked() {
        reveal(&row.path, i18n, actions);
        ui.close();
    }
    if ui.button(i18n.t("file_tree.copy_path")).clicked() {
        actions.push(FileTreeAction::CopyPath(row.path.clone()));
        ui.close();
    }
    ui.separator();
    let folder = tree.folder_for(Some(&row.path));
    if ui.button(i18n.t("file_tree.new_file")).clicked() {
        if let Some(parent) = folder.clone() {
            tree.start_edit(EditKind::NewFile { parent });
        }
        ui.close();
    }
    if ui.button(i18n.t("file_tree.new_folder")).clicked() {
        if let Some(parent) = folder {
            tree.start_edit(EditKind::NewFolder { parent });
        }
        ui.close();
    }
    ui.separator();
    if ui.button(i18n.t("file_tree.rename")).clicked() {
        tree.start_edit(EditKind::Rename(row.path.clone()));
        ui.close();
    }
    if ui.button(i18n.t("file_tree.delete")).clicked() {
        tree.confirm_delete = Some(row.path.clone());
        ui.close();
    }
}

fn background_menu(
    ui: &mut Ui,
    tree: &mut FileTree,
    i18n: &I18n,
    actions: &mut Vec<FileTreeAction>,
) {
    let Some(root) = tree.root().map(Path::to_path_buf) else {
        return;
    };
    if ui.button(i18n.t("file_tree.new_file")).clicked() {
        tree.start_edit(EditKind::NewFile { parent: root.clone() });
        ui.close();
    }
    if ui.button(i18n.t("file_tree.new_folder")).clicked() {
        tree.start_edit(EditKind::NewFolder { parent: root.clone() });
        ui.close();
    }
    ui.separator();
    if ui.button(i18n.t("file_tree.refresh")).clicked() {
        tree.refresh_all();
        ui.close();
    }
    if ui.button(i18n.t("file_tree.reveal")).clicked() {
        reveal(&root, i18n, actions);
        ui.close();
    }
}

fn reveal(path: &Path, i18n: &I18n, actions: &mut Vec<FileTreeAction>) {
    if let Err(err) = ops::reveal_in_file_manager(path) {
        actions.push(FileTreeAction::Toast {
            message: i18n.tf("file_tree.op_failed", &[("error", &err)]),
            error: true,
        });
    }
}

fn create_field(
    ui: &mut Ui,
    tree: &mut FileTree,
    palette: &ThemePalette,
    i18n: &I18n,
    actions: &mut Vec<FileTreeAction>,
) {
    let Some(edit) = tree.edit.as_ref() else {
        return;
    };
    let (parent, label_key, icon) = match &edit.kind {
        EditKind::NewFile { parent } => (parent.clone(), "file_tree.new_file_in", TreeIcon::NewFile),
        EditKind::NewFolder { parent } => {
            (parent.clone(), "file_tree.new_folder_in", TreeIcon::NewFolder)
        }
        EditKind::Rename(_) => return,
    };
    let folder = parent
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| parent.display().to_string());
    Frame::new()
        .fill(palette.ui.bg_elevated.to_color32())
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::same(4))
        .show(ui, |ui| {
            ui.label(
                RichText::new(i18n.tf(label_key, &[("folder", &folder)]))
                    .size(11.5)
                    .color(palette.ui.text_muted.to_color32()),
            );
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(18.0, 20.0), Sense::hover());
                paint_icon(ui, icon, rect.center(), 15.0, palette.ui.accent.to_color32());
                inline_edit_field(ui, tree, palette, i18n, actions);
            });
        });
    ui.add_space(4.0);
}

/// The name field shared by rename and create. Enter commits, Escape or clicking away cancels.
fn inline_edit_field(
    ui: &mut Ui,
    tree: &mut FileTree,
    palette: &ThemePalette,
    i18n: &I18n,
    actions: &mut Vec<FileTreeAction>,
) {
    let Some(edit) = tree.edit.as_mut() else {
        return;
    };
    let id = Id::unique("mymd_file_tree_name_edit");
    let resp = ui.add(
        TextEdit::singleline(&mut edit.buffer)
            .id(id)
            .font(FontId::proportional(FONT_SIZE))
            .desired_width(ui.available_width()),
    );
    if edit.needs_focus {
        if resp.has_focus() {
            // Select the name without its extension, so typing replaces just that part.
            edit.needs_focus = false;
            if let Some(mut state) = TextEdit::load_state(ui.ctx(), id) {
                let stem_chars = match edit.buffer.rfind('.') {
                    Some(dot) if dot > 0 => edit.buffer[..dot].chars().count(),
                    _ => edit.buffer.chars().count(),
                };
                state.cursor.set_char_range(Some(CCursorRange::two(
                    CCursor::new(0),
                    CCursor::new(stem_chars),
                )));
                state.store(ui.ctx(), id);
            }
        } else if edit.focus_attempts < 30 {
            // The editor can take focus back on the frame a menu closes, so keep asking
            // for a few frames until the field holds it.
            edit.focus_attempts += 1;
            resp.request_focus();
        } else {
            edit.needs_focus = false;
        }
        ui.ctx().request_repaint();
    }
    if resp.changed() {
        edit.error = None;
    }
    if let Some(err) = &edit.error {
        ui.painter().rect_stroke(
            resp.rect,
            CornerRadius::same(3),
            Stroke::new(1.0, palette.ui.danger.to_color32()),
            StrokeKind::Inside,
        );
        let err = err.clone();
        resp.show_tooltip_text(err);
    }
    if resp.lost_focus() {
        if ui.input(|i| i.key_pressed(Key::Enter)) {
            commit_edit(ui.ctx(), tree, i18n, actions);
        } else {
            tree.edit = None;
        }
    }
}

fn commit_edit(
    ctx: &egui::Context,
    tree: &mut FileTree,
    i18n: &I18n,
    actions: &mut Vec<FileTreeAction>,
) {
    let Some(edit) = tree.edit.clone() else {
        return;
    };
    let fail = |tree: &mut FileTree, message: String| {
        tree.edit = Some(InlineEdit {
            error: Some(message),
            needs_focus: true,
            focus_attempts: 0,
            ..edit.clone()
        });
        ctx.request_repaint();
    };
    let name = match ops::validate_name(&edit.buffer) {
        Ok(name) => name.to_owned(),
        Err(e) => return fail(tree, i18n.t(e.locale_key()).to_owned()),
    };
    let op_failed = |e: std::io::Error| i18n.tf("file_tree.op_failed", &[("error", &e.to_string())]);
    match &edit.kind {
        EditKind::Rename(old) => match ops::rename(old, &name) {
            Ok(new) => {
                tree.edit = None;
                tree.apply_rename(old, &new);
                tree.selected = Some(new.clone());
                if new != *old {
                    actions.push(FileTreeAction::Renamed {
                        old: old.clone(),
                        new,
                    });
                }
            }
            Err(e) => fail(tree, op_failed(e)),
        },
        EditKind::NewFile { parent } => match ops::create_file(parent, &name) {
            Ok(path) => {
                tree.edit = None;
                tree.refresh_dirs([parent.clone()]);
                tree.selected = Some(path.clone());
                actions.push(FileTreeAction::Open(path));
            }
            Err(e) => fail(tree, op_failed(e)),
        },
        EditKind::NewFolder { parent } => match ops::create_folder(parent, &name) {
            Ok(path) => {
                tree.edit = None;
                tree.refresh_dirs([parent.clone()]);
                tree.expand(&path);
                tree.selected = Some(path);
            }
            Err(e) => fail(tree, op_failed(e)),
        },
    }
}

fn delete_modal(
    ctx: &egui::Context,
    tree: &mut FileTree,
    palette: &ThemePalette,
    i18n: &I18n,
    actions: &mut Vec<FileTreeAction>,
) {
    let Some(target) = tree.confirm_delete.clone() else {
        return;
    };
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| target.display().to_string());
    let body_key = if target.is_dir() {
        "file_tree.delete_folder_body"
    } else {
        "file_tree.delete_file_body"
    };
    let mut confirmed = false;
    let mut cancelled = false;
    let frame = Frame::new()
        .fill(palette.ui.bg_elevated.to_color32())
        .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(18));
    let modal = Modal::new(Id::unique("mymd_file_tree_delete_modal"))
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_min_width(320.0);
            ui.set_max_width(440.0);
            ui.label(
                RichText::new(i18n.t("file_tree.delete_title"))
                    .size(17.0)
                    .strong()
                    .color(palette.ui.text_primary.to_color32()),
            );
            ui.add_space(8.0);
            ui.label(
                RichText::new(i18n.tf(body_key, &[("name", &name)]))
                    .size(13.5)
                    .color(palette.ui.text_muted.to_color32()),
            );
            ui.add_space(16.0);
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let delete = Button::new(
                    RichText::new(i18n.t("file_tree.delete_confirm"))
                        .strong()
                        .color(palette.ui.accent_text.to_color32()),
                )
                .min_size(vec2(76.0, 28.0))
                .fill(palette.ui.danger.to_color32())
                .stroke(Stroke::NONE)
                .corner_radius(CornerRadius::same(4));
                if ui.add(delete).clicked() {
                    confirmed = true;
                }
                let cancel = Button::new(
                    RichText::new(i18n.t("modal.cancel"))
                        .color(palette.ui.text_primary.to_color32()),
                )
                .min_size(vec2(76.0, 28.0))
                .fill(palette.ui.bg_panel.to_color32())
                .stroke(Stroke::new(1.0, palette.ui.border.to_color32()))
                .corner_radius(CornerRadius::same(4));
                if ui.add(cancel).clicked() {
                    cancelled = true;
                }
            });
        });
    if modal.should_close() {
        cancelled = true;
    }
    if confirmed {
        tree.confirm_delete = None;
        match ops::move_to_recycle_bin(&target) {
            Ok(()) => {
                tree.refresh_parent_of(&target);
                if tree
                    .selected
                    .as_ref()
                    .is_some_and(|s| s.starts_with(&target))
                {
                    tree.selected = None;
                }
                actions.push(FileTreeAction::Deleted(target));
            }
            Err(err) => actions.push(FileTreeAction::Toast {
                message: i18n.tf("file_tree.op_failed", &[("error", &err)]),
                error: true,
            }),
        }
    } else if cancelled {
        tree.confirm_delete = None;
    }
}
