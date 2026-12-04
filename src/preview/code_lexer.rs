//! Line-based code tokenizer shared by the editor, fenced code blocks, and PDF export.
//!
//! `scan_code_line` lexes one line at a time. Everything that crosses a line break lives in
//! `CodeState`, so the editor can re-lex only edited lines until the state converges.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CodeTokenKind {
    Plain,
    Keyword,
    Type,
    String,
    Number,
    Comment,
    Func,
    Punct,
}

/// Element whose body is raw text rather than markup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RawElement {
    Script,
    Style,
}

impl RawElement {
    fn closing(self) -> &'static str {
        match self {
            Self::Script => "</script",
            Self::Style => "</style",
        }
    }
}

/// Lexer state carried across a line break.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum CodeState {
    #[default]
    Normal,
    /// `/* */`, with nesting depth for languages that nest.
    BlockComment(u32),
    /// PowerShell `<# #>`.
    PsComment,
    Str { quote: u8, escape: Option<u8> },
    /// C# `@"..."`, where `""` is an escaped quote.
    Verbatim,
    Triple { quote: u8, escape: Option<u8> },
    /// Rust `r##"..."##` with this many hashes.
    RustRaw(u8),
    /// PowerShell here-string `@"` / `@'`.
    PsHere(u8),
    /// Shell here-document, identified by its terminator's hash.
    Heredoc(u64),
    XmlComment,
    /// Inside `<tag ...`, possibly within a quoted attribute value.
    XmlTag { raw: Option<RawElement>, quote: Option<u8> },
    XmlRaw(RawElement),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LangKind {
    Rust,
    JsTs,
    Python,
    Go,
    CStyle,
    CSharp,
    Java,
    Kotlin,
    Swift,
    Json,
    XmlHtml,
    Sql,
    Shell,
    PowerShell,
    Batch,
    Yaml,
    Toml,
    Ini,
    Css,
    Scss,
    Mermaid,
    Plain,
}

impl LangKind {
    /// Languages where `()[]{}` pairs are worth matching in the editor. Markup, diagrams and
    /// plain text are left out.
    pub(crate) fn has_bracket_blocks(self) -> bool {
        !matches!(self, Self::XmlHtml | Self::Mermaid | Self::Plain)
    }

    /// Languages whose blocks are set by indentation.
    pub(crate) fn has_indent_blocks(self) -> bool {
        matches!(self, Self::Python | Self::Yaml)
    }

    pub(crate) fn from_tag(lang: Option<&str>) -> Self {
        match lang {
            Some("rs" | "rust") => Self::Rust,
            Some("js" | "jsx" | "ts" | "tsx" | "javascript" | "typescript" | "mjs" | "cjs") => {
                Self::JsTs
            }
            Some("py" | "python" | "py3") => Self::Python,
            Some("go" | "golang") => Self::Go,
            Some("c" | "h" | "cpp" | "cc" | "cxx" | "hpp") => Self::CStyle,
            Some("cs" | "csharp") => Self::CSharp,
            Some("java") => Self::Java,
            Some("kt" | "kotlin") => Self::Kotlin,
            Some("swift") => Self::Swift,
            Some("json" | "jsonc" | "geojson") => Self::Json,
            Some("xml" | "html" | "htm" | "svg" | "xaml" | "xhtml") => Self::XmlHtml,
            Some("sql" | "postgres" | "postgresql" | "sqlite" | "mysql") => Self::Sql,
            Some("sh" | "bash" | "zsh" | "shell") => Self::Shell,
            Some("ps1" | "powershell" | "pwsh") => Self::PowerShell,
            Some("bat" | "cmd" | "batch") => Self::Batch,
            Some("yaml" | "yml") => Self::Yaml,
            Some("toml") => Self::Toml,
            Some("ini" | "conf") => Self::Ini,
            Some("css") => Self::Css,
            Some("scss" | "less") => Self::Scss,
            Some("mermaid" | "mmd") => Self::Mermaid,
            _ => Self::Plain,
        }
    }

    fn is_c_family(self) -> bool {
        matches!(
            self,
            Self::CStyle | Self::CSharp | Self::Java | Self::Kotlin | Self::Swift
        )
    }

    fn supports_slash_comments(self) -> bool {
        self.is_c_family()
            || matches!(
                self,
                Self::Rust | Self::JsTs | Self::Go | Self::Scss | Self::Json
            )
    }

    fn supports_block_comments(self) -> bool {
        self.is_c_family()
            || matches!(
                self,
                Self::Rust | Self::JsTs | Self::Go | Self::Css | Self::Scss | Self::Sql
            )
    }

    fn nests_block_comments(self) -> bool {
        matches!(self, Self::Rust | Self::Kotlin | Self::Swift)
    }

    /// Whether a line comment starts at `line[i..]`.
    fn starts_line_comment(self, line: &str, i: usize) -> bool {
        let rest = &line.as_bytes()[i..];
        let prev = i.checked_sub(1).map(|p| line.as_bytes()[p]);
        let after_space = prev.is_none_or(|b| b.is_ascii_whitespace());
        match self {
            Self::Python | Self::Toml => rest[0] == b'#',
            Self::Yaml | Self::PowerShell => rest[0] == b'#' && after_space,
            Self::Shell => {
                rest[0] == b'#' && (after_space || matches!(prev, Some(b';' | b'(' | b')')))
            }
            Self::Ini => matches!(rest[0], b'#' | b';') && after_space,
            Self::Sql => rest.starts_with(b"--"),
            Self::Batch => {
                let word_end = rest
                    .iter()
                    .position(|b| !b.is_ascii_alphanumeric())
                    .unwrap_or(rest.len());
                let before = line[..i].trim_end_matches([' ', '\t', '@']);
                (before.is_empty() || before.ends_with(['&', '(']))
                    && (rest.starts_with(b"::") || rest[..word_end].eq_ignore_ascii_case(b"rem"))
            }
            _ => self.supports_slash_comments() && rest.starts_with(b"//"),
        }
    }

    /// Escape byte inside a string delimited by `quote`, if any.
    fn escape_byte(self, quote: u8) -> Option<u8> {
        match (self, quote) {
            (Self::Sql | Self::Batch | Self::Ini, _) | (Self::Go, b'`') => None,
            (Self::Shell | Self::Yaml | Self::Toml | Self::PowerShell, b'\'') => None,
            (Self::PowerShell, _) => Some(b'`'),
            _ => Some(b'\\'),
        }
    }

    /// Whether a string delimited by `quote` may continue on the next line.
    fn is_multiline_string(self, quote: u8) -> bool {
        match self {
            Self::Rust => quote == b'"',
            Self::JsTs | Self::Go => quote == b'`',
            Self::Shell | Self::PowerShell => quote != b'`',
            Self::Sql => quote == b'\'',
            _ => false,
        }
    }

    fn is_string_quote(self, quote: u8) -> bool {
        match quote {
            b'"' => true,
            b'\'' => !matches!(self, Self::Batch | Self::Ini | Self::Swift),
            b'`' => matches!(self, Self::JsTs | Self::Go | Self::Shell),
            _ => false,
        }
    }

    fn supports_triple_quote(self, quote: u8) -> bool {
        match self {
            Self::Python | Self::Toml => true,
            Self::CSharp | Self::Java | Self::Kotlin | Self::Swift => quote == b'"',
            _ => false,
        }
    }

    fn is_keyword(self, word: &str) -> bool {
        match self {
            Self::Rust => matches!(
                word,
                "as" | "async"
                    | "await"
                    | "break"
                    | "const"
                    | "continue"
                    | "crate"
                    | "dyn"
                    | "else"
                    | "enum"
                    | "extern"
                    | "false"
                    | "fn"
                    | "for"
                    | "if"
                    | "impl"
                    | "in"
                    | "let"
                    | "loop"
                    | "match"
                    | "mod"
                    | "move"
                    | "mut"
                    | "pub"
                    | "ref"
                    | "return"
                    | "self"
                    | "Self"
                    | "static"
                    | "struct"
                    | "super"
                    | "trait"
                    | "true"
                    | "type"
                    | "unsafe"
                    | "use"
                    | "where"
                    | "while"
            ),
            Self::JsTs => matches!(
                word,
                "as" | "async"
                    | "await"
                    | "break"
                    | "case"
                    | "catch"
                    | "class"
                    | "const"
                    | "continue"
                    | "default"
                    | "delete"
                    | "do"
                    | "else"
                    | "enum"
                    | "export"
                    | "extends"
                    | "false"
                    | "finally"
                    | "for"
                    | "from"
                    | "function"
                    | "if"
                    | "implements"
                    | "import"
                    | "in"
                    | "instanceof"
                    | "interface"
                    | "let"
                    | "new"
                    | "null"
                    | "of"
                    | "private"
                    | "protected"
                    | "public"
                    | "readonly"
                    | "return"
                    | "static"
                    | "super"
                    | "switch"
                    | "this"
                    | "throw"
                    | "true"
                    | "try"
                    | "type"
                    | "typeof"
                    | "undefined"
                    | "var"
                    | "void"
                    | "while"
                    | "yield"
            ),
            Self::Python => matches!(
                word,
                "and" | "as"
                    | "assert"
                    | "async"
                    | "await"
                    | "break"
                    | "class"
                    | "continue"
                    | "def"
                    | "del"
                    | "elif"
                    | "else"
                    | "except"
                    | "False"
                    | "finally"
                    | "for"
                    | "from"
                    | "global"
                    | "if"
                    | "import"
                    | "in"
                    | "is"
                    | "lambda"
                    | "None"
                    | "nonlocal"
                    | "not"
                    | "or"
                    | "pass"
                    | "raise"
                    | "return"
                    | "True"
                    | "try"
                    | "while"
                    | "with"
                    | "yield"
            ),
            Self::Go => matches!(
                word,
                "break" | "case"
                    | "chan"
                    | "const"
                    | "continue"
                    | "default"
                    | "defer"
                    | "else"
                    | "fallthrough"
                    | "false"
                    | "for"
                    | "func"
                    | "go"
                    | "goto"
                    | "if"
                    | "import"
                    | "interface"
                    | "map"
                    | "nil"
                    | "package"
                    | "range"
                    | "return"
                    | "select"
                    | "struct"
                    | "switch"
                    | "true"
                    | "type"
                    | "var"
            ),
            Self::CStyle => matches!(
                word,
                "auto" | "bool"
                    | "break"
                    | "case"
                    | "catch"
                    | "class"
                    | "const"
                    | "continue"
                    | "default"
                    | "delete"
                    | "do"
                    | "else"
                    | "enum"
                    | "explicit"
                    | "extern"
                    | "false"
                    | "final"
                    | "finally"
                    | "for"
                    | "if"
                    | "implements"
                    | "import"
                    | "inline"
                    | "interface"
                    | "namespace"
                    | "new"
                    | "null"
                    | "nullptr"
                    | "override"
                    | "package"
                    | "private"
                    | "protected"
                    | "public"
                    | "return"
                    | "sizeof"
                    | "static"
                    | "struct"
                    | "switch"
                    | "template"
                    | "this"
                    | "throw"
                    | "true"
                    | "try"
                    | "typedef"
                    | "typename"
                    | "using"
                    | "virtual"
                    | "void"
                    | "volatile"
                    | "while"
            ),
            Self::CSharp => {
                Self::CStyle.is_keyword(word) || matches!(
                word,
                "abstract" | "as" | "async" | "await" | "base" | "event" | "foreach" | "get"
                 | "in" | "init" | "internal" | "is" | "lock" | "out" | "partial" | "readonly"
                 | "record" | "ref" | "required" | "sealed" | "set" | "unsafe" | "var" | "when"
                 | "where" | "yield"
            )
            }
            Self::Java => {
                Self::CStyle.is_keyword(word) || matches!(
                word,
                "abstract" | "assert" | "boolean" | "byte" | "extends" | "instanceof" | "native"
                 | "record" | "sealed" | "super" | "synchronized" | "throws" | "transient"
                 | "var" | "yield"
            )
            }
            Self::Kotlin => matches!(
                word,
                "abstract" | "as" | "break" | "by" | "catch" | "class" | "companion" | "const"
                 | "constructor" | "continue" | "data" | "do" | "else" | "enum" | "false"
                 | "finally" | "for" | "fun" | "if" | "import" | "in" | "init" | "inline"
                 | "interface" | "internal" | "is" | "lateinit" | "null" | "object" | "open"
                 | "operator" | "override" | "package" | "private" | "protected" | "public"
                 | "return" | "sealed" | "super" | "suspend" | "this" | "throw" | "true"
                 | "try" | "typealias" | "val" | "var" | "when" | "where" | "while"
            ),
            Self::Swift => matches!(
                word,
                "as" | "associatedtype" | "async" | "await" | "break" | "case" | "catch"
                 | "class" | "continue" | "default" | "defer" | "deinit" | "do" | "else"
                 | "enum" | "extension" | "false" | "fileprivate" | "final" | "for" | "func"
                 | "guard" | "if" | "import" | "in" | "init" | "inout" | "internal" | "is"
                 | "lazy" | "let" | "mutating" | "nil" | "open" | "override" | "private"
                 | "protocol" | "public" | "repeat" | "return" | "self" | "Self" | "static"
                 | "struct" | "subscript" | "super" | "switch" | "throw" | "throws" | "true"
                 | "try" | "typealias" | "var" | "weak" | "where" | "while"
            ),
            Self::PowerShell => matches!(
                word.to_ascii_lowercase().as_str(),
                "begin" | "break" | "catch" | "class" | "continue" | "do" | "else" | "elseif"
                 | "end" | "enum" | "exit" | "filter" | "finally" | "for" | "foreach" | "function"
                 | "if" | "in" | "param" | "process" | "return" | "switch" | "throw" | "trap"
                 | "try" | "until" | "using" | "while"
            ),
            Self::Batch => matches!(
                word.to_ascii_lowercase().as_str(),
                "call" | "cd" | "copy" | "defined" | "del" | "do" | "echo" | "else" | "endlocal"
                 | "errorlevel" | "exist" | "exit" | "for" | "goto" | "if" | "in" | "md"
                 | "mkdir" | "move" | "not" | "pause" | "popd" | "pushd" | "rd" | "set"
                 | "setlocal" | "shift" | "start" | "title"
            ),
            Self::Json => matches!(word, "true" | "false" | "null"),
            Self::Sql => matches!(
                word.to_ascii_uppercase().as_str(),
                "SELECT"
                    | "FROM"
                    | "WHERE"
                    | "INSERT"
                    | "INTO"
                    | "VALUES"
                    | "UPDATE"
                    | "SET"
                    | "DELETE"
                    | "CREATE"
                    | "TABLE"
                    | "DROP"
                    | "ALTER"
                    | "JOIN"
                    | "LEFT"
                    | "RIGHT"
                    | "INNER"
                    | "OUTER"
                    | "ON"
                    | "AS"
                    | "AND"
                    | "OR"
                    | "NOT"
                    | "NULL"
                    | "IS"
                    | "IN"
                    | "ORDER"
                    | "BY"
                    | "GROUP"
                    | "HAVING"
                    | "LIMIT"
                    | "OFFSET"
                    | "DISTINCT"
                    | "ASC"
                    | "DESC"
                    | "PRIMARY"
                    | "KEY"
                    | "TRUE"
                    | "FALSE"
            ),
            Self::Shell => matches!(
                word,
                "if" | "then"
                    | "else"
                    | "elif"
                    | "fi"
                    | "for"
                    | "in"
                    | "do"
                    | "done"
                    | "while"
                    | "case"
                    | "esac"
                    | "function"
                    | "return"
                    | "exit"
                    | "export"
                    | "local"
                    | "true"
                    | "false"
            ),
            Self::Yaml | Self::Toml | Self::Ini => matches!(word, "true" | "false" | "null" | "yes" | "no"),
            Self::Css | Self::Scss => matches!(
                word,
                "important" | "none" | "auto" | "inherit" | "initial" | "flex" | "grid" | "block"
                    | "inline" | "solid" | "relative" | "absolute" | "fixed"
            ),
            Self::XmlHtml | Self::Mermaid | Self::Plain => false,
        }
    }

    fn is_primitive_type(self, word: &str) -> bool {
        match self {
            Self::Rust => matches!(
                word,
                "bool" | "char"
                    | "str"
                    | "u8"
                    | "u16"
                    | "u32"
                    | "u64"
                    | "u128"
                    | "usize"
                    | "i8"
                    | "i16"
                    | "i32"
                    | "i64"
                    | "i128"
                    | "isize"
                    | "f32"
                    | "f64"
                    | "String"
                    | "Vec"
                    | "Option"
                    | "Result"
                    | "Box"
                    | "Arc"
            ),
            Self::JsTs => matches!(
                word,
                "string" | "number" | "boolean" | "any" | "unknown" | "never" | "object" | "Promise"
                    | "Array"
                    | "Record"
            ),
            Self::Go => matches!(
                word,
                "bool" | "byte"
                    | "error"
                    | "float32"
                    | "float64"
                    | "int"
                    | "int8"
                    | "int16"
                    | "int32"
                    | "int64"
                    | "rune"
                    | "string"
                    | "uint"
                    | "uint8"
                    | "uint16"
                    | "uint32"
                    | "uint64"
                    | "uintptr"
            ),
            _ if self.is_c_family() => matches!(
                word,
                "int" | "long" | "short" | "char" | "float" | "double" | "unsigned" | "signed"
                    | "size_t"
                    | "uint32_t"
                    | "int32_t"
                    | "string"
                    | "String"
            ),
            Self::Python => matches!(
                word,
                "int" | "float" | "str" | "bool" | "list" | "dict" | "set" | "tuple" | "bytes"
            ),
            _ => false,
        }
    }
}

fn char_len(line: &str, i: usize) -> usize {
    line[i..].chars().next().map_or(1, char::len_utf8)
}

fn hash_word(word: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    word.hash(&mut hasher);
    hasher.finish()
}

/// Byte offset just past the first unescaped `delim` at or after `from`. `delim` is ASCII.
fn find_end(line: &str, from: usize, delim: &[u8], escape: Option<u8>) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut i = from;
    while i < bytes.len() {
        if escape == Some(bytes[i]) {
            i += 2;
        } else if bytes[i..].starts_with(delim) {
            return Some(i + delim.len());
        } else {
            i += 1;
        }
    }
    None
}

fn find_verbatim_end(line: &str, from: usize) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut i = from;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            if bytes.get(i + 1) != Some(&b'"') {
                return Some(i + 1);
            }
            i += 1;
        }
        i += 1;
    }
    None
}

fn find_rust_raw_end(line: &str, from: usize, hashes: usize) -> Option<usize> {
    let bytes = line.as_bytes();
    (from..bytes.len()).find_map(|i| {
        let end = i + 1 + hashes;
        (bytes[i] == b'"' && end <= bytes.len() && bytes[i + 1..end].iter().all(|&b| b == b'#'))
            .then_some(end)
    })
}

/// End of the block comment body at `from`, or `None` with `depth` left at its EOL value.
fn find_block_comment_end(line: &str, from: usize, nests: bool, depth: &mut u32) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut i = from;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"*/") {
            *depth -= 1;
            i += 2;
            if *depth == 0 {
                return Some(i);
            }
        } else if nests && bytes[i..].starts_with(b"/*") {
            *depth += 1;
            i += 2;
        } else {
            i += 1;
        }
    }
    None
}

/// End of a JavaScript regex literal starting at `start`, if it closes on this line.
fn find_regex_end(line: &str, start: usize) -> Option<usize> {
    let before = line[..start].trim_end();
    let allowed = before.is_empty()
        || before.ends_with([
            '(', ',', '=', ':', '[', '!', '&', '|', '?', '{', '}', ';', '>', '+',
        ])
        || before
            .rsplit(|c: char| !c.is_alphanumeric())
            .next()
            .is_some_and(|w| matches!(w, "return" | "case" | "typeof"));
    if !allowed {
        return None;
    }
    let bytes = line.as_bytes();
    let mut in_class = false;
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 1,
            b'[' => in_class = true,
            b']' => in_class = false,
            b'/' if !in_class => return Some(i + 1),
            _ => {}
        }
        i += 1;
    }
    None
}

/// Terminator of a `<<EOF` / `<<-'EOF'` here-document starting at `i`.
fn heredoc_word(line: &str, i: usize) -> Option<&str> {
    // Requiring a preceding space keeps arithmetic shifts such as `$((x<<n))` out.
    if i > 0 && !line.as_bytes()[i - 1].is_ascii_whitespace() {
        return None;
    }
    let rest = line[i..].strip_prefix("<<")?;
    let rest = rest.strip_prefix('-').unwrap_or(rest);
    let rest = rest.trim_start_matches(['\'', '"', '\\']);
    if !rest.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
        return None;
    }
    let end = rest
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .unwrap_or(rest.len());
    Some(&rest[..end])
}

/// Tokenize one line (without its terminator), emitting contiguous spans over the whole line.
pub(crate) fn scan_code_line(
    line: &str,
    lang: LangKind,
    state: &mut CodeState,
    mut emit: impl FnMut(usize, CodeTokenKind),
) {
    if lang == LangKind::XmlHtml {
        scan_xml_line(line, state, &mut emit);
        return;
    }

    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    // A here-document body starts on the line after its `<<EOF` marker.
    let mut pending_heredoc = None;

    while i < len || *state == CodeState::Normal && pending_heredoc.is_some() {
        if i >= len {
            *state = CodeState::Heredoc(pending_heredoc.take().unwrap_or_default());
            return;
        }

        // Continue a construct opened earlier on this line or on a previous line.
        if *state != CodeState::Normal {
            let mut kind = CodeTokenKind::String;
            let end = match state {
                CodeState::Normal => Some(i),
                CodeState::BlockComment(depth) => {
                    kind = CodeTokenKind::Comment;
                    find_block_comment_end(line, i, lang.nests_block_comments(), depth)
                }
                CodeState::PsComment => {
                    kind = CodeTokenKind::Comment;
                    find_end(line, i, b"#>", None)
                }
                CodeState::Str { quote, escape } => find_end(line, i, &[*quote], *escape),
                CodeState::Verbatim => find_verbatim_end(line, i),
                CodeState::Triple { quote, escape } => find_end(line, i, &[*quote; 3], *escape),
                CodeState::RustRaw(hashes) => find_rust_raw_end(line, i, *hashes as usize),
                // Only a terminator at the start of a line closes a here-string.
                CodeState::PsHere(quote) => {
                    (i == 0 && bytes.starts_with(&[*quote, b'@'])).then_some(2)
                }
                CodeState::Heredoc(word) => (hash_word(line.trim()) == *word).then_some(len),
                CodeState::XmlComment | CodeState::XmlTag { .. } | CodeState::XmlRaw(_) => Some(i),
            };
            emit(end.unwrap_or(len) - i, kind);
            match end {
                Some(end) => {
                    i = end;
                    *state = CodeState::Normal;
                    continue;
                }
                None => return,
            }
        }

        let b = bytes[i];

        if b.is_ascii_whitespace() {
            let start = i;
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            emit(i - start, CodeTokenKind::Plain);
            continue;
        }

        // Openers of constructs that may span lines: emit the opener, then let the
        // continuation branch above consume the body.
        let opener = if lang.supports_block_comments() && line[i..].starts_with("/*") {
            Some((2, CodeTokenKind::Comment, CodeState::BlockComment(1)))
        } else if lang == LangKind::PowerShell && line[i..].starts_with("<#") {
            Some((2, CodeTokenKind::Comment, CodeState::PsComment))
        } else if lang == LangKind::PowerShell
            && matches!(line[i..].trim_end(), "@\"" | "@'")
        {
            Some((len - i, CodeTokenKind::String, CodeState::PsHere(bytes[i + 1])))
        } else if lang == LangKind::CSharp && line[i..].starts_with("@\"") {
            Some((2, CodeTokenKind::String, CodeState::Verbatim))
        } else if lang == LangKind::CSharp
            && (line[i..].starts_with("$@\"") || line[i..].starts_with("@$\""))
        {
            Some((3, CodeTokenKind::String, CodeState::Verbatim))
        } else if lang.supports_triple_quote(b) && matches!(b, b'"' | b'\'') && bytes[i..].starts_with(&[b; 3]) {
            let escape = match lang {
                LangKind::CSharp | LangKind::Kotlin => None,
                _ => lang.escape_byte(b),
            };
            Some((3, CodeTokenKind::String, CodeState::Triple { quote: b, escape }))
        } else {
            rust_raw_opener(line, i, lang)
        };
        if let Some((open_len, kind, next)) = opener {
            emit(open_len, kind);
            i += open_len;
            *state = next;
            continue;
        }

        if lang.starts_line_comment(line, i) {
            emit(len - i, CodeTokenKind::Comment);
            i = len;
            continue;
        }

        if lang == LangKind::Shell
            && pending_heredoc.is_none()
            && let Some(word) = heredoc_word(line, i)
        {
            pending_heredoc = Some(hash_word(word));
        }

        // A backslash outside a shell string escapes the next character (`don\'t`).
        if lang == LangKind::Shell && b == b'\\' && i + 1 < len {
            let n = 1 + char_len(line, i + 1);
            emit(n, CodeTokenKind::Plain);
            i += n;
            continue;
        }
        if lang == LangKind::PowerShell && b == b'`' && i + 1 < len {
            let n = 1 + char_len(line, i + 1);
            emit(n, CodeTokenKind::Plain);
            i += n;
            continue;
        }

        // In YAML plain scalars (`it's`) a quote inside a word is not a delimiter.
        let quote_in_word =
            lang == LangKind::Yaml && i > 0 && !matches!(bytes[i - 1], b' ' | b'\t' | b'[' | b'{' | b',' | b':');
        if lang.is_string_quote(b) && !quote_in_word {
            // In Rust, a quote that does not close a char literal starts a lifetime.
            if lang == LangKind::Rust && b == b'\'' {
                let is_char_lit = (bytes.get(i + 1) == Some(&b'\\') && line[i + 2..].contains('\''))
                    || line[i + 1..]
                        .chars()
                        .next()
                        .is_some_and(|ch| bytes.get(i + 1 + ch.len_utf8()) == Some(&b'\''));
                if !is_char_lit {
                    let start = i;
                    i += 1;
                    while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                        i += 1;
                    }
                    emit(i - start, CodeTokenKind::Type);
                    continue;
                }
            }

            let start = i;
            let escape = lang.escape_byte(b);
            let end = find_end(line, i + 1, &[b], escape);
            if end.is_none() && lang.is_multiline_string(b) {
                *state = CodeState::Str { quote: b, escape };
                emit(len - start, CodeTokenKind::String);
                return;
            }
            i = end.unwrap_or(len);
            let is_key = match lang {
                LangKind::Json => line[i..].trim_start().starts_with(':'),
                LangKind::Yaml => line[i..].trim_start().starts_with(':'),
                _ => false,
            };
            emit(
                i - start,
                if is_key { CodeTokenKind::Type } else { CodeTokenKind::String },
            );
            continue;
        }

        if lang == LangKind::JsTs
            && b == b'/'
            && let Some(end) = find_regex_end(line, i)
        {
            emit(end - i, CodeTokenKind::String);
            i = end;
            continue;
        }

        if b.is_ascii_digit()
            || (b == b'-' && lang == LangKind::Json && bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
        {
            let start = i;
            i += 1;
            while i < len {
                let c = bytes[i];
                // Leave range operators (`1..10`) and, in C++, accept digit separators (`1'000`).
                let range = c == b'.' && bytes.get(i + 1) == Some(&b'.');
                let separator = c == b'\''
                    && lang == LangKind::CStyle
                    && bytes.get(i + 1).is_some_and(u8::is_ascii_hexdigit);
                if separator || c.is_ascii_alphanumeric() || (matches!(c, b'.' | b'_') && !range) {
                    i += 1;
                } else {
                    break;
                }
            }
            emit(i - start, CodeTokenKind::Number);
            continue;
        }

        if b.is_ascii_alphabetic()
            || b == b'_'
            || (b == b'$'
                && matches!(lang, LangKind::Shell | LangKind::PowerShell | LangKind::JsTs))
        {
            let start = i;
            i += 1;
            while i < len
                && (bytes[i].is_ascii_alphanumeric()
                    || bytes[i] == b'_'
                    || (matches!(lang, LangKind::Css | LangKind::Scss) && bytes[i] == b'-'))
            {
                i += 1;
            }
            let word = &line[start..i];
            if lang == LangKind::Rust
                && bytes.get(i) == Some(&b'!')
                && bytes.get(i + 1) != Some(&b'=')
            {
                i += 1;
                emit(i - start, CodeTokenKind::Func);
                continue;
            }

            let next_non_ws = line[i..].bytes().find(|c| !c.is_ascii_whitespace());
            let is_key = match lang {
                LangKind::Yaml => next_non_ws == Some(b':'),
                LangKind::Toml | LangKind::Ini => matches!(next_non_ws, Some(b':' | b'=')),
                _ => false,
            };
            let kind = if is_key {
                CodeTokenKind::Type
            } else if lang.is_keyword(word) {
                CodeTokenKind::Keyword
            } else if lang.is_primitive_type(word) {
                CodeTokenKind::Type
            } else if next_non_ws == Some(b'(') {
                CodeTokenKind::Func
            } else if word.as_bytes()[0].is_ascii_uppercase()
                && word.bytes().any(|c| c.is_ascii_lowercase())
            {
                CodeTokenKind::Type
            } else {
                CodeTokenKind::Plain
            };
            emit(i - start, kind);
            continue;
        }

        if b.is_ascii_punctuation() {
            emit(1, CodeTokenKind::Punct);
            i += 1;
        } else {
            let n = char_len(line, i);
            emit(n, CodeTokenKind::Plain);
            i += n;
        }
    }
}

/// Rust `r"`, `r#"`, `br"`, `cr"` raw string opener at the start of a word.
fn rust_raw_opener(
    line: &str,
    i: usize,
    lang: LangKind,
) -> Option<(usize, CodeTokenKind, CodeState)> {
    if lang != LangKind::Rust {
        return None;
    }
    let rest = &line.as_bytes()[i..];
    let prefix = match rest {
        [b'r', ..] => 1,
        [b'b' | b'c', b'r', ..] => 2,
        _ => return None,
    };
    let hashes = rest[prefix..].iter().take_while(|&&b| b == b'#').count();
    (rest.get(prefix + hashes) == Some(&b'"') && hashes <= u8::MAX as usize).then_some((
        prefix + hashes + 1,
        CodeTokenKind::String,
        CodeState::RustRaw(hashes as u8),
    ))
}

fn scan_xml_line(line: &str, state: &mut CodeState, emit: &mut impl FnMut(usize, CodeTokenKind)) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        match *state {
            CodeState::XmlComment => {
                let end = find_end(line, i, b"-->", None);
                emit(end.unwrap_or(len) - i, CodeTokenKind::Comment);
                i = end.unwrap_or(len);
                if end.is_some() {
                    *state = CodeState::Normal;
                }
            }
            CodeState::XmlRaw(element) => {
                let closing = element.closing().as_bytes();
                let end = (i..len).find(|&p| {
                    bytes
                        .get(p..p + closing.len())
                        .is_some_and(|s| s.eq_ignore_ascii_case(closing))
                });
                let stop = end.unwrap_or(len);
                if stop > i {
                    emit(stop - i, CodeTokenKind::Plain);
                }
                i = stop;
                if end.is_some() {
                    *state = CodeState::Normal;
                }
            }
            CodeState::XmlTag { raw, quote: Some(q) } => {
                let end = find_end(line, i, &[q], None);
                emit(end.unwrap_or(len) - i, CodeTokenKind::String);
                i = end.unwrap_or(len);
                if end.is_some() {
                    *state = CodeState::XmlTag { raw, quote: None };
                }
            }
            CodeState::XmlTag { raw, quote: None } => {
                let b = bytes[i];
                if b == b'>' {
                    emit(1, CodeTokenKind::Punct);
                    i += 1;
                    *state = raw.map_or(CodeState::Normal, CodeState::XmlRaw);
                } else if matches!(b, b'/' | b'?') && bytes.get(i + 1) == Some(&b'>') {
                    emit(2, CodeTokenKind::Punct);
                    i += 2;
                    *state = CodeState::Normal;
                } else if matches!(b, b'"' | b'\'') {
                    emit(1, CodeTokenKind::String);
                    i += 1;
                    *state = CodeState::XmlTag { raw, quote: Some(b) };
                } else if matches!(b, b'=' | b'/' | b'?') {
                    emit(1, CodeTokenKind::Punct);
                    i += 1;
                } else {
                    let start = i;
                    let space = b.is_ascii_whitespace();
                    while i < len
                        && bytes[i].is_ascii_whitespace() == space
                        && !matches!(bytes[i], b'=' | b'>' | b'/' | b'?' | b'"' | b'\'')
                    {
                        i += 1;
                    }
                    emit(
                        i - start,
                        if space { CodeTokenKind::Plain } else { CodeTokenKind::Number },
                    );
                }
            }
            _ => {
                if line[i..].starts_with("<!--") {
                    emit(4, CodeTokenKind::Comment);
                    i += 4;
                    *state = CodeState::XmlComment;
                    continue;
                }
                let marker = bytes.get(i + 1).copied().unwrap_or(0);
                if bytes[i] == b'<'
                    && (matches!(marker, b'/' | b'?' | b'!') || marker.is_ascii_alphabetic())
                {
                    let open = if marker.is_ascii_alphabetic() { 1 } else { 2 };
                    emit(open, CodeTokenKind::Punct);
                    i += open;
                    let start = i;
                    while i < len
                        && !bytes[i].is_ascii_whitespace()
                        && !matches!(bytes[i], b'>' | b'/' | b'?' | b'"' | b'\'')
                    {
                        i += 1;
                    }
                    let name = &line[start..i];
                    if i > start {
                        emit(i - start, CodeTokenKind::Type);
                    }
                    let raw = if open != 1 {
                        None
                    } else if name.eq_ignore_ascii_case("script") {
                        Some(RawElement::Script)
                    } else if name.eq_ignore_ascii_case("style") {
                        Some(RawElement::Style)
                    } else {
                        None
                    };
                    *state = CodeState::XmlTag { raw, quote: None };
                } else {
                    let start = i;
                    i += 1;
                    while i < len && bytes[i] != b'<' {
                        i += 1;
                    }
                    emit(i - start, CodeTokenKind::Plain);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lex `code`, checking that spans cover every line, and return `(text, kind)` tokens.
    fn lex(tag: &str, code: &str) -> Vec<(String, CodeTokenKind)> {
        let lang = LangKind::from_tag(Some(tag));
        let mut state = CodeState::default();
        let mut out = Vec::new();
        for line in code.split('\n') {
            let mut pos = 0;
            scan_code_line(line, lang, &mut state, |len, kind| {
                out.push((line[pos..pos + len].to_owned(), kind));
                pos += len;
            });
            assert_eq!(pos, line.len(), "{tag}: {line:?}");
        }
        out
    }

    /// Each sample ends with the word `AFTER`, which must not be swallowed by a construct
    /// that should already have been closed.
    #[test]
    fn multiline_constructs_close_where_they_should() {
        for (tag, code) in [
            ("rust", "let s = r#\"a \" b\nc\"#;\nAFTER"),
            ("rust", "/* a /* b */\n c */\nAFTER"),
            ("rust", "let s = \"a\n\\\"b\";\nAFTER"),
            ("rust", "fn f<'a>(c: &'a str) { '\"' }\nAFTER"),
            ("rust", "let r#type = br\"\\\";\nAFTER"),
            ("py", "\"\"\"doc 'x'\n\\\"\"\" still\n\"\"\"\nAFTER"),
            ("py", "x = r'''a\nb'''\nAFTER"),
            ("js", "const t = `a\n\\` b`;\nAFTER"),
            ("js", "s.replace(/[`/\"]/g, '')\nAFTER"),
            ("js", "const a = b / c; // `\nAFTER"),
            ("go", "s := `a\\\nb`\nAFTER"),
            ("c", "int n = 1'000'000;\nAFTER"),
            ("c", "/* a /* b */\nAFTER"),
            ("cs", "var p = @\"C:\\\";\nAFTER"),
            ("cs", "var p = $@\"a\"\"b\nc\";\nAFTER"),
            ("kt", "val s = \"\"\"a\\\nb\"\"\"\nAFTER"),
            ("toml", "s = '''a\\\nb'''\nAFTER"),
            ("yaml", "msg: it's fine\nAFTER"),
            ("sh", "cat <<'EOF'\ndon't \"\nEOF\nAFTER"),
            ("sh", "echo $((1<<n)) ${#x} don\\'t\nAFTER"),
            ("sh", "x='a\nb'\nAFTER"),
            ("ps1", "<# a\n' #>\nAFTER"),
            ("ps1", "$x = @\"\na \" b '\n\"@\nAFTER"),
            ("ps1", "$x = \"a`\"b\"\nAFTER"),
            ("bat", "rem it's \"\necho don't\nAFTER"),
            ("ini", "; it's\nk = it's\nAFTER"),
            ("sql", "select 'a\nit''s' -- '\nAFTER"),
            ("css", "a { background: url(http://x) } AFTER"),
            ("html", "<a\n href=\"x\ny\">t</a>\nAFTER"),
            ("html", "<script>\nif (a<b && c) '\n</script>\nAFTER"),
            ("html", "<!-- a\n> -->\na < b\nAFTER"),
        ] {
            let tokens = lex(tag, code);
            let (text, kind) = tokens.last().unwrap();
            assert!(
                text.ends_with("AFTER")
                    && matches!(kind, CodeTokenKind::Plain | CodeTokenKind::Type),
                "{tag}: {code:?} -> {tokens:?}"
            );
        }
    }

    #[test]
    fn multiline_bodies_keep_their_kind() {
        for (tag, code, body, kind) in [
            ("py", "\"\"\"a\nif x\n\"\"\"", "if x", CodeTokenKind::String),
            ("js", "`a\nif x\n`", "if x", CodeTokenKind::String),
            ("rust", "/*\nif x\n*/", "if x", CodeTokenKind::Comment),
            ("sh", "cat <<-EOF > f\nif x\n\tEOF", "if x", CodeTokenKind::String),
            ("bat", "@REM if x", "REM if x", CodeTokenKind::Comment),
            ("html", "<a\ntitle\n>", "title", CodeTokenKind::Number),
        ] {
            let tokens = lex(tag, code);
            assert!(tokens.contains(&(body.to_owned(), kind)), "{tag}: {tokens:?}");
        }
    }

    #[test]
    fn odd_input_never_panics_and_is_fully_covered() {
        let pieces = [
            "\\", "'", "\"", "`", "é", "🚀", "/", "/*", "*/", "#", "<", "<!--", "-->", "<#", "@\"",
            "@'", "r#\"", "\"\"\"", "'''", "<<E", "</script", "<script", ">", "=", "1", "x", " ", "\n", "$@\"",
            "::", "rem", "--", "{",
        ];
        let tags = [
            "rust", "js", "py", "go", "c", "cs", "java", "kt", "swift", "json", "html", "sql",
            "sh", "ps1", "bat", "yaml", "toml", "ini", "css", "scss",
        ];
        let mut seed = 1u32;
        for tag in tags {
            for _ in 0..400 {
                let mut code = String::new();
                for _ in 0..12 {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    code.push_str(pieces[(seed >> 16) as usize % pieces.len()]);
                }
                lex(tag, &code);
            }
        }
    }
}
