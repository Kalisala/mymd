use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::OnceLock;

use syntect::easy::HighlightLines;
use syntect::highlighting::{Style, Theme, ThemeSet};
use syntect::parsing::{SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;

const MAX_CACHE_ENTRIES: usize = 256;

static SYNTAX_SET: OnceLock<SyntaxSet> = OnceLock::new();
static THEME_SET: OnceLock<ThemeSet> = OnceLock::new();

pub type HighlightedLine = Vec<(egui::Color32, String)>;

#[derive(Debug, Default)]
pub struct SyntaxHighlighter {
    cache: HashMap<(u64, Option<String>, String), Vec<HighlightedLine>>,
}

impl SyntaxHighlighter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn highlight_lines(
        &mut self,
        code: &str,
        lang: Option<&str>,
        syntect_theme: &str,
    ) -> &[HighlightedLine] {
        let normalized_lang = lang
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        let code_hash = hash_str(code);
        let key = (
            code_hash,
            normalized_lang.clone(),
            syntect_theme.to_owned(),
        );

        if !self.cache.contains_key(&key) {
            if self.cache.len() >= MAX_CACHE_ENTRIES {
                self.cache.clear();
            }
            let highlighted = compute_highlighted_lines(
                code,
                normalized_lang.as_deref(),
                syntect_theme,
            );
            self.cache.insert(key.clone(), highlighted);
        }

        self.cache
            .get(&key)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}

fn syntax_set() -> &'static SyntaxSet {
    SYNTAX_SET.get_or_init(SyntaxSet::load_defaults_newlines)
}

fn theme_set() -> &'static ThemeSet {
    THEME_SET.get_or_init(ThemeSet::load_defaults)
}

fn resolve_theme(name: &str) -> &'static Theme {
    let ts = theme_set();
    ts.themes
        .get(name)
        .or_else(|| ts.themes.get("base16-ocean.dark"))
        .or_else(|| ts.themes.values().next())
        .expect("syntect default ThemeSet always contains at least one theme")
}

fn resolve_syntax<'a>(ps: &'a SyntaxSet, lang: Option<&str>) -> &'a SyntaxReference {
    if let Some(lang) = lang {
        if let Some(syn) = ps.find_syntax_by_token(lang) {
            return syn;
        }
        // Common markdown fence aliases that syntect's token lookup may miss.
        let alias = match lang {
            "ts" | "tsx" => Some("js"),
            "yml" => Some("yaml"),
            "bash" | "zsh" | "shell" => Some("sh"),
            "plaintext" | "text" | "txt" => None,
            _ => None,
        };
        if let Some(mapped) = alias
            && let Some(syn) = ps.find_syntax_by_token(mapped)
        {
            return syn;
        }
    }
    ps.find_syntax_plain_text()
}

fn compute_highlighted_lines(
    code: &str,
    lang: Option<&str>,
    syntect_theme: &str,
) -> Vec<HighlightedLine> {
    let ps = syntax_set();
    let theme = resolve_theme(syntect_theme);
    let syntax = resolve_syntax(ps, lang);
    let mut highlighter = HighlightLines::new(syntax, theme);
    let mut lines = Vec::new();

    for raw_line in LinesWithEndings::from(code) {
        let spans = match highlighter.highlight_line(raw_line, ps) {
            Ok(ranges) => ranges
                .into_iter()
                .filter_map(|(style, text)| {
                    let trimmed = text.trim_end_matches(['\r', '\n']);
                    if trimmed.is_empty() {
                        None
                    } else {
                        Some((style_to_color32(style), trimmed.to_owned()))
                    }
                })
                .collect(),
            Err(_) => {
                let fallback_color = theme
                    .settings
                    .foreground
                    .map(syntect_color_to_color32)
                    .unwrap_or(egui::Color32::LIGHT_GRAY);
                let trimmed = raw_line.trim_end_matches(['\r', '\n']);
                if trimmed.is_empty() {
                    Vec::new()
                } else {
                    vec![(fallback_color, trimmed.to_owned())]
                }
            }
        };
        lines.push(spans);
    }

    if lines.is_empty() {
        lines.push(Vec::new());
    }

    lines
}

fn style_to_color32(style: Style) -> egui::Color32 {
    syntect_color_to_color32(style.foreground)
}

fn syntect_color_to_color32(c: syntect::highlighting::Color) -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(c.r, c.g, c.b, c.a)
}

fn hash_str(s: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_rust_code_into_multiple_colored_spans() {
        let mut hl = SyntaxHighlighter::new();
        let code = "pub fn answer() -> u32 {\n    42 // life\n}";
        let lines = hl.highlight_lines(code, Some("rust"), "base16-ocean.dark");

        assert_eq!(lines.len(), 3);
        assert!(lines[0].len() >= 2, "expected multiple tokens on first line");
        let combined_line_0: String = lines[0].iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(combined_line_0, "pub fn answer() -> u32 {");

        let unique_colors: std::collections::HashSet<egui::Color32> = lines
            .iter()
            .flat_map(|l| l.iter().map(|(c, _)| *c))
            .collect();
        assert!(
            unique_colors.len() >= 2,
            "expected distinct syntax colors, got {unique_colors:?}"
        );
    }

    #[test]
    fn unknown_theme_and_language_fall_back_gracefully() {
        let mut hl = SyntaxHighlighter::new();
        let lines = hl.highlight_lines("hello world", Some("nonexistentlang"), "nonexistent-theme");
        assert_eq!(lines.len(), 1);
        let text: String = lines[0].iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(text, "hello world");
    }

    #[test]
    fn cache_bounds_memory_at_max_entries() {
        let mut hl = SyntaxHighlighter::new();
        for i in 0..=MAX_CACHE_ENTRIES + 5 {
            let snippet = format!("let v{i} = {i};");
            let _ = hl.highlight_lines(&snippet, Some("rs"), "base16-ocean.dark");
        }
        assert!(hl.cache.len() <= MAX_CACHE_ENTRIES);
    }
}
