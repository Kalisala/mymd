use std::path::{Path, PathBuf};

use crate::model::ThemePalette;

#[derive(Debug, Clone)]
pub struct ThemeRegistry {
    themes: Vec<ThemePalette>,
}

impl ThemeRegistry {
    pub fn new_with_builtins() -> Self {
        Self { themes: Vec::new() }
    }

    pub fn load_custom_themes_from(&mut self, _dir: &Path) -> Vec<String> {
        Vec::new()
    }

    pub fn all(&self) -> &[ThemePalette] {
        &self.themes
    }

    pub fn get(&self, _id: &str) -> &ThemePalette {
        todo!("Implemented by Stage 1 Delegate 2")
    }

    pub fn toggle_mode_target(&self, _current_id: &str) -> &str {
        "one-dark"
    }

    pub fn import_theme_json(&mut self, _json: &str) -> Result<String, String> {
        todo!("Implemented by Stage 1 Delegate 2")
    }

    pub fn export_theme_json(&self, _id: &str) -> Result<String, String> {
        todo!("Implemented by Stage 1 Delegate 2")
    }

    pub fn save_custom_theme_to_dir(&self, _id: &str, _dir: &Path) -> Result<PathBuf, String> {
        todo!("Implemented by Stage 1 Delegate 2")
    }
}

pub fn apply_egui_visuals(_ctx: &egui::Context, _palette: &ThemePalette) {}
