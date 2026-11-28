#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui;

fn load_app_icon() -> Option<egui::IconData> {
    let bytes = include_bytes!("../assets/icon_64.png");
    let img = image::load_from_memory(bytes).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}

fn main() -> eframe::Result<()> {
    #[cfg(windows)]
    if mymd::updater::maybe_run_update_helper() {
        return Ok(());
    }

    let initial_file = std::env::args_os().nth(1).map(PathBuf::from);
    let startup_cfg = mymd::config::load_config();
    let (startup_locales, locale_warnings) = mymd::i18n::LocaleRegistry::load_default();
    let startup_title = startup_locales
        .build_i18n(&startup_cfg.locale)
        .t("app.window_title")
        .to_owned();

    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1280.0, 800.0])
        .with_min_inner_size([720.0, 480.0])
        .with_title(startup_title)
        .with_drag_and_drop(true);
    if let Some(icon) = load_app_icon() {
        viewport = viewport.with_icon(Arc::new(icon));
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "MyMD",
        options,
        Box::new(move |cc| {
            Ok(Box::new(mymd::app::MyMdApp::new_with_startup(
                cc,
                initial_file,
                startup_cfg,
                startup_locales,
                locale_warnings,
            )))
        }),
    )
}
