use std::path::Path;

use crate::model::{PreviewAction, ThemePalette, ZoomState};

#[derive(Debug, Default)]
pub struct PreviewCache {
    _revision: u64,
}

impl PreviewCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn render(
        &mut self,
        _ui: &mut egui::Ui,
        _markdown: &str,
        _revision: u64,
        _base_dir: Option<&Path>,
        _palette: &ThemePalette,
        _zoom: ZoomState,
    ) -> Vec<PreviewAction> {
        Vec::new()
    }

    pub fn heading_offset(&self, _slug: &str) -> Option<f32> {
        None
    }
}
