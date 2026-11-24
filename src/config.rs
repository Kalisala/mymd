use std::path::{Path, PathBuf};

use crate::model::AppConfig;

pub fn config_dir() -> Option<PathBuf> {
    None
}

pub fn config_file_path() -> Option<PathBuf> {
    None
}

pub fn themes_dir() -> Option<PathBuf> {
    None
}

pub fn load_config() -> AppConfig {
    AppConfig::default()
}

pub fn save_config(_config: &AppConfig) -> Result<(), String> {
    Ok(())
}

pub fn load_config_from(_path: &Path) -> AppConfig {
    AppConfig::default()
}

pub fn save_config_to(_config: &AppConfig, _path: &Path) -> Result<(), String> {
    Ok(())
}

pub fn push_recent_file(_config: &mut AppConfig, _path: PathBuf, _max_items: usize) {}
