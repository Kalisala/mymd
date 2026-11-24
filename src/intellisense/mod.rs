use crate::model::{CompletionItem, CompletionRequest, CompletionResult};

pub fn compute_completions(_req: &CompletionRequest<'_>) -> Option<CompletionResult> {
    None
}

pub fn apply_completion(text: &str, item: &CompletionItem) -> (String, usize) {
    (text.to_owned(), item.replace_start_char)
}
