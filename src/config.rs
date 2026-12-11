use std::path::{Path, PathBuf};

use crate::model::AppConfig;

pub fn config_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(|dir| PathBuf::from(dir).join("mymd"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .map(|home| PathBuf::from(home).join(".config"))
            })
            .map(|base| base.join("mymd"))
    }
}

pub fn config_file_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("config.json"))
}

pub fn session_file_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("session.json"))
}

pub fn backups_dir() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("backups"))
}

pub fn themes_dir() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("themes"))
}

pub fn locales_dir() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("locales"))
}

pub fn load_config() -> AppConfig {
    config_file_path()
        .map(|path| load_config_from(&path))
        .unwrap_or_default()
}

pub fn save_config(config: &AppConfig) -> Result<(), String> {
    let path = config_file_path()
        .ok_or_else(|| "Unable to determine application config directory.".to_owned())?;
    save_config_to(config, &path)
}

pub fn load_config_from(path: &Path) -> AppConfig {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return AppConfig::default();
    };
    serde_json::from_str::<AppConfig>(&raw).unwrap_or_default()
}

pub fn save_config_to(config: &AppConfig, path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|err| {
                format!(
                    "Failed to create config directory '{}': {err}",
                    parent.display()
                )
            })?;
        }
    }

    let json = serde_json::to_string_pretty(config)
        .map_err(|err| format!("Failed to serialize config: {err}"))?;
    std::fs::write(path, json)
        .map_err(|err| format!("Failed to write config '{}': {err}", path.display()))
}

pub fn push_recent_file(config: &mut AppConfig, path: PathBuf, max_items: usize) {
    if max_items == 0 {
        config.recent_files.clear();
        return;
    }

    config
        .recent_files
        .retain(|existing| !paths_match(existing, &path));
    config.recent_files.insert(0, path);
    config.recent_files.truncate(max_items);
}

pub fn paths_match(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }

    if cfg!(windows) {
        let norm_a = a.to_string_lossy().replace('/', "\\");
        let norm_b = b.to_string_lossy().replace('/', "\\");
        if norm_a.eq_ignore_ascii_case(&norm_b) {
            return true;
        }
    }

    if let (Ok(ca), Ok(cb)) = (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        if ca == cb {
            return true;
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ViewMode, ZoomState};
    use tempfile::tempdir;

    #[test]
    fn config_paths_end_with_expected_segments() {
        if let Some(dir) = config_dir() {
            assert_eq!(dir.file_name().and_then(|n| n.to_str()), Some("mymd"));
        }
        if let Some(file) = config_file_path() {
            assert_eq!(file.file_name().and_then(|n| n.to_str()), Some("config.json"));
        }
        if let Some(themes) = themes_dir() {
            assert_eq!(themes.file_name().and_then(|n| n.to_str()), Some("themes"));
        }
        if let Some(locales) = locales_dir() {
            assert_eq!(locales.file_name().and_then(|n| n.to_str()), Some("locales"));
        }
    }

    #[test]
    fn load_and_save_config_roundtrip_and_fallback() {
        let dir = tempdir().unwrap();
        let cfg_path = dir.path().join("nested").join("config.json");

        // Missing file falls back cleanly to default.
        assert_eq!(load_config_from(&cfg_path), AppConfig::default());

        let mut cfg = AppConfig::default();
        cfg.theme_id = "github-light".to_owned();
        cfg.locale = "zh-TW".to_owned();
        cfg.editor_font = Some("Consolas".to_owned());
        cfg.preview_font = Some("Georgia".to_owned());
        cfg.zoom = ZoomState::new(1.25);
        cfg.view_mode = ViewMode::PreviewOnly;
        cfg.scroll_sync = false;
        cfg.show_outline = true;
        cfg.show_line_numbers = false;
        cfg.split_ratio = 0.65;
        cfg.recent_files = vec![PathBuf::from("a.md"), PathBuf::from("b.md")];

        save_config_to(&cfg, &cfg_path).unwrap();
        let loaded = load_config_from(&cfg_path);
        assert_eq!(loaded, cfg);

        // Corrupt JSON falls back cleanly to default.
        std::fs::write(&cfg_path, "{ not valid json").unwrap();
        assert_eq!(load_config_from(&cfg_path), AppConfig::default());

        // Legacy config without updater or font fields deserializes cleanly with defaults.
        std::fs::write(&cfg_path, r#"{"theme_id": "one-dark", "locale": "ja"}"#).unwrap();
        let legacy = load_config_from(&cfg_path);
        assert_eq!(legacy.locale, "ja");
        assert_eq!(legacy.editor_font, None);
        assert_eq!(legacy.preview_font, None);
        assert!(legacy.auto_check_updates);
        assert_eq!(legacy.last_update_check_unix, 0);
        assert_eq!(legacy.skipped_update_version, None);
        assert_eq!(legacy.update_feed_url, None);
    }

    #[test]
    fn push_recent_file_deduplicates_orders_and_truncates() {
        let mut cfg = AppConfig::default();
        let a = PathBuf::from("/notes/a.md");
        let b = PathBuf::from("/notes/b.md");
        let c = PathBuf::from("/notes/c.md");
        let d = PathBuf::from("/notes/d.md");

        push_recent_file(&mut cfg, a.clone(), 3);
        push_recent_file(&mut cfg, b.clone(), 3);
        push_recent_file(&mut cfg, c.clone(), 3);
        assert_eq!(cfg.recent_files, vec![c.clone(), b.clone(), a.clone()]);

        // Re-pushing `a` moves it to the front without duplication.
        push_recent_file(&mut cfg, a.clone(), 3);
        assert_eq!(cfg.recent_files, vec![a.clone(), c.clone(), b.clone()]);

        // Pushing `d` evicts the oldest entry (`b`).
        push_recent_file(&mut cfg, d.clone(), 3);
        assert_eq!(cfg.recent_files, vec![d, a, c]);

        // Zero max_items clears the list.
        push_recent_file(&mut cfg, b, 0);
        assert!(cfg.recent_files.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn push_recent_file_deduplicates_case_insensitively_on_windows() {
        let mut cfg = AppConfig::default();
        push_recent_file(&mut cfg, PathBuf::from(r"C:\Docs\Note.md"), 5);
        push_recent_file(&mut cfg, PathBuf::from(r"c:/docs/note.md"), 5);
        assert_eq!(cfg.recent_files.len(), 1);
        assert_eq!(cfg.recent_files[0], PathBuf::from(r"c:/docs/note.md"));
    }
    #[test]
    fn unknown_side_panel_tab_falls_back_instead_of_resetting_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let mut cfg = AppConfig::default();
        cfg.zoom.factor = 1.5;
        let mut json: serde_json::Value = serde_json::to_value(&cfg).unwrap();
        json["side_panel_tab"] = serde_json::Value::String("SomeFutureTab".into());
        std::fs::write(&path, json.to_string()).unwrap();
        let loaded = load_config_from(&path);
        assert_eq!(loaded.side_panel_tab, crate::model::SidePanelTab::Files);
        assert_eq!(loaded.zoom.factor, 1.5);
    }

}
