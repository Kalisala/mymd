use std::path::Path;

use crate::model::DropAction;

pub fn classify_dropped_path(_path: &Path, _active_doc_dir: Option<&Path>) -> DropAction {
    todo!("Implemented by Stage 1 Delegate 1")
}

pub fn is_markdown_or_text_ext(_path: &Path) -> bool {
    false
}

pub fn is_image_ext(_path: &Path) -> bool {
    false
}

pub fn format_relative_image_markdown(_image_path: &Path, _active_doc_dir: Option<&Path>) -> String {
    String::new()
}
