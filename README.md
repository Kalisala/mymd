<p align="center">
  <img src="assets/icon.svg" width="72" height="72" alt="MyMD logo">
</p>

<h1 align="center">MyMD</h1>

<p align="center">
  A fast, pure-Rust desktop Markdown viewer, editor, diagram studio, and structured-data workspace built with <code>egui</code> / <code>eframe</code>.
</p>

<p align="center">
  <img alt="Version" src="https://img.shields.io/badge/version-0.9.0-blue">
  <img alt="Rust Edition" src="https://img.shields.io/badge/Rust-2024-orange">
  <img alt="License" src="https://img.shields.io/badge/license-MIT-green">
</p>

---

## Highlights

### Markdown Editor & Live Preview
- **Multi-File Tabs, Hot Exit & Single-Instance Window**: Open multiple files in a reorderable tab strip with path deduplication, automatic parent-folder title disambiguation, middle-click/context-menu tab actions, and an overflow tab switcher. **Hot Exit** automatically backs up unsaved edits and untitled tabs (`session.json` + atomic `backups/*.bak`) with zero exit prompts and lazy restore on relaunch (plus external-edit conflict detection). Double-clicking files in Explorer or opening hits from MyMagni forwards them directly into the running window via named-pipe IPC (`--new-window` to opt out). Background tabs evict heavy layout/preview caches and share a 64 MB undo budget, with a confirmation guard for files over 10 MB.
- **Flexible Layouts**: Switch seamlessly between **Editor**, **Split**, and **Preview** modes with synchronized scrolling and a resizable split pane.
- **Rich Markdown Rendering**: Headings, collapsible **Outline** panel, interactive task-list checkboxes (clicking in Preview toggles `- [ ]` / `- [x]` directly in source), GitHub-style callouts (`[!NOTE]`, `[!TIP]`, `[!IMPORTANT]`, `[!WARNING]`, `[!CAUTION]`), interlaced tables, local & remote images, and syntax-highlighted fenced code blocks.
- **Inline HTML**: The README-style HTML subset renders in Preview and PDF export: `<p>`/`<div>`/`<center>` and `<h1>`–`<h6>` with `align`, sized `<img>`, links, `<br>`, `<hr>`, and text tags such as `<b>`, `<code>` and `<kbd>` (also inside Markdown paragraphs). Unsupported tags still show as source. **Remote images** (e.g. shields.io badges) load through the system `curl` once **Load Remote Images** is turned on (click any remote-image placeholder, or use the Preview context menu); it is off by default, so opening a file makes no network requests.
- **Footnotes**: Clickable superscript footnote references with rich hover tooltip previews, jump-to-definition, and jump-back navigation.
- **Pure-Rust LaTeX Math**: Inline (`$...$`) and display (`$$...$$`) math rendering without external runtimes or WebViews.
- **Pure-Rust Export to PDF**: Direct PDF generation with vector text, repeating multi-page table headers, math, footnotes, and composited Mermaid diagrams and images.
- **File Tree Sidebar with Live Watching**: A **Files** / **Outline** sidebar whose tree starts at the open file's folder, with a path bar to jump to any folder, right-click **Focus Folder** to navigate down into subfolders, horizontal scrolling, and an async recursive wildcard filter (`*` and `?`) scoped to the focused folder with relative-path grouping. A native `ReadDirectoryChangesW` watcher (idle at zero CPU, debounced, paused while the tree is hidden) keeps it current. New file / folder, inline rename, delete to Recycle Bin, Reveal in Explorer, and Copy Path; renames and deletes keep the open document and recent files in sync.
- **Bidirectional Navigation**: Right-click to **Reveal in Preview** / **Reveal in Source** with animated target highlighting.

### Power-User Code & Text Editing
- **Multi-Cursor & Rectangular Selection**:
  - **`Alt + Drag` straight downward**: Creates synchronized blinking multi-cursors across lines.
  - **`Alt + Drag` across an area** (or **`Alt + Shift + Arrows`**): Visual-row rectangular/box selection supporting `Tab` indent, `Shift+Tab` outdent, `Delete`/`Backspace`, typing replacement, `Enter`, copy/cut, and row-by-row paste.
  - **`Ctrl + Click` / `Ctrl + Drag` / `Ctrl + D` / `Ctrl + Alt + ↑/↓`**: Add/toggle arbitrary carets, disjoint selections, or next matching word occurrences.
- **Code Editing Commands**: Smart `Tab` / `Shift+Tab` indentation (auto-detecting tabs vs. spaces per file), `Ctrl+/` line & block comment toggling, `Alt+↑` / `Alt+↓` line moving, `Ctrl+Shift+D` line duplication, auto-indenting `Enter`, closing-bracket alignment, bracket & quote auto-close (type-over, pair delete, wrap selection; toggleable), and `Ctrl+G` Go to Line (`line` or `line:col`).
- **Bracket Matching & Block Guides**: Matching-pair outlines, unmatched brackets in the danger color, and a block guide line plus gutter bar for the block around the caret (wrap-aware). Python and YAML use indentation blocks. `Ctrl+Shift+\` jumps to the matching bracket; `Ctrl+Shift+M` selects outward from bracket contents to whole pairs (and indentation blocks). Brackets in strings and comments are ignored.
- **Find & Replace**: Incremental search (`Ctrl+F` / `Ctrl+H`) with case-sensitive, whole-word, replace, replace-all (single atomic undo), and high-contrast hit rows.
- **Visual Line Diff & Atomic Undo**: Live gutter & background diff indicators against the last-saved baseline, diff-based memory-efficient undo/redo, and crash-safe saving that preserves UTF-8 BOM and `CRLF`/`LF` line endings.
- **Text Encodings**: Opens UTF-8, UTF-16 (LE/BE, with or without BOM) and legacy Windows code pages (Big5, GBK, Shift-JIS, EUC-KR, Windows-125x) with automatic detection, and saves back in the same encoding byte-for-byte. The status bar shows the encoding, with **Reopen with Encoding** and **Save as UTF-8**; if an edit adds characters the encoding can't store, saving offers UTF-8 instead. Conversion uses Windows' own code-page tables, so no encoding tables are bundled.
- **File & Text Compare**: Side-by-Side and Unified diff views comparing the active document against another file, its saved version, or the clipboard (also reachable from the File Tree context menu), with intraline word highlighting, `Changes Only` context folding, `Ignore Whitespace`, overview minimap, hunk navigation (`F7` / `Shift+F7`), per-hunk Apply to Current (atomic undo), and unified `.patch` copy.
- **IntelliSense & Drag-and-Drop**: Trigger completions with `Ctrl+Space` or `/`, `[`, `#`, `:`, `` ``` `` (headings, relative file paths, emojis, code languages, Markdown snippets). Drop `.md`/text files to open them or drop images (`.png`, `.jpg`, `.svg`, `.webp`) to insert relative Markdown image links.

### Pure-Rust Mermaid Diagrams
- Built-in pure-Rust Mermaid compiler and SVG renderer (`mermaid-svg`) with **25 diagram templates** across Flow & Behavior, Architecture & Data, Planning & Hierarchy, and Charts & Metrics (including Flowchart, Sequence, Class, State, ER, Gantt, Pie, Mindmap, GitGraph, C4, Architecture, ZenUML, XYChart, Sankey, Treemap, Ishikawa, and **TreeView**).
- Built-in themes (`default`, `dark`, `forest`, `neutral`, `base`), custom color styling modal, `%%{init: ...}%%` directive embedding, detail tiling for crisp zoom, and **Export as SVG**.

### Structured Data & Source Code Files
- **Structured Data Views** for **JSON**, **XML**, and **CSV/TSV**:
  - Interactive **Tree**, **Diagram** (with focused windows for large schemas), and sortable **Table** views.
  - **Pretty-Print**, **Minify**, and **Validate** with clickable line/column diagnostics and bidirectional source reveal.
- **21 Syntax-Highlighted Code Languages**: Rust, Python, JavaScript, TypeScript, Go, C, C++, C#, Java, Kotlin, Swift, HTML, CSS, SCSS, SQL, Shell, PowerShell, Batch, YAML, TOML, and INI (plus Markdown, Mermaid, JSON, XML, CSV/TSV, and Plain Text).

### Typography, Themes & Localization
- **Independent System Font Switching**:
  - **Edit Area**: Restricted strictly to equal-width (monospace) system fonts verified from SFNT `cmap`/`hhea`/`hmtx` tables.
  - **Preview Area**: Supports any usable installed system text font (with automatic bold face pairing), in-memory monochrome bitmap stripping so outline tinting always works, and automatic visual-height + vertical-metric baseline normalization against inline code pills.
- **8 Built-In Themes + Custom JSON Themes**: `One Dark`, `Catppuccin Mocha`, `Tokyo Night`, `Dracula`, `Nord`, `GitHub Light`, `Catppuccin Latte`, and `Solarized Light`, plus JSON theme import/export and native Windows DWM dark/light titlebar synchronization.
- **8 Shipped Locales & Full RTL / BiDi Support**: English (`en`), Traditional Chinese (`zh-TW`), Japanese (`ja`), Spanish (`es`), French (`fr`), German (`de`), Arabic (`ar`), and Hebrew (`he`), backed by externalizable TOML locale files, with dual-axis BiDi text shaping, mirrored RTL chrome and icons, per-tab content direction (`Auto` / `LTR` / `RTL`), and RTL-aware preview, HTML/PDF export, Mermaid, and selection/copy.

### Lightweight Native Packaging & Auto-Updates
- **Single-Binary Release**: Static CRT, `opt-level = "z"`, fat LTO, and stripped symbols keep the Windows executable around ~3.4 MB MSI.
- **Non-Blocking Auto-Updater**: Windows-native WinHTTP updater checking GitHub Releases with SHA-256 verification, OLE/MSI header validation, quiet status-bar feedback, and a pure-Rust handoff installer helper.

---

## Keyboard Shortcuts

| Category | Shortcut | Action |
| :--- | :--- | :--- |
| **File** | `Ctrl+N` / `Ctrl+O` | New tab / Open file(s) |
| | `Ctrl+S` / `Ctrl+Shift+S` | Save / Save As |
| | `Ctrl+Shift+E` | Export Preview as PDF |
| **Tabs** | `Ctrl+W` / `Ctrl+Shift+T` | Close active tab / Reopen closed tab |
| | `Ctrl+Tab` / `Ctrl+Shift+Tab` | Next / Previous tab (`Ctrl+PageDown` / `Ctrl+PageUp` also supported) |
| | `Ctrl+1`…`Ctrl+9` | Jump to tab 1–8 / last tab |
| **Formatting (Markdown)** | `Ctrl+B` / `Ctrl+I` / `Ctrl+K` | Bold / Italic / Link |
| **Navigation & Search** | `Ctrl+F` / `Ctrl+H` | Find / Replace |
| | `Ctrl+G` | Go to Line (`line` or `line:col`) |
| | `Ctrl+Shift+R` | Reveal cursor in Preview / Tree / Diagram / Table |
| | `Ctrl+Shift+F` | Pretty-Print JSON / XML |
| **Compare** | `F7` / `Shift+F7` | Next / Previous change (`Alt+F5` / `Alt+Shift+F5` also supported) |
| | `Esc` | Close Compare view |
| **Multi-Cursor & Box** | `Alt + Drag` (downward) | Create synchronized vertical multi-cursors |
| | `Alt + Drag` (area) / `Alt+Shift+Arrows` | Rectangular (column/box) selection |
| | `Ctrl + Click` / `Ctrl + Drag` | Add/toggle caret or disjoint selection |
| | `Ctrl+D` / `Ctrl+Alt+↑/↓` | Select next occurrence / add cursor above or below |
| **Code Editing** | `Tab` / `Shift+Tab` | Indent / Outdent |
| | `Ctrl+/` | Toggle line or block comment |
| | `Alt+↑` / `Alt+↓` | Move line(s) up / down |
| | `Ctrl+Shift+D` | Duplicate line(s) below |
| | `Ctrl+Shift+\` | Go to matching bracket |
| | `Ctrl+Shift+M` | Select to bracket (repeat to expand) |
| | `Ctrl+Space` | Trigger IntelliSense completions |
| **Zoom** | `Ctrl++` / `Ctrl+-` / `Ctrl+0` | Zoom in / Zoom out / Reset (`Ctrl + Scroll` also supported) |

---

## Building from Source

### Prerequisites
- **Rust toolchain** (Edition 2024, latest stable `rustc` & `cargo`).
- On Windows x64, `.cargo/config.toml` targets `+crt-static,+sse4.2,+popcnt,+cmpxchg16b`.
- Optional (for Windows MSI packaging): [WiX Toolset v4+](https://wixtoolset.org/) (`dotnet tool install --global wix`).

### Run & Test

```powershell
# Run in debug mode
cargo run

# Run the full test suite
cargo test

# Build optimized release binary
cargo build --release
```

### Build & Publish Windows MSI Installer

```powershell
# Build MSI and SHA-256 metadata locally
.\wix\build-msi.ps1 -Build -Arch x64 -Notes "Release notes here"

# Build and publish directly to a GitHub Release via GitHub CLI (`gh`)
.\wix\build-msi.ps1 -Build -Arch x64 -Notes "Release notes here" -Publish
```

Outputs `target\wix\mymd-<version>-x86_64.msi` and its accompanying SHA-256 metadata manifest `mymd-<version>-x86_64.msi.json`. With `-Publish`, both files are uploaded to the `v<version>` GitHub Release (pass `-Tag <tag> -Clobber` to update an existing release, or `-Draft` / `-Prerelease` as needed).

You can also push a version tag (`git tag v<version> && git push origin v<version>`) or trigger `.github/workflows/release.yml` manually to build and publish the MSI on GitHub Actions.

---

## Configuration & User Data

MyMD stores settings, custom themes, and custom locale files under the platform config directory (on Windows: `%APPDATA%\mymd\`):

- `config.json` — theme, locale, editor/preview fonts, zoom, layout, recent files, Mermaid styling, and optional `update_feed_url` override.
- `themes/` — imported/custom `.json` theme palettes.
- `locales/` — exported/custom `.toml` translation overrides.

---

## Project Structure

```text
mymd/
├── assets/               # App icon and SVG UI icons
├── locales/              # Built-in TOML locales (en, zh-TW, ja, es, fr, de, ar, he)
├── src/
│   ├── app.rs            # Main eframe application shell & global shortcuts
│   ├── config.rs         # Persistent JSON configuration & recent files
│   ├── dnd.rs            # File & image drag-and-drop handling
│   ├── document.rs       # Document model, heading extraction, crash-safe save
│   ├── fonts.rs          # System font catalog, SFNT metrics & normalization
│   ├── i18n.rs           # Localization loader & formatter
│   ├── theme.rs          # Built-in/custom palettes & Windows DWM titlebar sync
│   ├── toolbar.rs        # Top toolbar, menus, font/theme pickers, status bar
│   ├── compare/          # Side-by-side & unified diff engine, intraline spans, virtualized view
│   ├── file_tree/        # Sidebar file tree, native folder watcher & file operations
│   ├── editor/           # Highlighter, multi-cursor, rect select, code edit, find, diff, undo
│   ├── intellisense/     # Completion engine (paths, headings, emojis, snippets)
│   ├── preview/          # Markdown AST/renderer, LaTeX math, Mermaid, PDF export
│   ├── structured/       # JSON/XML/CSV parsers & Tree/Diagram/Table views
│   └── updater/          # WinHTTP updater client & SHA-256 verification
├── vendor/mermaid-svg/   # Pure-Rust Mermaid parser & SVG renderer
└── wix/                  # WiX MSI installer definition, CPU check DLL, build script
```

---

## License

MIT License — see [LICENSE](LICENSE) and [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt).

Created in [T3 Code](https://t3.codes).
