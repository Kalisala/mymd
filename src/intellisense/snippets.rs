#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnippetDef {
    pub label: &'static str,
    pub detail: &'static str,
    pub insert_text: &'static str,
    pub cursor_offset_chars: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LanguageDef {
    pub id: &'static str,
    pub description: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CalloutDef {
    pub kind: &'static str,
    pub description: &'static str,
    pub insert_text: &'static str,
    pub cursor_offset_chars: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmojiDef {
    pub shortcode: &'static str,
    pub emoji: &'static str,
    pub description: &'static str,
}

pub const SLASH_SNIPPETS: &[SnippetDef] = &[
    SnippetDef {
        label: "/h1",
        detail: "Heading level 1",
        insert_text: "# ",
        cursor_offset_chars: 2,
    },
    SnippetDef {
        label: "/h2",
        detail: "Heading level 2",
        insert_text: "## ",
        cursor_offset_chars: 3,
    },
    SnippetDef {
        label: "/h3",
        detail: "Heading level 3",
        insert_text: "### ",
        cursor_offset_chars: 4,
    },
    SnippetDef {
        label: "/h4",
        detail: "Heading level 4",
        insert_text: "#### ",
        cursor_offset_chars: 5,
    },
    SnippetDef {
        label: "/h5",
        detail: "Heading level 5",
        insert_text: "##### ",
        cursor_offset_chars: 6,
    },
    SnippetDef {
        label: "/h6",
        detail: "Heading level 6",
        insert_text: "###### ",
        cursor_offset_chars: 7,
    },
    SnippetDef {
        label: "/table",
        detail: "Markdown 2-column table",
        insert_text: "| Column 1 | Column 2 |\n| --- | --- |\n|  |  |",
        cursor_offset_chars: 40,
    },
    SnippetDef {
        label: "/code",
        detail: "Fenced code block",
        insert_text: "```\n\n```",
        cursor_offset_chars: 4,
    },
    SnippetDef {
        label: "/mermaid",
        detail: "Mermaid diagram block",
        insert_text: "```mermaid\nflowchart TD\n    A[Start] --> B[End]\n```",
        cursor_offset_chars: 11,
    },
    SnippetDef {
        label: "/flowchart",
        detail: "Mermaid flowchart block",
        insert_text: "```mermaid\nflowchart LR\n    A[Start] --> B{Decision}\n    B -->|Yes| C[Done]\n    B -->|No| A\n```",
        cursor_offset_chars: 11,
    },
    SnippetDef {
        label: "/sequence",
        detail: "Mermaid sequence diagram block",
        insert_text: "```mermaid\nsequenceDiagram\n    participant A as Alice\n    participant B as Bob\n    A->>B: Hello!\n    B-->>A: Hi!\n```",
        cursor_offset_chars: 11,
    },
    SnippetDef {
        label: "/todo",
        detail: "Task list checkbox",
        insert_text: "- [ ] ",
        cursor_offset_chars: 6,
    },
    SnippetDef {
        label: "/quote",
        detail: "Blockquote",
        insert_text: "> ",
        cursor_offset_chars: 2,
    },
    SnippetDef {
        label: "/callout",
        detail: "GitHub NOTE callout",
        insert_text: "> [!NOTE]\n> ",
        cursor_offset_chars: 12,
    },
    SnippetDef {
        label: "/link",
        detail: "Markdown link",
        insert_text: "[]()",
        cursor_offset_chars: 1,
    },
    SnippetDef {
        label: "/image",
        detail: "Markdown image",
        insert_text: "![]()",
        cursor_offset_chars: 2,
    },
    SnippetDef {
        label: "/hr",
        detail: "Horizontal rule",
        insert_text: "---\n",
        cursor_offset_chars: 4,
    },
    SnippetDef {
        label: "/details",
        detail: "Collapsible details section",
        insert_text: "<details>\n<summary>Details</summary>\n\n\n</details>",
        cursor_offset_chars: 38,
    },
];

pub const EXPLICIT_EXTRA_SNIPPETS: &[SnippetDef] = &[
    SnippetDef {
        label: "bold",
        detail: "Bold text (**text**)",
        insert_text: "****",
        cursor_offset_chars: 2,
    },
    SnippetDef {
        label: "italic",
        detail: "Italic text (*text*)",
        insert_text: "**",
        cursor_offset_chars: 1,
    },
    SnippetDef {
        label: "inline-code",
        detail: "Inline code (`code`)",
        insert_text: "``",
        cursor_offset_chars: 1,
    },
    SnippetDef {
        label: "strikethrough",
        detail: "Strikethrough text (~~text~~)",
        insert_text: "~~~~",
        cursor_offset_chars: 2,
    },
    SnippetDef {
        label: "footnote",
        detail: "Footnote reference ([^label])",
        insert_text: "[^]",
        cursor_offset_chars: 2,
    },
];

pub const CODE_LANGUAGES: &[LanguageDef] = &[
    LanguageDef {
        id: "rust",
        description: "Rust",
    },
    LanguageDef {
        id: "python",
        description: "Python",
    },
    LanguageDef {
        id: "javascript",
        description: "JavaScript",
    },
    LanguageDef {
        id: "typescript",
        description: "TypeScript",
    },
    LanguageDef {
        id: "bash",
        description: "Bash / Shell",
    },
    LanguageDef {
        id: "powershell",
        description: "PowerShell",
    },
    LanguageDef {
        id: "json",
        description: "JSON",
    },
    LanguageDef {
        id: "toml",
        description: "TOML",
    },
    LanguageDef {
        id: "yaml",
        description: "YAML",
    },
    LanguageDef {
        id: "sql",
        description: "SQL",
    },
    LanguageDef {
        id: "html",
        description: "HTML",
    },
    LanguageDef {
        id: "css",
        description: "CSS",
    },
    LanguageDef {
        id: "c",
        description: "C",
    },
    LanguageDef {
        id: "cpp",
        description: "C++",
    },
    LanguageDef {
        id: "go",
        description: "Go",
    },
    LanguageDef {
        id: "java",
        description: "Java",
    },
    LanguageDef {
        id: "markdown",
        description: "Markdown",
    },
    LanguageDef {
        id: "mermaid",
        description: "Mermaid diagram",
    },
    LanguageDef {
        id: "diff",
        description: "Unified diff",
    },
    LanguageDef {
        id: "dockerfile",
        description: "Dockerfile",
    },
];

pub const CALLOUT_KINDS: &[CalloutDef] = &[
    CalloutDef {
        kind: "NOTE",
        description: "Useful information that users should know",
        insert_text: "NOTE]\n> ",
        cursor_offset_chars: 8,
    },
    CalloutDef {
        kind: "TIP",
        description: "Helpful advice for doing things better or more easily",
        insert_text: "TIP]\n> ",
        cursor_offset_chars: 7,
    },
    CalloutDef {
        kind: "IMPORTANT",
        description: "Key information users need to know to achieve their goal",
        insert_text: "IMPORTANT]\n> ",
        cursor_offset_chars: 13,
    },
    CalloutDef {
        kind: "WARNING",
        description: "Urgent info that needs immediate user attention",
        insert_text: "WARNING]\n> ",
        cursor_offset_chars: 11,
    },
    CalloutDef {
        kind: "CAUTION",
        description: "Advises about risks or negative outcomes of certain actions",
        insert_text: "CAUTION]\n> ",
        cursor_offset_chars: 11,
    },
];

pub const EMOJI_SHORTCODES: &[EmojiDef] = &[
    EmojiDef {
        shortcode: ":check:",
        emoji: "✅",
        description: "Check mark",
    },
    EmojiDef {
        shortcode: ":x:",
        emoji: "❌",
        description: "Cross mark",
    },
    EmojiDef {
        shortcode: ":rocket:",
        emoji: "🚀",
        description: "Rocket",
    },
    EmojiDef {
        shortcode: ":bulb:",
        emoji: "💡",
        description: "Light bulb",
    },
    EmojiDef {
        shortcode: ":warning:",
        emoji: "⚠️",
        description: "Warning sign",
    },
    EmojiDef {
        shortcode: ":fire:",
        emoji: "🔥",
        description: "Fire",
    },
    EmojiDef {
        shortcode: ":bug:",
        emoji: "🐛",
        description: "Bug",
    },
    EmojiDef {
        shortcode: ":sparkles:",
        emoji: "✨",
        description: "Sparkles",
    },
    EmojiDef {
        shortcode: ":memo:",
        emoji: "📝",
        description: "Memo",
    },
    EmojiDef {
        shortcode: ":link:",
        emoji: "🔗",
        description: "Link",
    },
    EmojiDef {
        shortcode: ":wrench:",
        emoji: "🔧",
        description: "Wrench",
    },
    EmojiDef {
        shortcode: ":package:",
        emoji: "📦",
        description: "Package",
    },
    EmojiDef {
        shortcode: ":tada:",
        emoji: "🎉",
        description: "Party popper",
    },
    EmojiDef {
        shortcode: ":eyes:",
        emoji: "👀",
        description: "Eyes",
    },
    EmojiDef {
        shortcode: ":thumbsup:",
        emoji: "👍",
        description: "Thumbs up",
    },
    EmojiDef {
        shortcode: ":thumbsdown:",
        emoji: "👎",
        description: "Thumbs down",
    },
    EmojiDef {
        shortcode: ":star:",
        emoji: "⭐",
        description: "Star",
    },
    EmojiDef {
        shortcode: ":heart:",
        emoji: "❤️",
        description: "Red heart",
    },
    EmojiDef {
        shortcode: ":zap:",
        emoji: "⚡",
        description: "High voltage",
    },
    EmojiDef {
        shortcode: ":lock:",
        emoji: "🔒",
        description: "Locked",
    },
    EmojiDef {
        shortcode: ":unlock:",
        emoji: "🔓",
        description: "Unlocked",
    },
    EmojiDef {
        shortcode: ":book:",
        emoji: "📖",
        description: "Open book",
    },
    EmojiDef {
        shortcode: ":bookmark:",
        emoji: "🔖",
        description: "Bookmark",
    },
    EmojiDef {
        shortcode: ":clock:",
        emoji: "🕒",
        description: "Clock",
    },
    EmojiDef {
        shortcode: ":calendar:",
        emoji: "📅",
        description: "Calendar",
    },
    EmojiDef {
        shortcode: ":magnifying_glass:",
        emoji: "🔍",
        description: "Magnifying glass",
    },
    EmojiDef {
        shortcode: ":mag:",
        emoji: "🔍",
        description: "Magnifying glass",
    },
    EmojiDef {
        shortcode: ":hammer:",
        emoji: "🔨",
        description: "Hammer",
    },
    EmojiDef {
        shortcode: ":gear:",
        emoji: "⚙️",
        description: "Gear",
    },
    EmojiDef {
        shortcode: ":shield:",
        emoji: "🛡️",
        description: "Shield",
    },
    EmojiDef {
        shortcode: ":pushpin:",
        emoji: "📌",
        description: "Pushpin",
    },
    EmojiDef {
        shortcode: ":clipboard:",
        emoji: "📋",
        description: "Clipboard",
    },
    EmojiDef {
        shortcode: ":chart:",
        emoji: "📊",
        description: "Bar chart",
    },
    EmojiDef {
        shortcode: ":folder:",
        emoji: "📁",
        description: "Folder",
    },
    EmojiDef {
        shortcode: ":file:",
        emoji: "📄",
        description: "Page facing up",
    },
    EmojiDef {
        shortcode: ":computer:",
        emoji: "💻",
        description: "Laptop computer",
    },
    EmojiDef {
        shortcode: ":globe:",
        emoji: "🌐",
        description: "Globe with meridians",
    },
    EmojiDef {
        shortcode: ":bell:",
        emoji: "🔔",
        description: "Bell",
    },
    EmojiDef {
        shortcode: ":megaphone:",
        emoji: "📢",
        description: "Loudspeaker",
    },
    EmojiDef {
        shortcode: ":construction:",
        emoji: "🚧",
        description: "Construction",
    },
    EmojiDef {
        shortcode: ":white_check_mark:",
        emoji: "✅",
        description: "White heavy check mark",
    },
    EmojiDef {
        shortcode: ":heavy_plus_sign:",
        emoji: "➕",
        description: "Plus sign",
    },
    EmojiDef {
        shortcode: ":question:",
        emoji: "❓",
        description: "Question mark",
    },
    EmojiDef {
        shortcode: ":exclamation:",
        emoji: "❗",
        description: "Exclamation mark",
    },
    EmojiDef {
        shortcode: ":100:",
        emoji: "💯",
        description: "Hundred points",
    },
    EmojiDef {
        shortcode: ":clap:",
        emoji: "👏",
        description: "Clapping hands",
    },
    EmojiDef {
        shortcode: ":thinking:",
        emoji: "🤔",
        description: "Thinking face",
    },
    EmojiDef {
        shortcode: ":coffee:",
        emoji: "☕",
        description: "Hot beverage",
    },
    EmojiDef {
        shortcode: ":crab:",
        emoji: "🦀",
        description: "Crab",
    },
    EmojiDef {
        shortcode: ":snake:",
        emoji: "🐍",
        description: "Snake",
    },
    EmojiDef {
        shortcode: ":ship:",
        emoji: "🚢",
        description: "Ship",
    },
];
