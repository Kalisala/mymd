use std::sync::Arc;

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontFamily, FontId, Pos2, Sense, Shape, Stroke, Vec2, pos2, vec2};

use crate::model::{ThemeMode, ThemePalette};

/// Returns true for fenced code block languages that should render as display math.
pub fn is_math_lang(lang: Option<&str>) -> bool {
    lang.is_some_and(|l| {
        l.eq_ignore_ascii_case("math")
            || l.eq_ignore_ascii_case("latex")
            || l.eq_ignore_ascii_case("tex")
            || l.eq_ignore_ascii_case("katex")
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MathFontStyle {
    Normal,
    Roman,
    Bold,
    Italic,
    Sans,
    Mono,
    Blackboard,
    Calligraphic,
    Fraktur,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MathAtomKind {
    Ordinary,
    Operator,
    Relation,
    Open,
    Close,
    Punct,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccentKind {
    Hat,
    WideHat,
    Bar,
    Overline,
    Underline,
    Vec,
    OverRightArrow,
    OverLeftArrow,
    Tilde,
    WideTilde,
    Dot,
    DDot,
    Check,
    Breve,
    Overbrace,
    Underbrace,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelimKind {
    None,
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Pipe,
    DoublePipe,
    LAngle,
    RAngle,
    LFloor,
    RFloor,
    LCeil,
    RCeil,
    Slash,
    Backslash,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatrixAlign {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitsMode {
    Auto,
    Limits,
    NoLimits,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MathNode {
    /// A single character or symbol (variable, digit, Greek letter, operator, relation).
    Symbol {
        text: String,
        kind: MathAtomKind,
        italic_if_normal: bool,
    },
    /// Upright text run (e.g., `\text{if }`, `\sin`, `\cos`).
    Text {
        text: String,
        kind: MathAtomKind,
    },
    /// Horizontal sequence grouped together.
    Row(Vec<MathNode>),
    /// Fraction `\frac{num}{den}` or binomial `\binom{n}{k}` (`bar = false`).
    Frac {
        num: Vec<MathNode>,
        den: Vec<MathNode>,
        has_bar: bool,
        force_display: Option<bool>,
    },
    /// Radical `\sqrt[index]{body}`.
    Sqrt {
        index: Option<Vec<MathNode>>,
        body: Vec<MathNode>,
    },
    /// Script attachment: base with optional subscript and/or superscript.
    Scripts {
        base: Box<MathNode>,
        sub: Option<Vec<MathNode>>,
        sup: Option<Vec<MathNode>>,
        limits: LimitsMode,
    },
    /// Big operator (`\sum`, `\prod`, `\int`, `\lim`, etc.) that scales up in display mode.
    BigOp {
        symbol: String,
        is_text_op: bool,
        default_limits_above_below: bool,
    },
    /// Accent or over/under decoration.
    Accent {
        kind: AccentKind,
        body: Vec<MathNode>,
    },
    /// Stacked overset / underset (`\overset{top}{base}`, `\underset{bot}{base}`).
    Stack {
        base: Vec<MathNode>,
        over: Option<Vec<MathNode>>,
        under: Option<Vec<MathNode>>,
    },
    /// Delimited group (`\left ... \right`, `\binom`, matrices, cases).
    Delimited {
        left: DelimKind,
        right: DelimKind,
        body: Vec<MathNode>,
    },
    /// Multi-row, multi-column alignment / matrix / cases environment.
    Matrix {
        rows: Vec<Vec<Vec<MathNode>>>,
        col_aligns: Vec<MatrixAlign>,
        left: DelimKind,
        right: DelimKind,
        row_gap_em: f32,
        col_gap_em: f32,
        small: bool,
    },
    /// Explicit horizontal space in em units (may be negative for `\!`).
    Space(f32),
    /// Invisible phantom box matching the width/height of `body`.
    Phantom(Vec<MathNode>),
    /// Font style override (`\mathbf`, `\mathbb`, `\mathcal`, etc.).
    Styled {
        style: MathFontStyle,
        body: Vec<MathNode>,
    },
    /// Color override (`\color{red}{...}` / `\textcolor{blue}{...}`).
    Colored {
        color: Color32,
        body: Vec<MathNode>,
    },
}

// ---------------------------------------------------------------------------
// Lexer & Recursive-Descent LaTeX Parser
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Command(String),
    LBrace,
    RBrace,
    Caret,
    Underscore,
    Ampersand,
    Tilde,
    Whitespace,
    Char(char),
}

fn tokenize(input: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        match ch {
            '%' => {
                // LaTeX line comment runs until newline.
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            '\\' => {
                i += 1;
                if i >= chars.len() {
                    break;
                }
                let next = chars[i];
                if next.is_ascii_alphabetic() {
                    let start = i;
                    while i < chars.len() && chars[i].is_ascii_alphabetic() {
                        i += 1;
                    }
                    // Allow optional trailing `*` on commands like `\operatorname*`
                    let mut name: String = chars[start..i].iter().collect();
                    if i < chars.len() && chars[i] == '*' && name == "operatorname" {
                        name.push('*');
                        i += 1;
                    }
                    tokens.push(Token::Command(name));
                } else {
                    let mut sym = String::with_capacity(1);
                    sym.push(next);
                    i += 1;
                    tokens.push(Token::Command(sym));
                }
            }
            '{' => {
                tokens.push(Token::LBrace);
                i += 1;
            }
            '}' => {
                tokens.push(Token::RBrace);
                i += 1;
            }
            '^' => {
                tokens.push(Token::Caret);
                i += 1;
            }
            '_' => {
                tokens.push(Token::Underscore);
                i += 1;
            }
            '&' => {
                tokens.push(Token::Ampersand);
                i += 1;
            }
            '~' => {
                tokens.push(Token::Tilde);
                i += 1;
            }
            c if c.is_whitespace() => {
                while i < chars.len() && chars[i].is_whitespace() {
                    i += 1;
                }
                tokens.push(Token::Whitespace);
            }
            other => {
                tokens.push(Token::Char(other));
                i += 1;
            }
        }
    }

    tokens
}

pub fn parse_math(input: &str) -> Vec<MathNode> {
    let tokens = tokenize(input);
    let mut parser = MathParser {
        tokens: &tokens,
        pos: 0,
    };
    parser.parse_sequence(&[])
}

struct MathParser<'a> {
    tokens: &'a [Token],
    pos: usize,
}

impl<'a> MathParser<'a> {
    fn peek(&self) -> Option<&'a Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<&'a Token> {
        let tok = self.tokens.get(self.pos)?;
        self.pos += 1;
        Some(tok)
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(Token::Whitespace)) {
            self.pos += 1;
        }
    }

    fn at_stop(&self, stops: &[&str]) -> bool {
        match self.peek() {
            None => true,
            Some(Token::RBrace) => stops.contains(&"}"),
            Some(Token::Ampersand) => stops.contains(&"&"),
            Some(Token::Command(cmd)) => stops.contains(&cmd.as_str()),
            _ => false,
        }
    }

    fn parse_sequence(&mut self, stops: &[&str]) -> Vec<MathNode> {
        let mut nodes: Vec<MathNode> = Vec::new();

        while !self.at_stop(stops) {
            self.skip_ws();
            if self.at_stop(stops) {
                break;
            }

            // Handle infix TeX commands: `\over`, `\choose`, `\atop`
            if let Some(Token::Command(cmd)) = self.peek()
                && matches!(cmd.as_str(), "over" | "choose" | "atop")
            {
                let infix = cmd.clone();
                self.pos += 1;
                let num = std::mem::take(&mut nodes);
                let den = self.parse_sequence(stops);
                match infix.as_str() {
                    "over" => nodes.push(MathNode::Frac {
                        num,
                        den,
                        has_bar: true,
                        force_display: None,
                    }),
                    "choose" => nodes.push(MathNode::Delimited {
                        left: DelimKind::LParen,
                        right: DelimKind::RParen,
                        body: vec![MathNode::Frac {
                            num,
                            den,
                            has_bar: false,
                            force_display: None,
                        }],
                    }),
                    _ => nodes.push(MathNode::Frac {
                        num,
                        den,
                        has_bar: false,
                        force_display: None,
                    }),
                }
                break;
            }

            if let Some(node) = self.parse_atom_with_scripts() {
                nodes.push(node);
            }
        }

        nodes
    }

    fn parse_atom_with_scripts(&mut self) -> Option<MathNode> {
        let mut base = self.parse_atom()?;
        let mut sub: Option<Vec<MathNode>> = None;
        let mut sup: Option<Vec<MathNode>> = None;
        let mut limits = LimitsMode::Auto;
        let mut prime_count = 0usize;

        loop {
            let saved = self.pos;
            self.skip_ws();
            match self.peek() {
                Some(Token::Command(cmd)) if cmd == "limits" => {
                    limits = LimitsMode::Limits;
                    self.pos += 1;
                }
                Some(Token::Command(cmd)) if cmd == "nolimits" => {
                    limits = LimitsMode::NoLimits;
                    self.pos += 1;
                }
                Some(Token::Char('\'')) => {
                    prime_count += 1;
                    self.pos += 1;
                }
                Some(Token::Caret) => {
                    self.pos += 1;
                    let arg = self.parse_required_arg();
                    match &mut sup {
                        Some(existing) => existing.extend(arg),
                        None => sup = Some(arg),
                    }
                }
                Some(Token::Underscore) => {
                    self.pos += 1;
                    let arg = self.parse_required_arg();
                    match &mut sub {
                        Some(existing) => existing.extend(arg),
                        None => sub = Some(arg),
                    }
                }
                _ => {
                    self.pos = saved;
                    break;
                }
            }
        }

        if prime_count > 0 {
            let primes: String = std::iter::repeat_n('′', prime_count).collect();
            let prime_node = MathNode::Symbol {
                text: primes,
                kind: MathAtomKind::Ordinary,
                italic_if_normal: false,
            };
            match &mut sup {
                Some(existing) => existing.insert(0, prime_node),
                None => sup = Some(vec![prime_node]),
            }
        }

        if sub.is_some() || sup.is_some() {
            base = MathNode::Scripts {
                base: Box::new(base),
                sub,
                sup,
                limits,
            };
        }
        Some(base)
    }

    fn parse_required_arg(&mut self) -> Vec<MathNode> {
        self.skip_ws();
        match self.peek() {
            Some(Token::LBrace) => {
                self.pos += 1;
                let inner = self.parse_sequence(&["}"]);
                if matches!(self.peek(), Some(Token::RBrace)) {
                    self.pos += 1;
                }
                inner
            }
            Some(_) => self.parse_atom().into_iter().collect(),
            None => Vec::new(),
        }
    }

    fn parse_optional_bracket_arg(&mut self) -> Option<Vec<MathNode>> {
        let saved = self.pos;
        self.skip_ws();
        if !matches!(self.peek(), Some(Token::Char('['))) {
            self.pos = saved;
            return None;
        }
        self.pos += 1;
        let mut nodes = Vec::new();
        while let Some(tok) = self.peek() {
            if matches!(tok, Token::Char(']')) {
                self.pos += 1;
                return Some(nodes);
            }
            if matches!(tok, Token::RBrace) {
                break;
            }
            self.skip_ws();
            if matches!(self.peek(), Some(Token::Char(']'))) {
                self.pos += 1;
                return Some(nodes);
            }
            if let Some(n) = self.parse_atom_with_scripts() {
                nodes.push(n);
            } else {
                break;
            }
        }
        Some(nodes)
    }

    fn parse_raw_braced_text(&mut self) -> String {
        self.skip_ws();
        if !matches!(self.peek(), Some(Token::LBrace)) {
            return match self.next() {
                Some(Token::Char(c)) => c.to_string(),
                Some(Token::Command(cmd)) => cmd.clone(),
                _ => String::new(),
            };
        }
        self.pos += 1;
        let mut depth = 1usize;
        let mut out = String::new();
        while let Some(tok) = self.next() {
            match tok {
                Token::LBrace => {
                    depth += 1;
                    out.push('{');
                }
                Token::RBrace => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                    out.push('}');
                }
                Token::Whitespace => out.push(' '),
                Token::Tilde => out.push('\u{00A0}'),
                Token::Ampersand => out.push('&'),
                Token::Caret => out.push('^'),
                Token::Underscore => out.push('_'),
                Token::Char(c) => out.push(*c),
                Token::Command(cmd) => match cmd.as_str() {
                    "%" | "$" | "&" | "#" | "_" | "{" | "}" => out.push_str(cmd),
                    " " => out.push(' '),
                    _ => {
                        if let Some((sym, _)) = lookup_symbol(cmd) {
                            out.push_str(sym);
                        } else {
                            out.push_str(cmd);
                        }
                    }
                },
            }
        }
        out
    }

    fn parse_delimiter(&mut self) -> DelimKind {
        self.skip_ws();
        match self.peek() {
            Some(Token::Char('.')) => {
                self.pos += 1;
                DelimKind::None
            }
            Some(Token::Char('(')) => {
                self.pos += 1;
                DelimKind::LParen
            }
            Some(Token::Char(')')) => {
                self.pos += 1;
                DelimKind::RParen
            }
            Some(Token::Char('[')) => {
                self.pos += 1;
                DelimKind::LBracket
            }
            Some(Token::Char(']')) => {
                self.pos += 1;
                DelimKind::RBracket
            }
            Some(Token::Char('|')) => {
                self.pos += 1;
                DelimKind::Pipe
            }
            Some(Token::Char('/')) => {
                self.pos += 1;
                DelimKind::Slash
            }
            Some(Token::Command(cmd)) => {
                let d = match cmd.as_str() {
                    "{" | "lbrace" => DelimKind::LBrace,
                    "}" | "rbrace" => DelimKind::RBrace,
                    "|" | "Vert" | "lVert" | "rVert" => DelimKind::DoublePipe,
                    "vert" | "lvert" | "rvert" | "mid" => DelimKind::Pipe,
                    "langle" => DelimKind::LAngle,
                    "rangle" => DelimKind::RAngle,
                    "lfloor" => DelimKind::LFloor,
                    "rfloor" => DelimKind::RFloor,
                    "lceil" => DelimKind::LCeil,
                    "rceil" => DelimKind::RCeil,
                    "backslash" => DelimKind::Backslash,
                    _ => return DelimKind::None,
                };
                self.pos += 1;
                d
            }
            _ => DelimKind::None,
        }
    }

    fn parse_atom(&mut self) -> Option<MathNode> {
        self.skip_ws();
        let tok = self.next()?.clone();
        match tok {
            Token::LBrace => {
                let inner = self.parse_sequence(&["}"]);
                if matches!(self.peek(), Some(Token::RBrace)) {
                    self.pos += 1;
                }
                Some(MathNode::Row(inner))
            }
            Token::RBrace | Token::Ampersand => None,
            Token::Whitespace => None,
            Token::Tilde => Some(MathNode::Space(0.30)),
            Token::Caret => {
                let arg = self.parse_required_arg();
                Some(MathNode::Scripts {
                    base: Box::new(MathNode::Row(Vec::new())),
                    sub: None,
                    sup: Some(arg),
                    limits: LimitsMode::NoLimits,
                })
            }
            Token::Underscore => {
                let arg = self.parse_required_arg();
                Some(MathNode::Scripts {
                    base: Box::new(MathNode::Row(Vec::new())),
                    sub: Some(arg),
                    sup: None,
                    limits: LimitsMode::NoLimits,
                })
            }
            Token::Char(ch) => Some(char_to_math_node(ch)),
            Token::Command(cmd) => self.parse_command(&cmd),
        }
    }

    fn parse_command(&mut self, cmd: &str) -> Option<MathNode> {
        match cmd {
            // Fractions & binomials
            "frac" | "cfrac" => {
                let num = self.parse_required_arg();
                let den = self.parse_required_arg();
                Some(MathNode::Frac {
                    num,
                    den,
                    has_bar: true,
                    force_display: None,
                })
            }
            "dfrac" => {
                let num = self.parse_required_arg();
                let den = self.parse_required_arg();
                Some(MathNode::Frac {
                    num,
                    den,
                    has_bar: true,
                    force_display: Some(true),
                })
            }
            "tfrac" => {
                let num = self.parse_required_arg();
                let den = self.parse_required_arg();
                Some(MathNode::Frac {
                    num,
                    den,
                    has_bar: true,
                    force_display: Some(false),
                })
            }
            "binom" | "dbinom" | "tbinom" => {
                let num = self.parse_required_arg();
                let den = self.parse_required_arg();
                let force_display = match cmd {
                    "dbinom" => Some(true),
                    "tbinom" => Some(false),
                    _ => None,
                };
                Some(MathNode::Delimited {
                    left: DelimKind::LParen,
                    right: DelimKind::RParen,
                    body: vec![MathNode::Frac {
                        num,
                        den,
                        has_bar: false,
                        force_display,
                    }],
                })
            }

            // Roots
            "sqrt" => {
                let index = self.parse_optional_bracket_arg();
                let body = self.parse_required_arg();
                Some(MathNode::Sqrt { index, body })
            }

            // Stretchy delimiters
            "left" => {
                let left = self.parse_delimiter();
                let body = self.parse_sequence(&["right", "}"]);
                let right = if matches!(self.peek(), Some(Token::Command(c)) if c == "right") {
                    self.pos += 1;
                    self.parse_delimiter()
                } else {
                    DelimKind::None
                };
                Some(MathNode::Delimited { left, right, body })
            }
            "right" => None,
            // Manual delimiter sizing prefixes: parse the following delimiter directly
            "big" | "Big" | "bigg" | "Bigg" | "bigl" | "Bigl" | "biggl" | "Biggl" | "bigr"
            | "Bigr" | "biggr" | "Biggr" | "bigm" | "Bigm" | "biggm" | "Biggm" => {
                let d = self.parse_delimiter();
                let sym = delim_to_text(d);
                if sym.is_empty() {
                    None
                } else {
                    Some(MathNode::Symbol {
                        text: sym.to_owned(),
                        kind: MathAtomKind::Ordinary,
                        italic_if_normal: false,
                    })
                }
            }

            // Environments (`\begin{...} ... \end{...}`)
            "begin" => {
                let env = self.parse_raw_braced_text();
                Some(self.parse_environment(env.trim()))
            }
            "end" => {
                let _ = self.parse_raw_braced_text();
                None
            }

            // Text & operator names
            "text" | "textrm" | "mbox" | "hbox" => {
                let raw = self.parse_raw_braced_text();
                Some(MathNode::Text {
                    text: raw,
                    kind: MathAtomKind::Ordinary,
                })
            }
            "textbf" => {
                let raw = self.parse_raw_braced_text();
                Some(MathNode::Styled {
                    style: MathFontStyle::Bold,
                    body: vec![MathNode::Text {
                        text: raw,
                        kind: MathAtomKind::Ordinary,
                    }],
                })
            }
            "textit" => {
                let raw = self.parse_raw_braced_text();
                Some(MathNode::Styled {
                    style: MathFontStyle::Italic,
                    body: vec![MathNode::Text {
                        text: raw,
                        kind: MathAtomKind::Ordinary,
                    }],
                })
            }
            "operatorname" | "operatorname*" => {
                let raw = self.parse_raw_braced_text();
                if cmd.ends_with('*') {
                    Some(MathNode::BigOp {
                        symbol: raw,
                        is_text_op: true,
                        default_limits_above_below: true,
                    })
                } else {
                    Some(MathNode::Text {
                        text: raw,
                        kind: MathAtomKind::Operator,
                    })
                }
            }
            "pmod" => {
                let arg = self.parse_required_arg();
                let mut row = vec![
                    MathNode::Space(0.5),
                    MathNode::Symbol {
                        text: "(".to_owned(),
                        kind: MathAtomKind::Open,
                        italic_if_normal: false,
                    },
                    MathNode::Text {
                        text: "mod".to_owned(),
                        kind: MathAtomKind::Ordinary,
                    },
                    MathNode::Space(0.28),
                ];
                row.extend(arg);
                row.push(MathNode::Symbol {
                    text: ")".to_owned(),
                    kind: MathAtomKind::Close,
                    italic_if_normal: false,
                });
                Some(MathNode::Row(row))
            }

            // Font styles
            "mathrm" | "rm" => Some(MathNode::Styled {
                style: MathFontStyle::Roman,
                body: self.parse_required_arg(),
            }),
            "mathbf" | "bf" | "boldsymbol" | "bm" | "pmb" => Some(MathNode::Styled {
                style: MathFontStyle::Bold,
                body: self.parse_required_arg(),
            }),
            "mathit" | "it" => Some(MathNode::Styled {
                style: MathFontStyle::Italic,
                body: self.parse_required_arg(),
            }),
            "mathsf" => Some(MathNode::Styled {
                style: MathFontStyle::Sans,
                body: self.parse_required_arg(),
            }),
            "mathtt" | "texttt" => Some(MathNode::Styled {
                style: MathFontStyle::Mono,
                body: self.parse_required_arg(),
            }),
            "mathbb" => Some(MathNode::Styled {
                style: MathFontStyle::Blackboard,
                body: self.parse_required_arg(),
            }),
            "mathcal" | "mathscr" => Some(MathNode::Styled {
                style: MathFontStyle::Calligraphic,
                body: self.parse_required_arg(),
            }),
            "mathfrak" => Some(MathNode::Styled {
                style: MathFontStyle::Fraktur,
                body: self.parse_required_arg(),
            }),

            // Colors
            "textcolor" | "color" => {
                let color_name = self.parse_raw_braced_text();
                let body = self.parse_required_arg();
                if let Some(color) = parse_named_color(&color_name) {
                    Some(MathNode::Colored { color, body })
                } else {
                    Some(MathNode::Row(body))
                }
            }

            // Accents & decorations
            "hat" => Some(MathNode::Accent {
                kind: AccentKind::Hat,
                body: self.parse_required_arg(),
            }),
            "widehat" => Some(MathNode::Accent {
                kind: AccentKind::WideHat,
                body: self.parse_required_arg(),
            }),
            "bar" => Some(MathNode::Accent {
                kind: AccentKind::Bar,
                body: self.parse_required_arg(),
            }),
            "overline" => Some(MathNode::Accent {
                kind: AccentKind::Overline,
                body: self.parse_required_arg(),
            }),
            "underline" => Some(MathNode::Accent {
                kind: AccentKind::Underline,
                body: self.parse_required_arg(),
            }),
            "vec" => Some(MathNode::Accent {
                kind: AccentKind::Vec,
                body: self.parse_required_arg(),
            }),
            "overrightarrow" => Some(MathNode::Accent {
                kind: AccentKind::OverRightArrow,
                body: self.parse_required_arg(),
            }),
            "overleftarrow" => Some(MathNode::Accent {
                kind: AccentKind::OverLeftArrow,
                body: self.parse_required_arg(),
            }),
            "tilde" => Some(MathNode::Accent {
                kind: AccentKind::Tilde,
                body: self.parse_required_arg(),
            }),
            "widetilde" => Some(MathNode::Accent {
                kind: AccentKind::WideTilde,
                body: self.parse_required_arg(),
            }),
            "dot" => Some(MathNode::Accent {
                kind: AccentKind::Dot,
                body: self.parse_required_arg(),
            }),
            "ddot" => Some(MathNode::Accent {
                kind: AccentKind::DDot,
                body: self.parse_required_arg(),
            }),
            "check" => Some(MathNode::Accent {
                kind: AccentKind::Check,
                body: self.parse_required_arg(),
            }),
            "breve" => Some(MathNode::Accent {
                kind: AccentKind::Breve,
                body: self.parse_required_arg(),
            }),
            "overbrace" => Some(MathNode::Accent {
                kind: AccentKind::Overbrace,
                body: self.parse_required_arg(),
            }),
            "underbrace" => Some(MathNode::Accent {
                kind: AccentKind::Underbrace,
                body: self.parse_required_arg(),
            }),
            "cancel" => Some(MathNode::Accent {
                kind: AccentKind::Cancel,
                body: self.parse_required_arg(),
            }),
            "overset" | "stackrel" => {
                let over = self.parse_required_arg();
                let base = self.parse_required_arg();
                Some(MathNode::Stack {
                    base,
                    over: Some(over),
                    under: None,
                })
            }
            "underset" => {
                let under = self.parse_required_arg();
                let base = self.parse_required_arg();
                Some(MathNode::Stack {
                    base,
                    over: None,
                    under: Some(under),
                })
            }
            "boxed" => {
                let body = self.parse_required_arg();
                Some(MathNode::Delimited {
                    left: DelimKind::LBracket,
                    right: DelimKind::RBracket,
                    body,
                })
            }

            // Spacing & phantoms
            "," | "thinspace" => Some(MathNode::Space(0.17)),
            ":" | ">" | "medspace" => Some(MathNode::Space(0.22)),
            ";" | "thickspace" => Some(MathNode::Space(0.28)),
            "!" | "negthinspace" => Some(MathNode::Space(-0.14)),
            " " => Some(MathNode::Space(0.32)),
            "enspace" => Some(MathNode::Space(0.50)),
            "quad" => Some(MathNode::Space(1.0)),
            "qquad" => Some(MathNode::Space(2.0)),
            "phantom" => Some(MathNode::Phantom(self.parse_required_arg())),
            "hspace" => {
                let _ = self.parse_raw_braced_text();
                Some(MathNode::Space(0.6))
            }
            "displaystyle" | "textstyle" | "scriptstyle" | "scriptscriptstyle" | "notag"
            | "nonumber" | "cr" => None,
            "\\" => Some(MathNode::Space(0.6)),
            "tag" => {
                let t = self.parse_raw_braced_text();
                Some(MathNode::Row(vec![
                    MathNode::Space(1.2),
                    MathNode::Text {
                        text: format!("({t})"),
                        kind: MathAtomKind::Ordinary,
                    },
                ]))
            }

            // Big operators
            "sum" => Some(MathNode::BigOp {
                symbol: "∑".to_owned(),
                is_text_op: false,
                default_limits_above_below: true,
            }),
            "prod" => Some(MathNode::BigOp {
                symbol: "∏".to_owned(),
                is_text_op: false,
                default_limits_above_below: true,
            }),
            "coprod" => Some(MathNode::BigOp {
                symbol: "∐".to_owned(),
                is_text_op: false,
                default_limits_above_below: true,
            }),
            "int" => Some(MathNode::BigOp {
                symbol: "∫".to_owned(),
                is_text_op: false,
                default_limits_above_below: false,
            }),
            "iint" => Some(MathNode::BigOp {
                symbol: "∬".to_owned(),
                is_text_op: false,
                default_limits_above_below: false,
            }),
            "iiint" => Some(MathNode::BigOp {
                symbol: "∭".to_owned(),
                is_text_op: false,
                default_limits_above_below: false,
            }),
            "oint" => Some(MathNode::BigOp {
                symbol: "∮".to_owned(),
                is_text_op: false,
                default_limits_above_below: false,
            }),
            "bigcup" => Some(MathNode::BigOp {
                symbol: "⋃".to_owned(),
                is_text_op: false,
                default_limits_above_below: true,
            }),
            "bigcap" => Some(MathNode::BigOp {
                symbol: "⋂".to_owned(),
                is_text_op: false,
                default_limits_above_below: true,
            }),
            "bigoplus" => Some(MathNode::BigOp {
                symbol: "⨁".to_owned(),
                is_text_op: false,
                default_limits_above_below: true,
            }),
            "bigotimes" => Some(MathNode::BigOp {
                symbol: "⨂".to_owned(),
                is_text_op: false,
                default_limits_above_below: true,
            }),
            "bigvee" => Some(MathNode::BigOp {
                symbol: "⋁".to_owned(),
                is_text_op: false,
                default_limits_above_below: true,
            }),
            "bigwedge" => Some(MathNode::BigOp {
                symbol: "⋀".to_owned(),
                is_text_op: false,
                default_limits_above_below: true,
            }),
            "bigsqcup" => Some(MathNode::BigOp {
                symbol: "⨆".to_owned(),
                is_text_op: false,
                default_limits_above_below: true,
            }),
            "lim" | "limsup" | "liminf" | "sup" | "inf" | "max" | "min" | "argmax" | "argmin"
            | "det" | "gcd" | "Pr" => {
                let display_name = match cmd {
                    "limsup" => "lim sup",
                    "liminf" => "lim inf",
                    "argmax" => "arg max",
                    "argmin" => "arg min",
                    other => other,
                };
                Some(MathNode::BigOp {
                    symbol: display_name.to_owned(),
                    is_text_op: true,
                    default_limits_above_below: true,
                })
            }

            // Standard upright math functions
            "sin" | "cos" | "tan" | "cot" | "sec" | "csc" | "arcsin" | "arccos" | "arctan"
            | "sinh" | "cosh" | "tanh" | "coth" | "ln" | "log" | "exp" | "deg" | "dim" | "hom"
            | "ker" | "arg" | "mod" | "bmod" | "sgn" | "rank" | "tr" => Some(MathNode::Text {
                text: if cmd == "bmod" {
                    "mod".to_owned()
                } else {
                    cmd.to_owned()
                },
                kind: MathAtomKind::Operator,
            }),

            // Negation prefix (`\not =`, `\not\in`)
            "not" => {
                self.skip_ws();
                if let Some(Token::Char('=')) = self.peek() {
                    self.pos += 1;
                    return Some(MathNode::Symbol {
                        text: "≠".to_owned(),
                        kind: MathAtomKind::Relation,
                        italic_if_normal: false,
                    });
                }
                if let Some(Token::Command(next_cmd)) = self.peek() {
                    let negated = match next_cmd.as_str() {
                        "in" => Some("∉"),
                        "subset" => Some("⊄"),
                        "subseteq" => Some("⊈"),
                        "equiv" => Some("≢"),
                        "sim" => Some("≁"),
                        "approx" => Some("≉"),
                        "le" | "leq" => Some("≰"),
                        "ge" | "geq" => Some("≱"),
                        _ => None,
                    };
                    if let Some(sym) = negated {
                        self.pos += 1;
                        return Some(MathNode::Symbol {
                            text: sym.to_owned(),
                            kind: MathAtomKind::Relation,
                            italic_if_normal: false,
                        });
                    }
                }
                Some(MathNode::Symbol {
                    text: "¬".to_owned(),
                    kind: MathAtomKind::Ordinary,
                    italic_if_normal: false,
                })
            }

            // Symbol table lookup
            _ => {
                if let Some((sym, kind)) = lookup_symbol(cmd) {
                    Some(MathNode::Symbol {
                        text: sym.to_owned(),
                        kind,
                        italic_if_normal: false,
                    })
                } else {
                    // Graceful fallback: render unknown command name upright without crashing.
                    Some(MathNode::Text {
                        text: cmd.to_owned(),
                        kind: MathAtomKind::Ordinary,
                    })
                }
            }
        }
    }

    fn parse_environment(&mut self, env: &str) -> MathNode {
        // Optional column alignment spec for `\begin{array}{lcc}`
        let mut explicit_aligns: Vec<MatrixAlign> = Vec::new();
        if env == "array" {
            let spec = self.parse_raw_braced_text();
            for ch in spec.chars() {
                match ch {
                    'l' => explicit_aligns.push(MatrixAlign::Left),
                    'c' => explicit_aligns.push(MatrixAlign::Center),
                    'r' => explicit_aligns.push(MatrixAlign::Right),
                    _ => {}
                }
            }
        }

        let mut rows: Vec<Vec<Vec<MathNode>>> = Vec::new();
        let mut current_row: Vec<Vec<MathNode>> = Vec::new();

        loop {
            let cell = self.parse_sequence(&["&", "\\", "cr", "end"]);
            current_row.push(cell);

            match self.peek() {
                Some(Token::Ampersand) => {
                    self.pos += 1;
                }
                Some(Token::Command(c)) if c == "\\" || c == "cr" => {
                    self.pos += 1;
                    // Consume optional spacing `[4pt]` after `\\`
                    let _ = self.parse_optional_bracket_arg();
                    rows.push(std::mem::take(&mut current_row));
                    // Handle trailing `\\` right before `\end{...}`
                    self.skip_ws();
                    if matches!(self.peek(), Some(Token::Command(c)) if c == "end") {
                        break;
                    }
                }
                Some(Token::Command(c)) if c == "end" => {
                    self.pos += 1;
                    let _ = self.parse_raw_braced_text();
                    rows.push(current_row);
                    break;
                }
                _ => {
                    rows.push(current_row);
                    break;
                }
            }
        }

        // Trim empty trailing row if someone wrote `\\ \end{...}`
        if rows.len() > 1
            && rows
                .last()
                .is_some_and(|r| r.len() == 1 && r[0].is_empty())
        {
            rows.pop();
        }

        let max_cols = rows.iter().map(Vec::len).max().unwrap_or(1);
        let (left, right, default_aligns, row_gap_em, col_gap_em, small) = match env {
            "pmatrix" => (
                DelimKind::LParen,
                DelimKind::RParen,
                vec![MatrixAlign::Center; max_cols],
                0.35,
                0.85,
                false,
            ),
            "bmatrix" => (
                DelimKind::LBracket,
                DelimKind::RBracket,
                vec![MatrixAlign::Center; max_cols],
                0.35,
                0.85,
                false,
            ),
            "Bmatrix" => (
                DelimKind::LBrace,
                DelimKind::RBrace,
                vec![MatrixAlign::Center; max_cols],
                0.35,
                0.85,
                false,
            ),
            "vmatrix" => (
                DelimKind::Pipe,
                DelimKind::Pipe,
                vec![MatrixAlign::Center; max_cols],
                0.35,
                0.85,
                false,
            ),
            "Vmatrix" => (
                DelimKind::DoublePipe,
                DelimKind::DoublePipe,
                vec![MatrixAlign::Center; max_cols],
                0.35,
                0.85,
                false,
            ),
            "smallmatrix" => (
                DelimKind::None,
                DelimKind::None,
                vec![MatrixAlign::Center; max_cols],
                0.22,
                0.50,
                true,
            ),
            "cases" | "dcases" | "rcases" => (
                if env == "rcases" {
                    DelimKind::None
                } else {
                    DelimKind::LBrace
                },
                if env == "rcases" {
                    DelimKind::RBrace
                } else {
                    DelimKind::None
                },
                vec![MatrixAlign::Left; max_cols],
                0.42,
                1.10,
                false,
            ),
            "aligned" | "align" | "align*" | "split" | "eqnarray" | "eqnarray*" => {
                let aligns = (0..max_cols)
                    .map(|c| {
                        if c % 2 == 0 {
                            MatrixAlign::Right
                        } else {
                            MatrixAlign::Left
                        }
                    })
                    .collect();
                (DelimKind::None, DelimKind::None, aligns, 0.42, 0.25, false)
            }
            "gathered" | "gather" | "gather*" => (
                DelimKind::None,
                DelimKind::None,
                vec![MatrixAlign::Center; max_cols],
                0.42,
                0.75,
                false,
            ),
            _ => (
                DelimKind::None,
                DelimKind::None,
                vec![MatrixAlign::Center; max_cols],
                0.35,
                0.80,
                false,
            ),
        };

        let col_aligns = if !explicit_aligns.is_empty() {
            explicit_aligns
        } else {
            default_aligns
        };

        MathNode::Matrix {
            rows,
            col_aligns,
            left,
            right,
            row_gap_em,
            col_gap_em,
            small,
        }
    }
}

fn char_to_math_node(ch: char) -> MathNode {
    match ch {
        '+' => MathNode::Symbol {
            text: "+".to_owned(),
            kind: MathAtomKind::Operator,
            italic_if_normal: false,
        },
        '-' => MathNode::Symbol {
            text: "−".to_owned(),
            kind: MathAtomKind::Operator,
            italic_if_normal: false,
        },
        '*' => MathNode::Symbol {
            text: "∗".to_owned(),
            kind: MathAtomKind::Operator,
            italic_if_normal: false,
        },
        '=' | '<' | '>' => MathNode::Symbol {
            text: ch.to_string(),
            kind: MathAtomKind::Relation,
            italic_if_normal: false,
        },
        '(' | '[' => MathNode::Symbol {
            text: ch.to_string(),
            kind: MathAtomKind::Open,
            italic_if_normal: false,
        },
        ')' | ']' => MathNode::Symbol {
            text: ch.to_string(),
            kind: MathAtomKind::Close,
            italic_if_normal: false,
        },
        ',' | ';' => MathNode::Symbol {
            text: ch.to_string(),
            kind: MathAtomKind::Punct,
            italic_if_normal: false,
        },
        c if c.is_ascii_alphabetic() => MathNode::Symbol {
            text: c.to_string(),
            kind: MathAtomKind::Ordinary,
            italic_if_normal: true,
        },
        other => MathNode::Symbol {
            text: other.to_string(),
            kind: MathAtomKind::Ordinary,
            italic_if_normal: false,
        },
    }
}

fn delim_to_text(delim: DelimKind) -> &'static str {
    match delim {
        DelimKind::None => "",
        DelimKind::LParen => "(",
        DelimKind::RParen => ")",
        DelimKind::LBracket => "[",
        DelimKind::RBracket => "]",
        DelimKind::LBrace => "{",
        DelimKind::RBrace => "}",
        DelimKind::Pipe => "|",
        DelimKind::DoublePipe => "‖",
        DelimKind::LAngle => "⟨",
        DelimKind::RAngle => "⟩",
        DelimKind::LFloor => "⌊",
        DelimKind::RFloor => "⌋",
        DelimKind::LCeil => "⌈",
        DelimKind::RCeil => "⌉",
        DelimKind::Slash => "/",
        DelimKind::Backslash => "\\",
    }
}

fn parse_named_color(name: &str) -> Option<Color32> {
    match name.trim().to_ascii_lowercase().as_str() {
        "red" => Some(Color32::from_rgb(0xe0, 0x52, 0x52)),
        "blue" => Some(Color32::from_rgb(0x4c, 0x8d, 0xf6)),
        "green" => Some(Color32::from_rgb(0x46, 0xa8, 0x67)),
        "orange" => Some(Color32::from_rgb(0xe5, 0x8a, 0x3b)),
        "purple" | "violet" => Some(Color32::from_rgb(0x9b, 0x6b, 0xd8)),
        "cyan" | "teal" => Some(Color32::from_rgb(0x2d, 0xa8, 0xb8)),
        "magenta" | "pink" => Some(Color32::from_rgb(0xd8, 0x55, 0x99)),
        "yellow" | "gold" => Some(Color32::from_rgb(0xd4, 0xa3, 0x26)),
        "gray" | "grey" => Some(Color32::from_rgb(0x88, 0x90, 0x9c)),
        s if s.starts_with('#') && s.len() == 7 => {
            let r = u8::from_str_radix(&s[1..3], 16).ok()?;
            let g = u8::from_str_radix(&s[3..5], 16).ok()?;
            let b = u8::from_str_radix(&s[5..7], 16).ok()?;
            Some(Color32::from_rgb(r, g, b))
        }
        _ => None,
    }
}

fn lookup_symbol(cmd: &str) -> Option<(&'static str, MathAtomKind)> {
    use MathAtomKind::*;
    Some(match cmd {
        // Lowercase Greek
        "alpha" => ("α", Ordinary),
        "beta" => ("β", Ordinary),
        "gamma" => ("γ", Ordinary),
        "delta" => ("δ", Ordinary),
        "epsilon" => ("ϵ", Ordinary),
        "varepsilon" => ("ε", Ordinary),
        "zeta" => ("ζ", Ordinary),
        "eta" => ("η", Ordinary),
        "theta" => ("θ", Ordinary),
        "vartheta" => ("ϑ", Ordinary),
        "iota" => ("ι", Ordinary),
        "kappa" => ("κ", Ordinary),
        "lambda" => ("λ", Ordinary),
        "mu" => ("μ", Ordinary),
        "nu" => ("ν", Ordinary),
        "xi" => ("ξ", Ordinary),
        "omicron" => ("ο", Ordinary),
        "pi" => ("π", Ordinary),
        "varpi" => ("ϖ", Ordinary),
        "rho" => ("ρ", Ordinary),
        "varrho" => ("ϱ", Ordinary),
        "sigma" => ("σ", Ordinary),
        "varsigma" => ("ς", Ordinary),
        "tau" => ("τ", Ordinary),
        "upsilon" => ("υ", Ordinary),
        "phi" => ("ϕ", Ordinary),
        "varphi" => ("φ", Ordinary),
        "chi" => ("χ", Ordinary),
        "psi" => ("ψ", Ordinary),
        "omega" => ("ω", Ordinary),

        // Uppercase Greek
        "Gamma" => ("Γ", Ordinary),
        "Delta" => ("Δ", Ordinary),
        "Theta" => ("Θ", Ordinary),
        "Lambda" => ("Λ", Ordinary),
        "Xi" => ("Ξ", Ordinary),
        "Pi" => ("Π", Ordinary),
        "Sigma" => ("Σ", Ordinary),
        "Upsilon" => ("Υ", Ordinary),
        "Phi" => ("Φ", Ordinary),
        "Psi" => ("Ψ", Ordinary),
        "Omega" => ("Ω", Ordinary),

        // Binary operators
        "pm" => ("±", Operator),
        "mp" => ("∓", Operator),
        "times" => ("×", Operator),
        "div" => ("÷", Operator),
        "cdot" | "cdotp" => ("·", Operator),
        "ast" => ("∗", Operator),
        "star" => ("⋆", Operator),
        "circ" => ("∘", Operator),
        "bullet" => ("•", Operator),
        "oplus" => ("⊕", Operator),
        "ominus" => ("⊖", Operator),
        "otimes" => ("⊗", Operator),
        "oslash" => ("⊘", Operator),
        "odot" => ("⊙", Operator),
        "cap" => ("∩", Operator),
        "cup" => ("∪", Operator),
        "uplus" => ("⊎", Operator),
        "sqcap" => ("⊓", Operator),
        "sqcup" => ("⊔", Operator),
        "setminus" | "smallsetminus" => ("∖", Operator),
        "wedge" | "land" => ("∧", Operator),
        "vee" | "lor" => ("∨", Operator),
        "wr" => ("≀", Operator),
        "diamond" => ("⋄", Operator),
        "triangleleft" => ("◁", Operator),
        "triangleright" => ("▷", Operator),
        "dagger" => ("†", Operator),
        "ddagger" => ("‡", Operator),

        // Relations
        "neq" | "ne" => ("≠", Relation),
        "approx" => ("≈", Relation),
        "equiv" => ("≡", Relation),
        "cong" => ("≅", Relation),
        "sim" => ("∼", Relation),
        "simeq" => ("≃", Relation),
        "asymp" => ("≍", Relation),
        "propto" => ("∝", Relation),
        "le" | "leq" => ("≤", Relation),
        "ge" | "geq" => ("≥", Relation),
        "leqslant" => ("⩽", Relation),
        "geqslant" => ("⩾", Relation),
        "ll" => ("≪", Relation),
        "gg" => ("≫", Relation),
        "prec" => ("≺", Relation),
        "succ" => ("≻", Relation),
        "preceq" => ("⪯", Relation),
        "succeq" => ("⪰", Relation),
        "subset" => ("⊂", Relation),
        "supset" => ("⊃", Relation),
        "subseteq" => ("⊆", Relation),
        "supseteq" => ("⊇", Relation),
        "nsubseteq" => ("⊈", Relation),
        "nsupseteq" => ("⊉", Relation),
        "subsetneq" => ("⊊", Relation),
        "supsetneq" => ("⊋", Relation),
        "in" => ("∈", Relation),
        "notin" => ("∉", Relation),
        "ni" | "owns" => ("∋", Relation),
        "perp" => ("⊥", Relation),
        "parallel" => ("∥", Relation),
        "mid" => ("∣", Relation),
        "nmid" => ("∤", Relation),
        "vdash" => ("⊢", Relation),
        "dashv" => ("⊣", Relation),
        "models" => ("⊨", Relation),
        "coloneqq" | "coloneq" => ("≔", Relation),
        "eqqcolon" | "eqcolon" => ("≕", Relation),
        "doteq" => ("≐", Relation),

        // Arrows
        "to" | "rightarrow" => ("→", Relation),
        "leftarrow" | "gets" => ("←", Relation),
        "leftrightarrow" => ("↔", Relation),
        "Rightarrow" => ("⇒", Relation),
        "Leftarrow" => ("⇐", Relation),
        "Leftrightarrow" => ("⇔", Relation),
        "implies" => ("⟹", Relation),
        "impliedby" => ("⟸", Relation),
        "iff" => ("⟺", Relation),
        "longrightarrow" => ("⟶", Relation),
        "longleftarrow" => ("⟵", Relation),
        "longleftrightarrow" => ("⟷", Relation),
        "mapsto" => ("↦", Relation),
        "longmapsto" => ("⟼", Relation),
        "uparrow" => ("↑", Relation),
        "downarrow" => ("↓", Relation),
        "updownarrow" => ("↕", Relation),
        "Uparrow" => ("⇑", Relation),
        "Downarrow" => ("⇓", Relation),
        "nearrow" => ("↗", Relation),
        "searrow" => ("↘", Relation),
        "swarrow" => ("↙", Relation),
        "nwarrow" => ("↖", Relation),
        "hookrightarrow" => ("↪", Relation),
        "hookleftarrow" => ("↩", Relation),
        "rightharpoonup" => ("⇀", Relation),
        "rightharpoondown" => ("⇁", Relation),
        "rightleftharpoons" => ("⇌", Relation),

        // Calculus, logic, sets & misc symbols
        "infty" => ("∞", Ordinary),
        "partial" => ("∂", Ordinary),
        "nabla" => ("∇", Ordinary),
        "forall" => ("∀", Ordinary),
        "exists" => ("∃", Ordinary),
        "nexists" => ("∄", Ordinary),
        "emptyset" | "varnothing" => ("∅", Ordinary),
        "neg" | "lnot" => ("¬", Ordinary),
        "top" => ("⊤", Ordinary),
        "bot" => ("⊥", Ordinary),
        "therefore" => ("∴", Relation),
        "because" => ("∵", Relation),
        "aleph" => ("ℵ", Ordinary),
        "hbar" => ("ℏ", Ordinary),
        "ell" => ("ℓ", Ordinary),
        "wp" => ("℘", Ordinary),
        "Re" => ("ℜ", Ordinary),
        "Im" => ("ℑ", Ordinary),
        "imath" => ("ı", Ordinary),
        "jmath" => ("ȷ", Ordinary),
        "angle" => ("∠", Ordinary),
        "measuredangle" => ("∡", Ordinary),
        "degree" => ("°", Ordinary),
        "prime" => ("′", Ordinary),
        "dots" | "ldots" => ("…", Ordinary),
        "cdots" => ("⋯", Ordinary),
        "vdots" => ("⋮", Ordinary),
        "ddots" => ("⋱", Ordinary),
        "checkmark" => ("✓", Ordinary),
        "Box" | "square" => ("□", Ordinary),
        "blacksquare" => ("■", Ordinary),
        "triangle" | "bigtriangleup" => ("△", Ordinary),
        "triangledown" | "bigtriangledown" => ("▽", Ordinary),
        "lozenge" => ("◊", Ordinary),
        "clubsuit" => ("♣", Ordinary),
        "diamondsuit" => ("♦", Ordinary),
        "heartsuit" => ("♥", Ordinary),
        "spadesuit" => ("♠", Ordinary),
        "sharp" => ("♯", Ordinary),
        "flat" => ("♭", Ordinary),
        "natural" => ("♮", Ordinary),
        "S" => ("§", Ordinary),
        "P" => ("¶", Ordinary),
        "colon" => (":", Punct),

        // Delimiter commands used outside \left/\right
        "{" | "lbrace" => ("{", Open),
        "}" | "rbrace" => ("}", Close),
        "|" | "Vert" | "lVert" | "rVert" => ("‖", Ordinary),
        "vert" | "lvert" | "rvert" => ("|", Ordinary),
        "langle" => ("⟨", Open),
        "rangle" => ("⟩", Close),
        "lfloor" => ("⌊", Open),
        "rfloor" => ("⌋", Close),
        "lceil" => ("⌈", Open),
        "rceil" => ("⌉", Close),
        "backslash" => ("\\", Ordinary),

        // Escaped literal punctuation
        "%" => ("%", Ordinary),
        "$" => ("$", Ordinary),
        "&" => ("&", Ordinary),
        "#" => ("#", Ordinary),
        "_" => ("_", Ordinary),

        _ => return None,
    })
}

pub(crate) fn transform_styled_text(text: &str, style: MathFontStyle) -> String {
    match style {
        MathFontStyle::Blackboard => text.chars().map(to_blackboard_bold).collect(),
        MathFontStyle::Calligraphic => text.chars().map(to_calligraphic).collect(),
        MathFontStyle::Fraktur => text.chars().map(to_fraktur).collect(),
        _ => text.to_owned(),
    }
}

fn to_blackboard_bold(ch: char) -> char {
    match ch {
        'C' => 'ℂ',
        'H' => 'ℍ',
        'N' => 'ℕ',
        'P' => 'ℙ',
        'Q' => 'ℚ',
        'R' => 'ℝ',
        'Z' => 'ℤ',
        'A'..='Z' => char::from_u32(0x1D538 + (ch as u32 - 'A' as u32)).unwrap_or(ch),
        'a'..='z' => char::from_u32(0x1D552 + (ch as u32 - 'a' as u32)).unwrap_or(ch),
        '0'..='9' => char::from_u32(0x1D7D8 + (ch as u32 - '0' as u32)).unwrap_or(ch),
        _ => ch,
    }
}

fn to_calligraphic(ch: char) -> char {
    match ch {
        'B' => 'ℬ',
        'E' => 'ℰ',
        'F' => 'ℱ',
        'H' => 'ℋ',
        'I' => 'ℐ',
        'L' => 'ℒ',
        'M' => 'ℳ',
        'R' => 'ℛ',
        'A'..='Z' => char::from_u32(0x1D49C + (ch as u32 - 'A' as u32)).unwrap_or(ch),
        _ => ch,
    }
}

fn to_fraktur(ch: char) -> char {
    match ch {
        'C' => 'ℭ',
        'H' => 'ℌ',
        'I' => 'ℑ',
        'R' => 'ℜ',
        'Z' => 'ℨ',
        'A'..='Z' => char::from_u32(0x1D504 + (ch as u32 - 'A' as u32)).unwrap_or(ch),
        'a'..='z' => char::from_u32(0x1D51E + (ch as u32 - 'a' as u32)).unwrap_or(ch),
        _ => ch,
    }
}

// ---------------------------------------------------------------------------
// TeX Box-Layout Engine & Vector Painter
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum MathDrawItem {
    Galley {
        offset: Vec2,
        galley: Arc<egui::Galley>,
        color: Color32,
    },
    Line {
        p0: Vec2,
        p1: Vec2,
        stroke: Stroke,
    },
    Polyline {
        points: Vec<Vec2>,
        stroke: Stroke,
    },
    Circle {
        center: Vec2,
        radius: f32,
        fill: Color32,
    },
}

/// A laid-out mathematical expression with exact baseline metrics.
///
/// All draw-item offsets are relative to `(x = left, y = baseline)`:
/// - `ascent`: distance above the baseline (`y = -ascent` is the top).
/// - `descent`: distance below the baseline (`y = +descent` is the bottom).
#[derive(Debug, Clone)]
pub struct MathBox {
    pub width: f32,
    pub ascent: f32,
    pub descent: f32,
    items: Vec<MathDrawItem>,
}

impl MathBox {
    pub fn height(&self) -> f32 {
        (self.ascent + self.descent).max(1.0)
    }

    fn empty(font_size: f32) -> Self {
        Self {
            width: 0.0,
            ascent: font_size * 0.72,
            descent: font_size * 0.22,
            items: Vec::new(),
        }
    }

    fn push_child(&mut self, child: MathBox, dx: f32, dy: f32) {
        let delta = vec2(dx, dy);
        for item in child.items {
            match item {
                MathDrawItem::Galley {
                    offset,
                    galley,
                    color,
                } => self.items.push(MathDrawItem::Galley {
                    offset: offset + delta,
                    galley,
                    color,
                }),
                MathDrawItem::Line { p0, p1, stroke } => self.items.push(MathDrawItem::Line {
                    p0: p0 + delta,
                    p1: p1 + delta,
                    stroke,
                }),
                MathDrawItem::Polyline { mut points, stroke } => {
                    for p in &mut points {
                        *p += delta;
                    }
                    self.items.push(MathDrawItem::Polyline { points, stroke });
                }
                MathDrawItem::Circle {
                    center,
                    radius,
                    fill,
                } => self.items.push(MathDrawItem::Circle {
                    center: center + delta,
                    radius,
                    fill,
                }),
            }
        }
    }

    /// Paint this math box with its top-left corner at `top_left`.
    pub fn paint(&self, painter: &egui::Painter, top_left: Pos2) {
        let origin = pos2(top_left.x, top_left.y + self.ascent);
        for item in &self.items {
            match item {
                MathDrawItem::Galley {
                    offset,
                    galley,
                    color,
                } => {
                    painter.galley(origin + *offset, Arc::clone(galley), *color);
                }
                MathDrawItem::Line { p0, p1, stroke } => {
                    painter.line_segment([origin + *p0, origin + *p1], *stroke);
                }
                MathDrawItem::Polyline { points, stroke } => {
                    let screen_pts: Vec<Pos2> = points.iter().map(|p| origin + *p).collect();
                    painter.add(Shape::line(screen_pts, *stroke));
                }
                MathDrawItem::Circle {
                    center,
                    radius,
                    fill,
                } => {
                    painter.circle_filled(origin + *center, *radius, *fill);
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct LayoutEnv {
    font_size: f32,
    display: bool,
    style: MathFontStyle,
    color: Color32,
    mode: ThemeMode,
}

impl LayoutEnv {
    fn axis(self) -> f32 {
        self.font_size * 0.28
    }

    fn rule_thickness(self) -> f32 {
        (self.font_size * 0.062).max(1.0)
    }

    fn script(self) -> Self {
        Self {
            font_size: (self.font_size * 0.70).max(8.5),
            display: false,
            ..self
        }
    }

    fn frac_child(self, force_display: Option<bool>) -> Self {
        let is_display = force_display.unwrap_or(self.display);
        let scale = if is_display { 0.90 } else { 0.76 };
        Self {
            font_size: (self.font_size * scale).max(8.5),
            display: false,
            ..self
        }
    }
}

/// Lay out a LaTeX math string into a `MathBox` ready to measure or paint.
pub fn layout_math(
    ui: &egui::Ui,
    latex: &str,
    font_size: f32,
    display: bool,
    color: Color32,
    mode: ThemeMode,
) -> MathBox {
    let nodes = parse_math(latex);
    let env = LayoutEnv {
        font_size: font_size.max(8.0),
        display,
        style: MathFontStyle::Normal,
        color,
        mode,
    };
    layout_row(ui, &nodes, env)
}

/// Measure inline math width (used by table column width calculations).
pub fn measure_inline_math_width(
    ui: &egui::Ui,
    latex: &str,
    font_size: f32,
    color: Color32,
    mode: ThemeMode,
) -> f32 {
    let mbox = layout_math(ui, latex, font_size, false, color, mode);
    mbox.width + (font_size * 0.20)
}

/// Render an inline math formula inside `horizontal_wrapped` with hover source tooltip.
pub fn render_inline_math(
    ui: &mut egui::Ui,
    latex: &str,
    font_size: f32,
    color: Color32,
    palette: &ThemePalette,
) {
    let mbox = layout_math(ui, latex, font_size, false, color, palette.mode);
    let pad_x = (font_size * 0.12).max(1.5);
    let size = vec2(mbox.width + pad_x * 2.0, mbox.height());
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        mbox.paint(ui.painter(), pos2(rect.left() + pad_x, rect.top()));
    }
    resp.on_hover_text(format!("${}$", latex.trim()));
}

/// Render a standalone display math block (centered card, horizontally scrollable if wide).
pub fn render_display_math_block(
    ui: &mut egui::Ui,
    block_idx: usize,
    latex: &str,
    font_size: f32,
    palette: &ThemePalette,
    zoom_factor: f32,
) -> egui::Response {
    let text_color = palette.preview.text.to_color32();
    let mbox = layout_math(ui, latex, font_size, true, text_color, palette.mode);

    let bg = blend_color(
        palette.preview.bg.to_color32(),
        palette.preview.code_block_bg.to_color32(),
        0.55,
    );
    let border = blend_color(
        palette.preview.bg.to_color32(),
        palette.preview.code_block_border.to_color32(),
        0.55,
    );
    let pad_x = (16.0 * zoom_factor).round() as i8;
    let pad_y = (12.0 * zoom_factor).round() as i8;
    let radius = (6.0 * zoom_factor).round().max(2.0) as u8;

    let frame_resp = egui::Frame::NONE
        .fill(bg)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(egui::CornerRadius::same(radius))
        .inner_margin(egui::Margin::symmetric(pad_x, pad_y))
        .show(ui, |ui| {
            let avail_w = ui.available_width().max(40.0);
            if mbox.width <= avail_w {
                let (rect, resp) = ui.allocate_exact_size(vec2(avail_w, mbox.height()), Sense::hover());
                if ui.is_rect_visible(rect) {
                    let x = rect.left() + ((avail_w - mbox.width) * 0.5).max(0.0);
                    mbox.paint(ui.painter(), pos2(x, rect.top()));
                }
                resp.on_hover_text(latex.trim());
            } else {
                egui::ScrollArea::horizontal()
                    .id_salt(("mymd_math_scroll", block_idx))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        let (rect, resp) =
                            ui.allocate_exact_size(vec2(mbox.width + 8.0, mbox.height()), Sense::hover());
                        if ui.is_rect_visible(rect) {
                            mbox.paint(ui.painter(), pos2(rect.left() + 4.0, rect.top()));
                        }
                        resp.on_hover_text(latex.trim());
                    });
            }
        });

    frame_resp.response
}

fn node_atom_kind(node: &MathNode) -> MathAtomKind {
    match node {
        MathNode::Symbol { kind, .. } | MathNode::Text { kind, .. } => *kind,
        MathNode::Scripts { base, .. } => node_atom_kind(base),
        MathNode::BigOp { .. } => MathAtomKind::Operator,
        _ => MathAtomKind::Ordinary,
    }
}

fn layout_text_box(
    ui: &egui::Ui,
    text: &str,
    font_size: f32,
    italic: bool,
    bold: bool,
    mono: bool,
    color: Color32,
    mode: ThemeMode,
) -> MathBox {
    if text.is_empty() {
        return MathBox::empty(font_size);
    }
    let eff_color = if bold {
        let target = match mode {
            ThemeMode::Dark => Color32::WHITE,
            ThemeMode::Light => Color32::BLACK,
        };
        blend_color(color, target, 0.25)
    } else {
        color
    };
    let family = if mono {
        FontFamily::Monospace
    } else {
        crate::fonts::preview_prose_family_from_ui(ui)
    };
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    job.append(
        text,
        0.0,
        TextFormat {
            font_id: FontId::new(font_size.round().max(8.0), family),
            color: eff_color,
            italics: italic,
            extra_letter_spacing: if bold { 0.35 } else { 0.0 },
            ..Default::default()
        },
    );
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let sz = galley.size();
    let ascent = sz.y * 0.78;
    let descent = sz.y * 0.22;
    // Slight italic correction on right overhang so following symbols/scripts don't collide.
    let italic_pad = if italic { font_size * 0.05 } else { 0.0 };

    MathBox {
        width: sz.x + italic_pad,
        ascent,
        descent,
        items: vec![MathDrawItem::Galley {
            offset: vec2(0.0, -ascent),
            galley,
            color: eff_color,
        }],
    }
}

fn layout_row(ui: &egui::Ui, nodes: &[MathNode], env: LayoutEnv) -> MathBox {
    if nodes.is_empty() {
        return MathBox::empty(env.font_size);
    }

    let mut out = MathBox {
        width: 0.0,
        ascent: env.font_size * 0.65,
        descent: env.font_size * 0.20,
        items: Vec::new(),
    };

    let mut x = 0.0_f32;
    let mut prev_kind: Option<MathAtomKind> = None;

    for (idx, node) in nodes.iter().enumerate() {
        if let MathNode::Space(em) = node {
            x = (x + em * env.font_size).max(0.0);
            continue;
        }

        let mut kind = node_atom_kind(node);
        // Distinguish unary `+`/`−`/`±` (at start or after Open/Operator/Relation/Punct)
        // from binary operators so `-b` or `(-1)` has tight spacing.
        if kind == MathAtomKind::Operator
            && !matches!(node, MathNode::BigOp { .. } | MathNode::Text { .. })
            && matches!(
                prev_kind,
                None | Some(
                    MathAtomKind::Open
                        | MathAtomKind::Operator
                        | MathAtomKind::Relation
                        | MathAtomKind::Punct
                )
            )
        {
            kind = MathAtomKind::Ordinary;
        }

        // TeX-inspired inter-atom spacing.
        if let Some(pk) = prev_kind {
            let space_em = match (pk, kind) {
                (MathAtomKind::Relation, _) | (_, MathAtomKind::Relation) => 0.26,
                (MathAtomKind::Operator, _) | (_, MathAtomKind::Operator) => 0.20,
                (MathAtomKind::Punct, _) => 0.18,
                _ => 0.0,
            };
            x += space_em * env.font_size;
        }

        let child = layout_node(ui, node, env);
        out.ascent = out.ascent.max(child.ascent);
        out.descent = out.descent.max(child.descent);
        let cw = child.width;
        out.push_child(child, x, 0.0);
        x += cw;

        // Add subtle thin space after upright function names (`\sin x`, `\log n`) when followed by an ordinary atom.
        if matches!(
            node,
            MathNode::Text {
                kind: MathAtomKind::Operator,
                ..
            }
        ) && let Some(next) = nodes.get(idx + 1)
            && matches!(node_atom_kind(next), MathAtomKind::Ordinary)
        {
            x += 0.14 * env.font_size;
        }

        prev_kind = Some(kind);
    }

    out.width = x;
    out
}

fn layout_node(ui: &egui::Ui, node: &MathNode, env: LayoutEnv) -> MathBox {
    match node {
        MathNode::Symbol {
            text,
            italic_if_normal,
            ..
        } => {
            let transformed = transform_styled_text(text, env.style);
            let italic = match env.style {
                MathFontStyle::Normal => *italic_if_normal,
                MathFontStyle::Italic => true,
                MathFontStyle::Roman
                | MathFontStyle::Bold
                | MathFontStyle::Sans
                | MathFontStyle::Mono
                | MathFontStyle::Blackboard
                | MathFontStyle::Calligraphic
                | MathFontStyle::Fraktur => false,
            };
            let bold = env.style == MathFontStyle::Bold;
            let mono = env.style == MathFontStyle::Mono;
            layout_text_box(
                ui,
                &transformed,
                env.font_size,
                italic,
                bold,
                mono,
                env.color,
                env.mode,
            )
        }
        MathNode::Text { text, .. } => {
            let bold = env.style == MathFontStyle::Bold;
            let italic = env.style == MathFontStyle::Italic;
            let mono = env.style == MathFontStyle::Mono;
            layout_text_box(
                ui,
                text,
                env.font_size,
                italic,
                bold,
                mono,
                env.color,
                env.mode,
            )
        }
        MathNode::Row(children) => layout_row(ui, children, env),
        MathNode::Space(em) => MathBox {
            width: (em * env.font_size).max(0.0),
            ascent: env.font_size * 0.65,
            descent: env.font_size * 0.20,
            items: Vec::new(),
        },
        MathNode::Phantom(body) => {
            let b = layout_row(ui, body, env);
            MathBox {
                width: b.width,
                ascent: b.ascent,
                descent: b.descent,
                items: Vec::new(),
            }
        }
        MathNode::Styled { style, body } => {
            let next_env = LayoutEnv {
                style: *style,
                ..env
            };
            layout_row(ui, body, next_env)
        }
        MathNode::Colored { color, body } => {
            let next_env = LayoutEnv {
                color: *color,
                ..env
            };
            layout_row(ui, body, next_env)
        }
        MathNode::Frac {
            num,
            den,
            has_bar,
            force_display,
        } => layout_frac(ui, num, den, *has_bar, *force_display, env),
        MathNode::Sqrt { index, body } => layout_sqrt(ui, index.as_deref(), body, env),
        MathNode::BigOp {
            symbol,
            is_text_op,
            ..
        } => layout_big_op(ui, symbol, *is_text_op, env),
        MathNode::Scripts {
            base,
            sub,
            sup,
            limits,
        } => layout_scripts(ui, base, sub.as_deref(), sup.as_deref(), *limits, env),
        MathNode::Accent { kind, body } => layout_accent(ui, *kind, body, env),
        MathNode::Stack { base, over, under } => {
            layout_stack(ui, base, over.as_deref(), under.as_deref(), env)
        }
        MathNode::Delimited { left, right, body } => {
            let inner = layout_row(ui, body, env);
            wrap_with_delimiters(inner, *left, *right, env)
        }
        MathNode::Matrix {
            rows,
            col_aligns,
            left,
            right,
            row_gap_em,
            col_gap_em,
            small,
        } => layout_matrix(
            ui,
            rows,
            col_aligns,
            *left,
            *right,
            *row_gap_em,
            *col_gap_em,
            *small,
            env,
        ),
    }
}

fn layout_frac(
    ui: &egui::Ui,
    num: &[MathNode],
    den: &[MathNode],
    has_bar: bool,
    force_display: Option<bool>,
    env: LayoutEnv,
) -> MathBox {
    let child_env = env.frac_child(force_display);
    let num_box = layout_row(ui, num, child_env);
    let den_box = layout_row(ui, den, child_env);

    let axis = env.axis();
    let rule_h = env.rule_thickness();
    let gap = (env.font_size * 0.14).max(2.0);
    let side_pad = (env.font_size * 0.14).max(2.0);

    let inner_w = num_box.width.max(den_box.width);
    let total_w = inner_w + side_pad * 2.0;

    let num_baseline = -axis - gap - num_box.descent;
    let den_baseline = -axis + gap + den_box.ascent;

    let ascent = (axis + gap + num_box.height()).max(env.font_size * 0.75);
    let descent = (gap + den_box.height() - axis).max(env.font_size * 0.25);

    let mut out = MathBox {
        width: total_w,
        ascent,
        descent,
        items: Vec::new(),
    };

    let num_x = side_pad + (inner_w - num_box.width) * 0.5;
    let den_x = side_pad + (inner_w - den_box.width) * 0.5;
    out.push_child(num_box, num_x, num_baseline);
    out.push_child(den_box, den_x, den_baseline);

    if has_bar {
        out.items.push(MathDrawItem::Line {
            p0: vec2(side_pad * 0.5, -axis),
            p1: vec2(total_w - side_pad * 0.5, -axis),
            stroke: Stroke::new(rule_h, env.color),
        });
    }

    out
}

fn layout_sqrt(
    ui: &egui::Ui,
    index: Option<&[MathNode]>,
    body: &[MathNode],
    env: LayoutEnv,
) -> MathBox {
    let body_box = layout_row(ui, body, env);
    let rule_h = env.rule_thickness();
    let top_pad = (env.font_size * 0.16).max(2.5);
    let right_pad = (env.font_size * 0.12).max(2.0);
    let hook_w = (env.font_size * 0.58).max(8.0);

    let top_y = -(body_box.ascent + top_pad);
    let bot_y = body_box.descent + rule_h * 0.5;

    let (idx_box_opt, idx_extra_left) = if let Some(idx_nodes) = index {
        let idx_env = LayoutEnv {
            font_size: (env.font_size * 0.58).max(8.0),
            display: false,
            ..env
        };
        let ib = layout_row(ui, idx_nodes, idx_env);
        let extra = (ib.width - hook_w * 0.45).max(0.0);
        (Some(ib), extra)
    } else {
        (None, 0.0)
    };

    let rad_x = idx_extra_left;
    let body_x = rad_x + hook_w;
    let total_w = body_x + body_box.width + right_pad;

    let mut ascent = -top_y + rule_h;
    let descent = bot_y + rule_h * 0.5;

    let mut out = MathBox {
        width: total_w,
        ascent,
        descent,
        items: Vec::new(),
    };

    if let Some(ib) = idx_box_opt {
        let idx_y_baseline = (top_y + bot_y) * 0.48 - ib.descent - env.font_size * 0.08;
        let idx_top = idx_y_baseline - ib.ascent;
        ascent = ascent.max(-idx_top);
        let idx_x = (rad_x + hook_w * 0.45 - ib.width).max(0.0);
        out.push_child(ib, idx_x, idx_y_baseline);
        out.ascent = ascent;
    }

    // Crisp vector radical polyline: small tick -> valley -> rising diagonal -> horizontal vinculum.
    let hook_start_y = top_y + (bot_y - top_y) * 0.56;
    let pts = vec![
        vec2(rad_x, hook_start_y + env.font_size * 0.06),
        vec2(rad_x + hook_w * 0.18, hook_start_y),
        vec2(rad_x + hook_w * 0.44, bot_y),
        vec2(rad_x + hook_w * 0.92, top_y),
        vec2(total_w, top_y),
    ];
    out.items.push(MathDrawItem::Polyline {
        points: pts,
        stroke: Stroke::new(rule_h, env.color),
    });

    out.push_child(body_box, body_x, 0.0);
    out
}

fn layout_big_op(ui: &egui::Ui, symbol: &str, is_text_op: bool, env: LayoutEnv) -> MathBox {
    let scale = if is_text_op {
        1.0
    } else if env.display {
        1.55
    } else {
        1.16
    };
    let op_size = (env.font_size * scale).round().max(10.0);
    let raw = layout_text_box(ui, symbol, op_size, false, false, false, env.color, env.mode);
    if is_text_op {
        return raw;
    }

    // Vertically center large operator glyph on the math axis.
    let mid_from_baseline = (raw.descent - raw.ascent) * 0.5;
    let desired_mid = -env.axis();
    let dy = desired_mid - mid_from_baseline;
    let mut out = MathBox {
        width: raw.width + env.font_size * 0.08,
        ascent: (raw.ascent - dy).max(env.font_size * 0.72),
        descent: (raw.descent + dy).max(env.font_size * 0.25),
        items: Vec::new(),
    };
    out.push_child(raw, env.font_size * 0.04, dy);
    out
}

fn layout_scripts(
    ui: &egui::Ui,
    base: &MathNode,
    sub: Option<&[MathNode]>,
    sup: Option<&[MathNode]>,
    limits: LimitsMode,
    env: LayoutEnv,
) -> MathBox {
    let use_above_below = match base {
        MathNode::BigOp {
            default_limits_above_below,
            ..
        } => match limits {
            LimitsMode::Limits => true,
            LimitsMode::NoLimits => false,
            LimitsMode::Auto => env.display && *default_limits_above_below,
        },
        MathNode::Accent {
            kind: AccentKind::Overbrace | AccentKind::Underbrace,
            ..
        } => true,
        _ => limits == LimitsMode::Limits,
    };

    let base_box = layout_node(ui, base, env);
    let script_env = env.script();
    let sub_box = sub.map(|s| layout_row(ui, s, script_env));
    let sup_box = sup.map(|s| layout_row(ui, s, script_env));

    if use_above_below {
        let gap = (env.font_size * 0.12).max(1.5);
        let max_w = base_box
            .width
            .max(sub_box.as_ref().map_or(0.0, |b| b.width))
            .max(sup_box.as_ref().map_or(0.0, |b| b.width));

        let mut ascent = base_box.ascent;
        let mut descent = base_box.descent;
        let mut out = MathBox {
            width: max_w,
            ascent,
            descent,
            items: Vec::new(),
        };

        let base_x = (max_w - base_box.width) * 0.5;
        let base_top = -base_box.ascent;
        let base_bot = base_box.descent;
        out.push_child(base_box, base_x, 0.0);

        if let Some(sb) = sup_box {
            let sup_baseline = base_top - gap - sb.descent;
            ascent = ascent.max(-(sup_baseline - sb.ascent));
            let sx = (max_w - sb.width) * 0.5;
            out.push_child(sb, sx, sup_baseline);
        }
        if let Some(sb) = sub_box {
            let sub_baseline = base_bot + gap + sb.ascent;
            descent = descent.max(sub_baseline + sb.descent);
            let sx = (max_w - sb.width) * 0.5;
            out.push_child(sb, sx, sub_baseline);
        }
        out.ascent = ascent;
        out.descent = descent;
        return out;
    }

    // Standard side-attached superscript / subscript.
    let base_w = base_box.width;
    let base_asc = base_box.ascent;
    let base_desc = base_box.descent;
    let script_x = base_w + (env.font_size * 0.04);

    let mut sup_y = sup_box.as_ref().map(|sb| {
        -((base_asc * 0.52 + sb.descent).max(env.font_size * 0.42))
    });
    let mut sub_y = sub_box.as_ref().map(|sb| {
        (base_desc * 0.35 + sb.ascent * 0.52).max(env.font_size * 0.24)
    });

    // Prevent collision if both superscript and subscript are present.
    if let (Some(sy), Some(by), Some(sup_b), Some(sub_b)) =
        (&mut sup_y, &mut sub_y, &sup_box, &sub_box)
    {
        let sup_bottom = *sy + sup_b.descent;
        let sub_top = *by - sub_b.ascent;
        let min_gap = (env.font_size * 0.10).max(1.5);
        if sub_top - sup_bottom < min_gap {
            let push = (min_gap - (sub_top - sup_bottom)) * 0.5;
            *sy -= push;
            *by += push;
        }
    }

    let mut ascent = base_asc;
    let mut descent = base_desc;
    let mut max_script_w = 0.0_f32;

    if let (Some(sy), Some(sb)) = (sup_y, &sup_box) {
        ascent = ascent.max(-(sy - sb.ascent));
        max_script_w = max_script_w.max(sb.width);
    }
    if let (Some(by), Some(sb)) = (sub_y, &sub_box) {
        descent = descent.max(by + sb.descent);
        max_script_w = max_script_w.max(sb.width);
    }

    let mut out = MathBox {
        width: script_x + max_script_w,
        ascent,
        descent,
        items: Vec::new(),
    };
    out.push_child(base_box, 0.0, 0.0);
    if let (Some(sy), Some(sb)) = (sup_y, sup_box) {
        out.push_child(sb, script_x, sy);
    }
    if let (Some(by), Some(sb)) = (sub_y, sub_box) {
        out.push_child(sb, script_x, by);
    }
    out
}

fn layout_accent(ui: &egui::Ui, kind: AccentKind, body: &[MathNode], env: LayoutEnv) -> MathBox {
    let body_box = layout_row(ui, body, env);
    let w = body_box.width.max(env.font_size * 0.45);
    let rule = env.rule_thickness();
    let gap = (env.font_size * 0.10).max(1.5);
    let top_y = -body_box.ascent - gap;
    let bot_y = body_box.descent + gap;
    let stroke = Stroke::new(rule, env.color);

    let mut out = MathBox {
        width: w,
        ascent: body_box.ascent,
        descent: body_box.descent,
        items: Vec::new(),
    };
    let bx = (w - body_box.width) * 0.5;
    out.push_child(body_box, bx, 0.0);

    match kind {
        AccentKind::Bar | AccentKind::Overline => {
            let inset = if kind == AccentKind::Bar { w * 0.12 } else { 0.0 };
            out.items.push(MathDrawItem::Line {
                p0: vec2(inset, top_y),
                p1: vec2(w - inset, top_y),
                stroke,
            });
            out.ascent = out.ascent.max(-top_y + rule * 1.2);
        }
        AccentKind::Underline => {
            out.items.push(MathDrawItem::Line {
                p0: vec2(0.0, bot_y),
                p1: vec2(w, bot_y),
                stroke,
            });
            out.descent = out.descent.max(bot_y + rule * 1.2);
        }
        AccentKind::Hat | AccentKind::WideHat => {
            let h = (env.font_size * 0.22).max(3.0);
            let span = if kind == AccentKind::Hat {
                w.min(env.font_size * 0.65)
            } else {
                w
            };
            let x0 = (w - span) * 0.5;
            out.items.push(MathDrawItem::Polyline {
                points: vec![
                    vec2(x0, top_y),
                    vec2(w * 0.5, top_y - h),
                    vec2(x0 + span, top_y),
                ],
                stroke,
            });
            out.ascent = out.ascent.max(-(top_y - h) + rule);
        }
        AccentKind::Check => {
            let h = (env.font_size * 0.20).max(3.0);
            let span = w.min(env.font_size * 0.60);
            let x0 = (w - span) * 0.5;
            out.items.push(MathDrawItem::Polyline {
                points: vec![
                    vec2(x0, top_y - h),
                    vec2(w * 0.5, top_y),
                    vec2(x0 + span, top_y - h),
                ],
                stroke,
            });
            out.ascent = out.ascent.max(-(top_y - h) + rule);
        }
        AccentKind::Breve => {
            let h = (env.font_size * 0.18).max(2.5);
            let span = w.min(env.font_size * 0.60);
            let x0 = (w - span) * 0.5;
            let pts: Vec<Vec2> = (0..=8)
                .map(|i| {
                    let t = i as f32 / 8.0;
                    let u = 2.0 * t - 1.0;
                    vec2(x0 + span * t, top_y - h * u * u)
                })
                .collect();
            out.items.push(MathDrawItem::Polyline { points: pts, stroke });
            out.ascent = out.ascent.max(-(top_y - h) + rule);
        }
        AccentKind::Tilde | AccentKind::WideTilde => {
            let amp = (env.font_size * 0.10).max(1.5);
            let span = if kind == AccentKind::Tilde {
                w.min(env.font_size * 0.65)
            } else {
                w
            };
            let x0 = (w - span) * 0.5;
            let mid_y = top_y - amp;
            let pts: Vec<Vec2> = (0..=12)
                .map(|i| {
                    let t = i as f32 / 12.0;
                    let y = mid_y - amp * (t * std::f32::consts::TAU).sin();
                    vec2(x0 + span * t, y)
                })
                .collect();
            out.items.push(MathDrawItem::Polyline { points: pts, stroke });
            out.ascent = out.ascent.max(-(mid_y - amp) + rule);
        }
        AccentKind::Vec | AccentKind::OverRightArrow | AccentKind::OverLeftArrow => {
            let arrow_y = top_y - env.font_size * 0.08;
            let head = (env.font_size * 0.16).max(2.5);
            out.items.push(MathDrawItem::Line {
                p0: vec2(0.0, arrow_y),
                p1: vec2(w, arrow_y),
                stroke,
            });
            if kind == AccentKind::OverLeftArrow {
                out.items.push(MathDrawItem::Polyline {
                    points: vec![
                        vec2(head, arrow_y - head * 0.75),
                        vec2(0.0, arrow_y),
                        vec2(head, arrow_y + head * 0.75),
                    ],
                    stroke,
                });
            } else {
                out.items.push(MathDrawItem::Polyline {
                    points: vec![
                        vec2(w - head, arrow_y - head * 0.75),
                        vec2(w, arrow_y),
                        vec2(w - head, arrow_y + head * 0.75),
                    ],
                    stroke,
                });
            }
            out.ascent = out.ascent.max(-(arrow_y - head) + rule);
        }
        AccentKind::Dot => {
            let r = (env.font_size * 0.075).max(1.2);
            let cy = top_y - r;
            out.items.push(MathDrawItem::Circle {
                center: vec2(w * 0.5, cy),
                radius: r,
                fill: env.color,
            });
            out.ascent = out.ascent.max(-(cy - r) + 1.0);
        }
        AccentKind::DDot => {
            let r = (env.font_size * 0.075).max(1.2);
            let cy = top_y - r;
            let dx = (env.font_size * 0.14).max(2.2);
            out.items.push(MathDrawItem::Circle {
                center: vec2(w * 0.5 - dx, cy),
                radius: r,
                fill: env.color,
            });
            out.items.push(MathDrawItem::Circle {
                center: vec2(w * 0.5 + dx, cy),
                radius: r,
                fill: env.color,
            });
            out.ascent = out.ascent.max(-(cy - r) + 1.0);
        }
        AccentKind::Overbrace => {
            let bh = (env.font_size * 0.28).max(4.0);
            let pts = horizontal_brace_points(0.0, w, top_y, top_y - bh);
            out.items.push(MathDrawItem::Polyline { points: pts, stroke });
            out.ascent = out.ascent.max(-(top_y - bh) + rule);
        }
        AccentKind::Underbrace => {
            let bh = (env.font_size * 0.28).max(4.0);
            let pts = horizontal_brace_points(0.0, w, bot_y, bot_y + bh);
            out.items.push(MathDrawItem::Polyline { points: pts, stroke });
            out.descent = out.descent.max(bot_y + bh + rule);
        }
        AccentKind::Cancel => {
            out.items.push(MathDrawItem::Line {
                p0: vec2(0.0, out.descent),
                p1: vec2(w, -out.ascent),
                stroke,
            });
        }
    }

    out
}

fn horizontal_brace_points(x0: f32, x1: f32, edge_y: f32, tip_y: f32) -> Vec<Vec2> {
    let mid_x = (x0 + x1) * 0.5;
    let mid_y = (edge_y + tip_y) * 0.5;
    let r = ((x1 - x0) * 0.12).min((edge_y - tip_y).abs()).max(2.0);
    vec![
        vec2(x0, edge_y),
        vec2(x0 + r * 0.6, mid_y),
        vec2(mid_x - r * 0.6, mid_y),
        vec2(mid_x, tip_y),
        vec2(mid_x + r * 0.6, mid_y),
        vec2(x1 - r * 0.6, mid_y),
        vec2(x1, edge_y),
    ]
}

fn layout_stack(
    ui: &egui::Ui,
    base: &[MathNode],
    over: Option<&[MathNode]>,
    under: Option<&[MathNode]>,
    env: LayoutEnv,
) -> MathBox {
    let base_box = layout_row(ui, base, env);
    let script_env = env.script();
    let over_box = over.map(|o| layout_row(ui, o, script_env));
    let under_box = under.map(|u| layout_row(ui, u, script_env));
    let gap = (env.font_size * 0.12).max(1.5);

    let max_w = base_box
        .width
        .max(over_box.as_ref().map_or(0.0, |b| b.width))
        .max(under_box.as_ref().map_or(0.0, |b| b.width));

    let mut ascent = base_box.ascent;
    let mut descent = base_box.descent;
    let base_top = -base_box.ascent;
    let base_bot = base_box.descent;
    let base_x = (max_w - base_box.width) * 0.5;

    let mut out = MathBox {
        width: max_w,
        ascent,
        descent,
        items: Vec::new(),
    };
    out.push_child(base_box, base_x, 0.0);

    if let Some(ob) = over_box {
        let oy = base_top - gap - ob.descent;
        ascent = ascent.max(-(oy - ob.ascent));
        let ox = (max_w - ob.width) * 0.5;
        out.push_child(ob, ox, oy);
    }
    if let Some(ub) = under_box {
        let uy = base_bot + gap + ub.ascent;
        descent = descent.max(uy + ub.descent);
        let ux = (max_w - ub.width) * 0.5;
        out.push_child(ub, ux, uy);
    }
    out.ascent = ascent;
    out.descent = descent;
    out
}

#[allow(clippy::too_many_arguments)]
fn layout_matrix(
    ui: &egui::Ui,
    rows: &[Vec<Vec<MathNode>>],
    col_aligns: &[MatrixAlign],
    left: DelimKind,
    right: DelimKind,
    row_gap_em: f32,
    col_gap_em: f32,
    small: bool,
    env: LayoutEnv,
) -> MathBox {
    if rows.is_empty() {
        return MathBox::empty(env.font_size);
    }

    let cell_env = LayoutEnv {
        font_size: if small {
            (env.font_size * 0.78).max(8.5)
        } else {
            env.font_size
        },
        display: false,
        ..env
    };

    let num_cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut cell_boxes: Vec<Vec<MathBox>> = Vec::with_capacity(rows.len());
    let mut col_widths = vec![0.0_f32; num_cols];
    let mut row_ascents = vec![cell_env.font_size * 0.65; rows.len()];
    let mut row_descents = vec![cell_env.font_size * 0.20; rows.len()];

    for (r_idx, row) in rows.iter().enumerate() {
        let mut rendered_row = Vec::with_capacity(row.len());
        for (c_idx, cell) in row.iter().enumerate() {
            let b = layout_row(ui, cell, cell_env);
            col_widths[c_idx] = col_widths[c_idx].max(b.width);
            row_ascents[r_idx] = row_ascents[r_idx].max(b.ascent);
            row_descents[r_idx] = row_descents[r_idx].max(b.descent);
            rendered_row.push(b);
        }
        cell_boxes.push(rendered_row);
    }

    let row_gap = row_gap_em * cell_env.font_size;
    let col_gap = col_gap_em * cell_env.font_size;

    let total_w: f32 = col_widths.iter().sum::<f32>()
        + col_gap * (num_cols.saturating_sub(1) as f32);
    let total_h: f32 = (0..rows.len())
        .map(|r| row_ascents[r] + row_descents[r])
        .sum::<f32>()
        + row_gap * (rows.len().saturating_sub(1) as f32);

    // Center the matrix vertically on the surrounding math axis.
    let axis = env.axis();
    let ascent = total_h * 0.5 + axis;
    let descent = (total_h * 0.5 - axis).max(env.font_size * 0.25);

    let mut inner = MathBox {
        width: total_w,
        ascent,
        descent,
        items: Vec::new(),
    };

    let mut cur_y = -ascent;
    for (r_idx, rendered_row) in cell_boxes.into_iter().enumerate() {
        let baseline_y = cur_y + row_ascents[r_idx];
        let mut cur_x = 0.0_f32;
        for (c_idx, b) in rendered_row.into_iter().enumerate() {
            let cw = col_widths[c_idx];
            let align = col_aligns
                .get(c_idx)
                .copied()
                .unwrap_or(MatrixAlign::Center);
            let dx = match align {
                MatrixAlign::Left => cur_x,
                MatrixAlign::Center => cur_x + (cw - b.width) * 0.5,
                MatrixAlign::Right => cur_x + (cw - b.width),
            };
            inner.push_child(b, dx, baseline_y);
            cur_x += cw + col_gap;
        }
        cur_y += row_ascents[r_idx] + row_descents[r_idx] + row_gap;
    }

    wrap_with_delimiters(inner, left, right, env)
}

fn wrap_with_delimiters(
    inner: MathBox,
    left: DelimKind,
    right: DelimKind,
    env: LayoutEnv,
) -> MathBox {
    if left == DelimKind::None && right == DelimKind::None {
        return inner;
    }

    let v_pad = (env.font_size * 0.08).max(1.5);
    let ascent = (inner.ascent + v_pad).max(env.font_size * 0.80);
    let descent = (inner.descent + v_pad).max(env.font_size * 0.25);
    let top_y = -ascent;
    let bot_y = descent;
    let height = bot_y - top_y;
    let stroke = Stroke::new((env.font_size * 0.068).max(1.1), env.color);

    let left_w = delimiter_width(left, height, env.font_size);
    let right_w = delimiter_width(right, height, env.font_size);
    let gap = (env.font_size * 0.14).max(2.0);
    let left_pad = if left != DelimKind::None { left_w + gap } else { 0.0 };
    let right_pad = if right != DelimKind::None { right_w + gap } else { 0.0 };
    let total_w = left_pad + inner.width + right_pad;

    let mut out = MathBox {
        width: total_w,
        ascent,
        descent,
        items: Vec::new(),
    };

    if left != DelimKind::None {
        emit_stretchy_delimiter(&mut out.items, left, 0.0, left_w, top_y, bot_y, stroke);
    }
    let inner_w = inner.width;
    out.push_child(inner, left_pad, 0.0);
    if right != DelimKind::None {
        emit_stretchy_delimiter(
            &mut out.items,
            right,
            left_pad + inner_w + gap,
            right_w,
            top_y,
            bot_y,
            stroke,
        );
    }

    out
}

fn delimiter_width(kind: DelimKind, height: f32, font_size: f32) -> f32 {
    let base = (font_size * 0.34).max(5.0);
    let scale = (height / (font_size * 1.4)).clamp(1.0, 2.0);
    match kind {
        DelimKind::None => 0.0,
        DelimKind::Pipe => (font_size * 0.22).max(3.0),
        DelimKind::DoublePipe => (font_size * 0.36).max(5.5),
        DelimKind::LBrace | DelimKind::RBrace => base * (1.15 + 0.25 * (scale - 1.0)),
        DelimKind::LAngle | DelimKind::RAngle | DelimKind::Slash | DelimKind::Backslash => {
            base * (1.05 + 0.25 * (scale - 1.0))
        }
        _ => base * (0.95 + 0.22 * (scale - 1.0)),
    }
}

fn emit_stretchy_delimiter(
    items: &mut Vec<MathDrawItem>,
    kind: DelimKind,
    x0: f32,
    w: f32,
    top_y: f32,
    bot_y: f32,
    stroke: Stroke,
) {
    let mid_y = (top_y + bot_y) * 0.5;
    let x1 = x0 + w;
    let inset = w * 0.18;

    match kind {
        DelimKind::None => {}
        DelimKind::LParen => {
            let pts: Vec<Vec2> = (0..=14)
                .map(|i| {
                    let t = i as f32 / 14.0;
                    let u = 2.0 * t - 1.0; // -1..1
                    let x = x0 + inset + (w - 2.0 * inset) * (u * u);
                    let y = top_y + (bot_y - top_y) * t;
                    vec2(x, y)
                })
                .collect();
            items.push(MathDrawItem::Polyline { points: pts, stroke });
        }
        DelimKind::RParen => {
            let pts: Vec<Vec2> = (0..=14)
                .map(|i| {
                    let t = i as f32 / 14.0;
                    let u = 2.0 * t - 1.0;
                    let x = x1 - inset - (w - 2.0 * inset) * (u * u);
                    let y = top_y + (bot_y - top_y) * t;
                    vec2(x, y)
                })
                .collect();
            items.push(MathDrawItem::Polyline { points: pts, stroke });
        }
        DelimKind::LBracket => {
            items.push(MathDrawItem::Polyline {
                points: vec![
                    vec2(x1 - inset * 0.5, top_y),
                    vec2(x0 + inset, top_y),
                    vec2(x0 + inset, bot_y),
                    vec2(x1 - inset * 0.5, bot_y),
                ],
                stroke,
            });
        }
        DelimKind::RBracket => {
            items.push(MathDrawItem::Polyline {
                points: vec![
                    vec2(x0 + inset * 0.5, top_y),
                    vec2(x1 - inset, top_y),
                    vec2(x1 - inset, bot_y),
                    vec2(x0 + inset * 0.5, bot_y),
                ],
                stroke,
            });
        }
        DelimKind::LFloor => {
            items.push(MathDrawItem::Polyline {
                points: vec![
                    vec2(x0 + inset, top_y),
                    vec2(x0 + inset, bot_y),
                    vec2(x1 - inset * 0.5, bot_y),
                ],
                stroke,
            });
        }
        DelimKind::RFloor => {
            items.push(MathDrawItem::Polyline {
                points: vec![
                    vec2(x1 - inset, top_y),
                    vec2(x1 - inset, bot_y),
                    vec2(x0 + inset * 0.5, bot_y),
                ],
                stroke,
            });
        }
        DelimKind::LCeil => {
            items.push(MathDrawItem::Polyline {
                points: vec![
                    vec2(x1 - inset * 0.5, top_y),
                    vec2(x0 + inset, top_y),
                    vec2(x0 + inset, bot_y),
                ],
                stroke,
            });
        }
        DelimKind::RCeil => {
            items.push(MathDrawItem::Polyline {
                points: vec![
                    vec2(x0 + inset * 0.5, top_y),
                    vec2(x1 - inset, top_y),
                    vec2(x1 - inset, bot_y),
                ],
                stroke,
            });
        }
        DelimKind::LBrace => {
            let mid_x = x0 + w * 0.52;
            let r = (w * 0.42).min((bot_y - top_y) * 0.18).max(2.0);
            items.push(MathDrawItem::Polyline {
                points: vec![
                    vec2(x1 - inset * 0.3, top_y),
                    vec2(mid_x, top_y + r * 0.65),
                    vec2(mid_x, mid_y - r * 0.75),
                    vec2(x0 + inset * 0.3, mid_y),
                    vec2(mid_x, mid_y + r * 0.75),
                    vec2(mid_x, bot_y - r * 0.65),
                    vec2(x1 - inset * 0.3, bot_y),
                ],
                stroke,
            });
        }
        DelimKind::RBrace => {
            let mid_x = x0 + w * 0.48;
            let r = (w * 0.42).min((bot_y - top_y) * 0.18).max(2.0);
            items.push(MathDrawItem::Polyline {
                points: vec![
                    vec2(x0 + inset * 0.3, top_y),
                    vec2(mid_x, top_y + r * 0.65),
                    vec2(mid_x, mid_y - r * 0.75),
                    vec2(x1 - inset * 0.3, mid_y),
                    vec2(mid_x, mid_y + r * 0.75),
                    vec2(mid_x, bot_y - r * 0.65),
                    vec2(x0 + inset * 0.3, bot_y),
                ],
                stroke,
            });
        }
        DelimKind::Pipe => {
            let cx = x0 + w * 0.5;
            items.push(MathDrawItem::Line {
                p0: vec2(cx, top_y),
                p1: vec2(cx, bot_y),
                stroke,
            });
        }
        DelimKind::DoublePipe => {
            let dx = (w * 0.22).max(1.4);
            let cx = x0 + w * 0.5;
            items.push(MathDrawItem::Line {
                p0: vec2(cx - dx, top_y),
                p1: vec2(cx - dx, bot_y),
                stroke,
            });
            items.push(MathDrawItem::Line {
                p0: vec2(cx + dx, top_y),
                p1: vec2(cx + dx, bot_y),
                stroke,
            });
        }
        DelimKind::LAngle => {
            items.push(MathDrawItem::Polyline {
                points: vec![
                    vec2(x1 - inset * 0.5, top_y),
                    vec2(x0 + inset * 0.5, mid_y),
                    vec2(x1 - inset * 0.5, bot_y),
                ],
                stroke,
            });
        }
        DelimKind::RAngle => {
            items.push(MathDrawItem::Polyline {
                points: vec![
                    vec2(x0 + inset * 0.5, top_y),
                    vec2(x1 - inset * 0.5, mid_y),
                    vec2(x0 + inset * 0.5, bot_y),
                ],
                stroke,
            });
        }
        DelimKind::Slash => {
            items.push(MathDrawItem::Line {
                p0: vec2(x0 + inset, bot_y),
                p1: vec2(x1 - inset, top_y),
                stroke,
            });
        }
        DelimKind::Backslash => {
            items.push(MathDrawItem::Line {
                p0: vec2(x0 + inset, top_y),
                p1: vec2(x1 - inset, bot_y),
                stroke,
            });
        }
    }
}

fn blend_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    Color32::from_rgba_unmultiplied(
        (a.r() as f32 * inv + b.r() as f32 * t).round() as u8,
        (a.g() as f32 * inv + b.g() as f32 * t).round() as u8,
        (a.b() as f32 * inv + b.b() as f32 * t).round() as u8,
        a.a(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_quadratic_formula_with_fraction_sqrt_and_scripts() {
        let nodes = parse_math(r"x = \frac{-b \pm \sqrt{b^2 - 4ac}}{2a}");
        assert!(nodes.len() >= 3);
        assert!(matches!(&nodes[0], MathNode::Symbol { text, .. } if text == "x"));
        assert!(matches!(&nodes[1], MathNode::Symbol { text, .. } if text == "="));
        let MathNode::Frac {
            num, den, has_bar, ..
        } = &nodes[2]
        else {
            panic!("expected Frac, got {:?}", nodes[2]);
        };
        assert!(*has_bar);
        assert!(num.iter().any(|n| matches!(n, MathNode::Sqrt { .. })));
        assert_eq!(den.len(), 2);
    }

    #[test]
    fn parses_big_op_limits_matrix_and_cases() {
        let sum_nodes = parse_math(r"\sum_{n=1}^{\infty} \frac{1}{n^2} = \frac{\pi^2}{6}");
        assert!(matches!(
            &sum_nodes[0],
            MathNode::Scripts {
                base,
                sub: Some(_),
                sup: Some(_),
                ..
            } if matches!(base.as_ref(), MathNode::BigOp { symbol, .. } if symbol == "∑")
        ));

        let mat_nodes = parse_math(r"\begin{pmatrix} a & b \\ c & d \end{pmatrix}");
        let MathNode::Matrix {
            rows, left, right, ..
        } = &mat_nodes[0]
        else {
            panic!("expected Matrix");
        };
        assert_eq!(*left, DelimKind::LParen);
        assert_eq!(*right, DelimKind::RParen);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].len(), 2);
        assert_eq!(rows[1].len(), 2);

        let cases_nodes =
            parse_math(r"f(x) = \begin{cases} x^2 & \text{if } x \ge 0 \\ -x & \text{otherwise} \end{cases}");
        assert!(cases_nodes.iter().any(|n| matches!(
            n,
            MathNode::Matrix {
                left: DelimKind::LBrace,
                right: DelimKind::None,
                rows,
                ..
            } if rows.len() == 2
        )));
    }

    #[test]
    fn parses_blackboard_bold_accents_and_left_right_delimiters() {
        let nodes = parse_math(r"\forall x \in \mathbb{R}, \left\| \vec{x} \right\| \ge 0");
        assert!(nodes.iter().any(|n| matches!(
            n,
            MathNode::Styled {
                style: MathFontStyle::Blackboard,
                ..
            }
        )));
        assert!(nodes.iter().any(|n| matches!(
            n,
            MathNode::Delimited {
                left: DelimKind::DoublePipe,
                right: DelimKind::DoublePipe,
                ..
            }
        )));
        assert_eq!(to_blackboard_bold('R'), 'ℝ');
        assert_eq!(to_blackboard_bold('Z'), 'ℤ');
    }

    #[test]
    fn headless_layout_produces_positive_metrics_for_complex_formulas() {
        let ctx = egui::Context::default();
        let formulas = [
            r"E = mc^2",
            r"x = \frac{-b \pm \sqrt{b^2 - 4ac}}{2a}",
            r"\int_{-\infty}^{\infty} e^{-x^2}\,dx = \sqrt{\pi}",
            r"\begin{bmatrix} 1 & 0 \\ 0 & 1 \end{bmatrix}",
            r"\sqrt[3]{\overline{x} + \hat{y} + \vec{z}} + \binom{n}{k}",
            r"\begin{aligned} a &= b + c \\ d &= e - f \end{aligned}",
        ];
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            for f in formulas {
                let disp = layout_math(ui, f, 18.0, true, Color32::WHITE, ThemeMode::Dark);
                assert!(disp.width > 10.0, "expected width > 10 for {f}");
                assert!(disp.height() > 14.0, "expected height > 14 for {f}");
                let inl = layout_math(ui, f, 15.0, false, Color32::BLACK, ThemeMode::Light);
                assert!(inl.width > 8.0, "expected inline width > 8 for {f}");
                assert!(inl.height() > 12.0, "expected inline height > 12 for {f}");
            }
        });
        out.textures_delta.clear();
    }
}
