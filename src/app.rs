use std::path::PathBuf;

pub struct MyMdApp;

impl MyMdApp {
    pub fn new(_cc: &eframe::CreationContext<'_>, _initial_file: Option<PathBuf>) -> Self {
        Self
    }
}

impl eframe::App for MyMdApp {
    fn ui(&mut self, _ui: &mut egui::Ui, _frame: &mut eframe::Frame) {}
}
