pub mod engine;
pub mod paths;
pub mod snippets;

pub use engine::{apply_completion, compute_completions, extract_footnotes};

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use tempfile::tempdir;

    use super::engine::fuzzy_score;
    use super::paths::scan_relative_paths;
    use super::snippets::{CALLOUT_KINDS, CODE_LANGUAGES, EMOJI_SHORTCODES, SLASH_SNIPPETS};
    use super::{apply_completion, compute_completions, extract_footnotes};
    use crate::model::{CompletionKind, CompletionRequest, HeadingAnchor};

    fn make_req<'a>(
        text: &'a str,
        cursor_char: usize,
        base_dir: Option<&'a Path>,
        headings: &'a [HeadingAnchor],
        explicit: bool,
    ) -> CompletionRequest<'a> {
        CompletionRequest {
            text,
            cursor_char,
            base_dir,
            headings,
            explicit,
            wiki_notes: &[],
        }
    }

    fn heading(level: u8, title: &str, slug: &str) -> HeadingAnchor {
        HeadingAnchor {
            level,
            title: title.to_owned(),
            slug: slug.to_owned(),
            line: 1,
            byte_offset: 0,
        }
    }

    #[test]
    fn wikilink_completion_filters_notes_and_closes_brackets() {
        use crate::knowledge::WikiNote;
        let notes = vec![
            WikiNote { insert: "Project Plan".into(), label: "Project Plan".into(), detail: "Projects/Project Plan.md".into() },
            WikiNote { insert: "Plan|Roadmap".into(), label: "Roadmap".into(), detail: "alias · Plan.md".into() },
            WikiNote { insert: "Daily".into(), label: "Daily".into(), detail: "Daily.md".into() },
        ];
        let text = "See [[pla";
        let mut req = make_req(text, text.chars().count(), None, &[], false);
        req.wiki_notes = &notes;
        let res = compute_completions(&req).expect("wikilink completions");
        assert_eq!(res.trigger, "[[");
        let labels: Vec<&str> = res.items.iter().map(|i| i.label.as_str()).collect();
        assert!(labels.contains(&"Project Plan"));
        assert!(!labels.contains(&"Daily"));
        let item = res.items.iter().find(|i| i.label == "Project Plan").unwrap();
        assert_eq!(item.insert_text, "Project Plan]]");
        assert_eq!(item.kind, CompletionKind::Note);
        let (applied, _) = apply_completion(text, item);
        assert_eq!(applied, "See [[Project Plan]]");

        // Existing closing brackets are not duplicated; typing an alias stops completion.
        let text2 = "[[da]]";
        let mut req2 = make_req(text2, 4, None, &[], false);
        req2.wiki_notes = &notes;
        let res2 = compute_completions(&req2).unwrap();
        assert_eq!(res2.items[0].insert_text, "Daily");
        let text3 = "[[Plan|al";
        let mut req3 = make_req(text3, text3.chars().count(), None, &[], false);
        req3.wiki_notes = &notes;
        assert!(compute_completions(&req3).is_none_or(|r| r.trigger != "[["));
    }

    #[test]
    fn snippet_catalog_covers_required_items() {
        let expected_slash = [
            "/h1", "/h2", "/h3", "/h4", "/h5", "/h6", "/table", "/code", "/todo", "/quote",
            "/callout", "/link", "/image", "/hr", "/details",
        ];
        for cmd in expected_slash {
            assert!(
                SLASH_SNIPPETS.iter().any(|s| s.label == cmd),
                "missing slash snippet {cmd}"
            );
        }
        assert_eq!(CODE_LANGUAGES.len(), 20);
        assert_eq!(CALLOUT_KINDS.len(), 5);
        assert!(EMOJI_SHORTCODES.len() >= 50);
    }

    #[test]
    fn fuzzy_score_orders_exact_prefix_ci_prefix_substring_subsequence() {
        assert!(fuzzy_score("rust", "").is_some());

        let exact = fuzzy_score("rust", "rust").unwrap();
        let exact_prefix = fuzzy_score("rustfmt", "rust").unwrap();
        let ci_prefix = fuzzy_score("RustLang", "rust").unwrap();
        let substring = fuzzy_score("my_rust_lib", "rust").unwrap();
        let subseq = fuzzy_score("r_u_s_t", "rust").unwrap();

        assert!(exact > exact_prefix);
        assert!(exact_prefix > ci_prefix);
        assert!(ci_prefix > substring);
        assert!(substring > subseq);
        assert_eq!(fuzzy_score("python", "rust"), None);
    }

    #[test]
    fn extract_footnotes_unique_in_document_order_skips_code_blocks() {
        let md = "\
Paragraph[^first] and [^second].

```markdown
[^in_code]: should be ignored
```

[^first]: First definition
[^second]: Second definition
[^first]: Duplicate definition
[^alpha-1]: Third unique
";
        assert_eq!(
            extract_footnotes(md),
            vec![
                "first".to_owned(),
                "second".to_owned(),
                "alpha-1".to_owned()
            ]
        );
    }

    #[test]
    fn image_path_completion_filters_images_and_dirs() {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join("assets/icons")).unwrap();
        fs::create_dir_all(dir.path().join(".git")).unwrap();
        fs::create_dir_all(dir.path().join("target")).unwrap();
        fs::create_dir_all(dir.path().join("node_modules")).unwrap();
        fs::write(dir.path().join("assets/logo.png"), b"png").unwrap();
        fs::write(dir.path().join("assets/photo.jpg"), b"jpg").unwrap();
        fs::write(dir.path().join("assets/notes.md"), b"# notes").unwrap();
        fs::write(dir.path().join(".hidden.png"), b"hidden").unwrap();

        let root_items = scan_relative_paths(dir.path(), "", true);
        assert_eq!(root_items, vec![("assets/".to_owned(), true)]);

        let sub_items = scan_relative_paths(dir.path(), "assets/", true);
        assert_eq!(
            sub_items,
            vec![
                ("assets/icons/".to_owned(), true),
                ("assets/logo.png".to_owned(), false),
                ("assets/photo.jpg".to_owned(), false),
            ]
        );

        let text = "Look: ![diagram](assets/lo";
        let req = make_req(text, text.chars().count(), Some(dir.path()), &[], false);
        let res = compute_completions(&req).expect("expected image path completions");
        assert_eq!(res.trigger, "![](");
        assert_eq!(res.items.len(), 1);
        assert_eq!(res.items[0].kind, CompletionKind::Path);
        assert_eq!(res.items[0].label, "assets/logo.png");

        let (applied, cursor) = apply_completion(text, &res.items[0]);
        assert_eq!(applied, "Look: ![diagram](assets/logo.png");
        assert_eq!(cursor, applied.chars().count());
    }

    #[test]
    fn link_path_completion_prioritizes_dirs_and_markdown_and_blocks_traversal() {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join("docs")).unwrap();
        fs::write(dir.path().join("guide.md"), b"# Guide").unwrap();
        fs::write(dir.path().join("data.bin"), b"bin").unwrap();
        fs::write(dir.path().join("readme.txt"), b"txt").unwrap();

        let items = scan_relative_paths(dir.path(), "", false);
        assert_eq!(
            items,
            vec![
                ("docs/".to_owned(), true),
                ("guide.md".to_owned(), false),
                ("readme.txt".to_owned(), false),
                ("data.bin".to_owned(), false),
            ]
        );

        // Traversal and nonexistent dirs never panic and return empty.
        assert!(scan_relative_paths(dir.path(), "../secret", false).is_empty());
        assert!(scan_relative_paths(dir.path(), "/etc/passwd", false).is_empty());
        assert!(scan_relative_paths(dir.path(), "nonexistent/", false).is_empty());

        let text = "See [guide](gui";
        let req = make_req(text, text.chars().count(), Some(dir.path()), &[], false);
        let res = compute_completions(&req).unwrap();
        assert_eq!(res.trigger, "](");
        assert_eq!(res.items[0].label, "guide.md");
        let (applied, _) = apply_completion(text, &res.items[0]);
        assert_eq!(applied, "See [guide](guide.md");
    }

    #[test]
    fn path_scan_caps_at_50_entries() {
        let dir = tempdir().unwrap();
        for i in 0..65 {
            fs::write(dir.path().join(format!("file_{i:02}.md")), b"hi").unwrap();
        }
        let items = scan_relative_paths(dir.path(), "", false);
        assert_eq!(items.len(), 50);
    }

    #[test]
    fn heading_anchor_completion_matches_slug_and_title() {
        let headings = vec![
            heading(1, "Getting Started", "getting-started"),
            heading(2, "API Reference", "api-reference"),
        ];

        let text = "Jump to [start](#get";
        let req = make_req(text, text.chars().count(), None, &headings, false);
        let res = compute_completions(&req).expect("expected heading anchor completions");
        assert_eq!(res.trigger, "](#");
        assert_eq!(res.items[0].kind, CompletionKind::Heading);
        assert_eq!(res.items[0].label, "#getting-started");

        let (applied, cursor) = apply_completion(text, &res.items[0]);
        assert_eq!(applied, "Jump to [start](#getting-started)");
        assert_eq!(cursor, applied.chars().count());

        // When closing ')' already exists after cursor, do not duplicate ')'.
        let text_paired = "Jump to [start](#api)";
        let cursor_pos = "Jump to [start](#api".chars().count();
        let req2 = make_req(text_paired, cursor_pos, None, &headings, false);
        let res2 = compute_completions(&req2).unwrap();
        let (applied2, cursor2) = apply_completion(text_paired, &res2.items[0]);
        assert_eq!(applied2, "Jump to [start](#api-reference)");
        assert_eq!(cursor2, "Jump to [start](#api-reference".chars().count());

        // Bare ](# without preceding [ also triggers heading anchor.
        let bare = "](#ref";
        let req3 = make_req(bare, bare.chars().count(), None, &headings, false);
        let res3 = compute_completions(&req3).unwrap();
        assert_eq!(res3.items[0].label, "#api-reference");
    }

    #[test]
    fn footnote_completion_replaces_prefix_and_closes_bracket() {
        let doc = "Here is a claim[^my\n\n[^my-source]: Some paper\n[^other]: Another";
        let cursor = "Here is a claim[^my".chars().count();
        let req = make_req(doc, cursor, None, &[], false);
        let res = compute_completions(&req).expect("expected footnote completions");
        assert_eq!(res.trigger, "[^");
        assert_eq!(res.items[0].kind, CompletionKind::Footnote);
        assert_eq!(res.items[0].label, "[^my-source]");

        let (applied, new_cursor) = apply_completion(doc, &res.items[0]);
        assert!(applied.starts_with("Here is a claim[^my-source]"));
        assert_eq!(new_cursor, "Here is a claim[^my-source]".chars().count());
    }

    #[test]
    fn code_fence_language_completion_and_closing_fence_behavior() {
        let text = "  ```ru";
        let req = make_req(text, text.chars().count(), None, &[], false);
        let res = compute_completions(&req).expect("expected language completion");
        assert_eq!(res.trigger, "```");
        assert_eq!(res.items[0].kind, CompletionKind::Language);
        assert_eq!(res.items[0].label, "rust");

        let (applied, cursor) = apply_completion(text, &res.items[0]);
        assert_eq!(applied, "  ```rust");
        assert_eq!(cursor, applied.chars().count());

        // Closing ``` inside an open code block should not trigger language list.
        let closing = "```rust\nlet x = 1;\n```";
        let req_close = make_req(closing, closing.chars().count(), None, &[], false);
        assert!(compute_completions(&req_close).is_none());
    }

    #[test]
    fn github_callout_completion_inserts_closing_bracket_and_quote_caret() {
        let text = "> [!wa";
        let req = make_req(text, text.chars().count(), None, &[], false);
        let res = compute_completions(&req).expect("expected callout completion");
        assert_eq!(res.trigger, "> [!");
        assert_eq!(res.items[0].kind, CompletionKind::Syntax);
        assert_eq!(res.items[0].label, "WARNING");

        let (applied, cursor) = apply_completion(text, &res.items[0]);
        assert_eq!(applied, "> [!WARNING]\n> ");
        assert_eq!(cursor, applied.chars().count());
    }

    #[test]
    fn task_checkbox_completion_supports_dash_and_star() {
        let text = "  - [";
        let req = make_req(text, text.chars().count(), None, &[], false);
        let res = compute_completions(&req).expect("expected task checkbox");
        assert_eq!(res.items.len(), 2);
        assert_eq!(res.items[0].label, "- [ ] ");
        assert_eq!(res.items[1].label, "- [x] ");

        let (applied, cursor) = apply_completion(text, &res.items[0]);
        assert_eq!(applied, "  - [ ] ");
        assert_eq!(cursor, applied.chars().count());

        let star_text = "* [x";
        let req_star = make_req(star_text, star_text.chars().count(), None, &[], false);
        let res_star = compute_completions(&req_star).unwrap();
        assert_eq!(res_star.items.len(), 1);
        let (applied_star, _) = apply_completion(star_text, &res_star.items[0]);
        assert_eq!(applied_star, "* [x] ");
    }

    #[test]
    fn atx_heading_completion_respects_explicit_trailing_space() {
        let text = "##";
        let req = make_req(text, text.chars().count(), None, &[], false);
        let res = compute_completions(&req).expect("expected ATX heading completion");
        assert_eq!(res.trigger, "#");
        assert_eq!(res.items[0].label, "## ");
        let (applied, cursor) = apply_completion(text, &res.items[0]);
        assert_eq!(applied, "## ");
        assert_eq!(cursor, 3);

        // Trailing space should not auto-trigger without explicit = true.
        let with_space = "## ";
        let req_auto = make_req(with_space, with_space.chars().count(), None, &[], false);
        assert!(compute_completions(&req_auto).is_none());

        let req_explicit = make_req(with_space, with_space.chars().count(), None, &[], true);
        let res_explicit = compute_completions(&req_explicit).unwrap();
        assert_eq!(res_explicit.trigger, "#");
        assert_eq!(res_explicit.items[0].label, "## ");
    }

    #[test]
    fn slash_command_completions_place_caret_at_natural_editing_spots() {
        // /link places caret inside []()
        let text = "Check /lin";
        let req = make_req(text, text.chars().count(), None, &[], false);
        let res = compute_completions(&req).unwrap();
        assert_eq!(res.trigger, "/");
        assert_eq!(res.items[0].label, "/link");
        let (applied, cursor) = apply_completion(text, &res.items[0]);
        assert_eq!(applied, "Check []()");
        assert_eq!(cursor, "Check [".chars().count());

        // /code places caret inside body
        let code_text = "/code";
        let code_req = make_req(code_text, code_text.chars().count(), None, &[], false);
        let code_res = compute_completions(&code_req).unwrap();
        let code_item = code_res.items.iter().find(|i| i.label == "/code").unwrap();
        let (applied_code, code_cursor) = apply_completion(code_text, code_item);
        assert_eq!(applied_code, "```\n\n```");
        assert_eq!(code_cursor, 4);

        // /table places caret in first data cell
        let table_text = "/table";
        let table_req = make_req(table_text, table_text.chars().count(), None, &[], false);
        let table_res = compute_completions(&table_req).unwrap();
        let table_item = table_res.items.iter().find(|i| i.label == "/table").unwrap();
        let (applied_table, table_cursor) = apply_completion(table_text, table_item);
        let before_caret: String = applied_table.chars().take(table_cursor).collect();
        assert!(before_caret.ends_with("\n| "));

        // URL path must not trigger slash commands
        let url_text = "https://example.com/ta";
        let url_req = make_req(url_text, url_text.chars().count(), None, &[], false);
        assert!(compute_completions(&url_req).is_none());
    }

    #[test]
    fn emoji_shortcode_completion_requires_identifier_unless_explicit() {
        let text = "Launch :roc";
        let req = make_req(text, text.chars().count(), None, &[], false);
        let res = compute_completions(&req).expect("expected emoji completion");
        assert_eq!(res.trigger, ":");
        assert_eq!(res.items[0].kind, CompletionKind::Emoji);
        assert_eq!(res.items[0].label, ":rocket:");

        let (applied, cursor) = apply_completion(text, &res.items[0]);
        assert_eq!(applied, "Launch 🚀");
        assert_eq!(cursor, "Launch 🚀".chars().count());

        // Bare ':' does not trigger unless explicit == true
        let bare = "Status :";
        assert!(compute_completions(&make_req(bare, bare.chars().count(), None, &[], false)).is_none());
        let explicit_res =
            compute_completions(&make_req(bare, bare.chars().count(), None, &[], true)).unwrap();
        assert_eq!(explicit_res.trigger, ":");
    }

    #[test]
    fn explicit_fallback_offers_snippets_at_cursor() {
        let text = "Hello world";
        let cursor = "Hello ".chars().count();
        let req = make_req(text, cursor, None, &[], true);
        let res = compute_completions(&req).expect("expected explicit fallback");
        assert_eq!(res.trigger, "");
        assert!(res.items.iter().any(|i| i.label == "/table"));

        let link_item = res.items.iter().find(|i| i.label == "/link").unwrap();
        let (applied, new_cursor) = apply_completion(text, link_item);
        assert_eq!(applied, "Hello []()world");
        assert_eq!(new_cursor, "Hello [".chars().count());
    }

    #[test]
    fn multibyte_utf8_emoji_and_cjk_before_cursor_preserve_char_indices() {
        let text = "你好 🚀 世界 /li trailing 中文";
        let cursor_char = "你好 🚀 世界 /li".chars().count();
        let req = make_req(text, cursor_char, None, &[], false);
        let res = compute_completions(&req).expect("expected slash completion after UTF-8");
        let link_item = res.items.iter().find(|i| i.label == "/link").unwrap();

        let (applied, new_cursor) = apply_completion(text, link_item);
        assert_eq!(applied, "你好 🚀 世界 []() trailing 中文");
        assert_eq!(new_cursor, "你好 🚀 世界 [".chars().count());

        // Also test emoji trigger after CJK + emoji on a second line
        let text2 = "第一行 🎉\n测试 :wa";
        let cursor2 = text2.chars().count();
        let req2 = make_req(text2, cursor2, None, &[], false);
        let res2 = compute_completions(&req2).unwrap();
        assert_eq!(res2.items[0].label, ":warning:");
        let (applied2, new_cursor2) = apply_completion(text2, &res2.items[0]);
        assert_eq!(applied2, "第一行 🎉\n测试 ⚠️");
        assert_eq!(new_cursor2, applied2.chars().count());
    }
}
