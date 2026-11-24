use std::path::{Path, PathBuf};

use crate::model::{DocumentStats, HeadingAnchor};

#[derive(Debug, Clone)]
pub struct Document {
    pub path: Option<PathBuf>,
    pub content: String,
    pub saved_content: String,
    pub revision: u64,
    pub headings: Vec<HeadingAnchor>,
    pub stats: DocumentStats,
}

impl Document {
    pub fn new_empty() -> Self {
        Self {
            path: None,
            content: String::new(),
            saved_content: String::new(),
            revision: 1,
            headings: Vec::new(),
            stats: DocumentStats::default(),
        }
    }

    pub fn new_welcome() -> Self {
        Self::new_empty()
    }

    pub fn open(_path: PathBuf) -> Result<Self, String> {
        todo!("Implemented by Stage 1 Delegate 1")
    }

    pub fn save(&mut self) -> Result<(), String> {
        todo!("Implemented by Stage 1 Delegate 1")
    }

    pub fn save_as(&mut self, _path: PathBuf) -> Result<(), String> {
        todo!("Implemented by Stage 1 Delegate 1")
    }

    pub fn set_content(&mut self, _content: String) {
        todo!("Implemented by Stage 1 Delegate 1")
    }

    pub fn mark_modified(&mut self) {
        todo!("Implemented by Stage 1 Delegate 1")
    }

    pub fn is_dirty(&self) -> bool {
        self.content != self.saved_content
    }

    pub fn display_title(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled.md".to_owned())
    }

    pub fn base_dir(&self) -> Option<&Path> {
        self.path.as_deref().and_then(Path::parent)
    }

    pub fn toggle_task_at_byte(&mut self, _byte_offset: usize) -> bool {
        todo!("Implemented by Stage 1 Delegate 1")
    }
}

pub fn extract_headings(_text: &str) -> Vec<HeadingAnchor> {
    Vec::new()
}

pub fn compute_stats(_text: &str) -> DocumentStats {
    DocumentStats::default()
}
