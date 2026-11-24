use std::path::Path;

use crate::model::{FormatAction, HeadingAnchor, ThemePalette, ZoomState};

#[derive(Debug, Clone, Copy, Default)]
pub struct EditorOutput {
    pub changed: bool,
    pub cursor_char: usize,
    pub line_col: (usize, usize),
    pub scroll_offset_y: f32,
    pub content_height: f32,
    pub viewport_height: f32,
}

#[derive(Debug, Default)]
pub struct EditorState {
    cursor_char: usize,
}

impl EditorState {
    pub fn new() -> Self {
        Self::default()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        _ui: &mut egui::Ui,
        _text: &mut String,
        _base_dir: Option<&Path>,
        _headings: &[HeadingAnchor],
        _palette: &ThemePalette,
        _zoom: ZoomState,
        _show_line_numbers: bool,
    ) -> EditorOutput {
        EditorOutput::default()
    }

    pub fn apply_format_action(&mut self, _text: &mut String, _action: FormatAction) -> bool {
        false
    }

    pub fn insert_text_at_cursor(&mut self, _text: &mut String, _snippet: &str) -> bool {
        false
    }

    pub fn jump_to_byte(&mut self, _text: &str, _byte_offset: usize) {}

    pub fn cursor_char(&self) -> usize {
        self.cursor_char
    }

    pub fn set_scroll_y(&mut self, _y: f32) {}
}
