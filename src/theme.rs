use std::path::{Path, PathBuf};

use crate::model::{
    EditorColors, PopupColors, PreviewColors, RgbColor, ThemeMode, ThemePalette, UiColors,
};

const fn rgb(r: u8, g: u8, b: u8) -> RgbColor {
    RgbColor::rgb(r, g, b)
}

/// Manages built-in and user-defined Markdown editor/preview themes.
#[derive(Debug, Clone)]
pub struct ThemeRegistry {
    themes: Vec<ThemePalette>,
}

impl Default for ThemeRegistry {
    fn default() -> Self {
        Self::new_with_builtins()
    }
}

impl ThemeRegistry {
    /// Create a registry pre-populated with all 8 built-in dark and light themes.
    pub fn new_with_builtins() -> Self {
        Self {
            themes: vec![
                one_dark(),
                catppuccin_mocha(),
                tokyo_night(),
                dracula(),
                nord(),
                github_light(),
                catppuccin_latte(),
                solarized_light(),
            ],
        }
    }

    /// Load custom `*.json` themes from `dir`, returning human-readable warnings for invalid files.
    pub fn load_custom_themes_from(&mut self, dir: &Path) -> Vec<String> {
        let mut warnings = Vec::new();
        if !dir.exists() {
            return warnings;
        }

        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(err) => {
                warnings.push(format!(
                    "Failed to read custom themes directory {}: {err}",
                    dir.display()
                ));
                return warnings;
            }
        };

        let mut json_paths = Vec::new();
        for entry in entries {
            match entry {
                Ok(entry) => {
                    let path = entry.path();
                    if path.is_file()
                        && path
                            .extension()
                            .and_then(|ext| ext.to_str())
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
                    {
                        json_paths.push(path);
                    }
                }
                Err(err) => warnings.push(format!(
                    "Failed to inspect entry in {}: {err}",
                    dir.display()
                )),
            }
        }
        json_paths.sort();

        for path in json_paths {
            let contents = match std::fs::read_to_string(&path) {
                Ok(contents) => contents,
                Err(err) => {
                    warnings.push(format!(
                        "Failed to read theme file {}: {err}",
                        path.display()
                    ));
                    continue;
                }
            };

            if let Err(err) = self.import_theme_json(&contents) {
                warnings.push(format!(
                    "Failed to load theme file {}: {err}",
                    path.display()
                ));
            }
        }

        warnings
    }

    /// Return all registered themes in display order.
    pub fn all(&self) -> &[ThemePalette] {
        &self.themes
    }

    /// Look up a theme by ID, falling back to `"one-dark"` or the first available theme.
    pub fn get(&self, id: &str) -> &ThemePalette {
        self.themes
            .iter()
            .find(|theme| theme.id == id)
            .or_else(|| self.themes.iter().find(|theme| theme.id == "one-dark"))
            .unwrap_or_else(|| &self.themes[0])
    }

    /// Return the target theme ID when toggling between dark and light modes.
    pub fn toggle_mode_target(&self, current_id: &str) -> &str {
        let current = self.get(current_id);
        match current.mode {
            ThemeMode::Dark => self
                .themes
                .iter()
                .find(|theme| theme.id == "github-light")
                .or_else(|| {
                    self.themes
                        .iter()
                        .find(|theme| theme.mode == ThemeMode::Light)
                })
                .map(|theme| theme.id.as_str())
                .unwrap_or("github-light"),
            ThemeMode::Light => self
                .themes
                .iter()
                .find(|theme| theme.id == "one-dark")
                .or_else(|| {
                    self.themes
                        .iter()
                        .find(|theme| theme.mode == ThemeMode::Dark)
                })
                .map(|theme| theme.id.as_str())
                .unwrap_or("one-dark"),
        }
    }

    /// Parse and validate a theme JSON payload, inserting or replacing by `id`.
    pub fn import_theme_json(&mut self, json: &str) -> Result<String, String> {
        let palette: ThemePalette =
            serde_json::from_str(json).map_err(|err| format!("Invalid theme JSON: {err}"))?;

        if palette.id.trim().is_empty() {
            return Err("Theme 'id' must not be empty".to_owned());
        }
        if palette.name.trim().is_empty() {
            return Err("Theme 'name' must not be empty".to_owned());
        }

        let id = palette.id.clone();
        if let Some(existing) = self.themes.iter_mut().find(|theme| theme.id == id) {
            *existing = palette;
        } else {
            self.themes.push(palette);
        }

        Ok(id)
    }

    /// Serialize an exact registered theme ID to pretty-printed JSON.
    pub fn export_theme_json(&self, id: &str) -> Result<String, String> {
        let palette = self
            .themes
            .iter()
            .find(|theme| theme.id == id)
            .ok_or_else(|| format!("Unknown theme id '{id}'"))?;

        serde_json::to_string_pretty(palette)
            .map_err(|err| format!("Failed to serialize theme '{id}': {err}"))
    }

    /// Save a registered theme as `<sanitized_id>.json` inside `dir`.
    pub fn save_custom_theme_to_dir(&self, id: &str, dir: &Path) -> Result<PathBuf, String> {
        let json = self.export_theme_json(id)?;

        std::fs::create_dir_all(dir).map_err(|err| {
            format!(
                "Failed to create themes directory {}: {err}",
                dir.display()
            )
        })?;

        let file_stem = sanitize_theme_filename(id);
        let path = dir.join(format!("{file_stem}.json"));

        std::fs::write(&path, json)
            .map_err(|err| format!("Failed to write theme file {}: {err}", path.display()))?;

        Ok(path)
    }
}

fn sanitize_theme_filename(id: &str) -> String {
    let sanitized: String = id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = sanitized.trim_matches('_');
    if trimmed.is_empty() {
        "custom-theme".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn blend_color32(a: egui::Color32, b: egui::Color32, t: f32) -> egui::Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 { ((x as f32) + ((y as f32) - (x as f32)) * t).round() as u8 };
    egui::Color32::from_rgba_unmultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}

/// Apply the given `ThemePalette` to an `egui::Context`'s global visuals.
pub fn apply_egui_visuals(ctx: &egui::Context, palette: &ThemePalette) {
    // On Windows we apply the native title bar theme directly via DWM
    // (`apply_native_window_theme`), so disable egui's built-in
    // `sync_window_theme` to prevent winit's undocumented
    // `WCA_USEDARKMODECOLORS` from conflicting with DWM caption/text colors.
    #[cfg(target_os = "windows")]
    ctx.options_mut(|opt| opt.sync_window_theme = false);

    let mut visuals = match palette.mode {
        ThemeMode::Dark => {
            ctx.set_theme(egui::Theme::Dark);
            egui::Visuals::dark()
        }
        ThemeMode::Light => {
            ctx.set_theme(egui::Theme::Light);
            egui::Visuals::light()
        }
    };

    let ui = &palette.ui;
    let border_color = ui.border.to_color32();
    let soft_border = border_color.gamma_multiply(0.85);
    let text_primary = ui.text_primary.to_color32();
    let text_muted = ui.text_muted.to_color32();
    let accent = ui.accent.to_color32();
    let hover_bg = ui.hover_bg.to_color32();
    let hover_border = blend_color32(border_color, accent, 0.55);
    let selection_bg = ui.selection_bg.to_color32();

    visuals.panel_fill = ui.bg_panel.to_color32();
    visuals.window_fill = ui.bg_elevated.to_color32();
    visuals.extreme_bg_color = palette.editor.bg.to_color32();
    visuals.faint_bg_color = ui.bg_toolbar.to_color32();
    visuals.code_bg_color = palette.preview.inline_code_bg.to_color32();

    visuals.selection.bg_fill = selection_bg;
    visuals.selection.stroke = egui::Stroke::new(1.0, text_primary);

    visuals.hyperlink_color = accent;
    visuals.override_text_color = Some(text_primary);
    visuals.weak_text_color = Some(text_muted);
    visuals.warn_fg_color = ui.warning.to_color32();
    visuals.error_fg_color = ui.danger.to_color32();

    visuals.window_stroke = egui::Stroke::new(1.0, border_color);
    visuals.window_corner_radius = egui::CornerRadius::same(10);
    visuals.menu_corner_radius = egui::CornerRadius::same(8);
    visuals.window_shadow = match palette.mode {
        ThemeMode::Dark => egui::Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: egui::Color32::from_black_alpha(120),
        },
        ThemeMode::Light => egui::Shadow {
            offset: [0, 6],
            blur: 20,
            spread: 0,
            color: egui::Color32::from_black_alpha(36),
        },
    };
    visuals.popup_shadow = match palette.mode {
        ThemeMode::Dark => egui::Shadow {
            offset: [0, 4],
            blur: 14,
            spread: 0,
            color: egui::Color32::from_black_alpha(96),
        },
        ThemeMode::Light => egui::Shadow {
            offset: [0, 4],
            blur: 12,
            spread: 0,
            color: egui::Color32::from_black_alpha(28),
        },
    };
    visuals.text_cursor.stroke = egui::Stroke::new(2.0, palette.editor.caret.to_color32());

    let widget_radius = egui::CornerRadius::same(6);

    visuals.widgets.noninteractive.bg_fill = ui.bg_panel.to_color32();
    visuals.widgets.noninteractive.weak_bg_fill = ui.bg_toolbar.to_color32();
    visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, border_color);
    visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0, text_muted);
    visuals.widgets.noninteractive.corner_radius = widget_radius;

    visuals.widgets.inactive.bg_fill = ui.bg_elevated.to_color32();
    visuals.widgets.inactive.weak_bg_fill = ui.bg_toolbar.to_color32();
    visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, soft_border);
    visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0, text_primary);
    visuals.widgets.inactive.corner_radius = widget_radius;

    visuals.widgets.hovered.bg_fill = hover_bg;
    visuals.widgets.hovered.weak_bg_fill = hover_bg;
    visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, hover_border);
    visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.0, text_primary);
    visuals.widgets.hovered.corner_radius = widget_radius;

    visuals.widgets.active.bg_fill = selection_bg;
    visuals.widgets.active.weak_bg_fill = selection_bg;
    visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0, accent);
    visuals.widgets.active.fg_stroke = egui::Stroke::new(1.25, text_primary);
    visuals.widgets.active.corner_radius = widget_radius;

    visuals.widgets.open.bg_fill = ui.bg_elevated.to_color32();
    visuals.widgets.open.weak_bg_fill = hover_bg;
    visuals.widgets.open.bg_stroke = egui::Stroke::new(1.0, accent);
    visuals.widgets.open.fg_stroke = egui::Stroke::new(1.0, text_primary);
    visuals.widgets.open.corner_radius = widget_radius;

    ctx.set_visuals(visuals);
    ctx.global_style_mut(|style| {
        let mut scroll = egui::style::ScrollStyle::floating();
        scroll.bar_width = 7.0;
        scroll.bar_inner_margin = 2.0;
        scroll.bar_outer_margin = 2.0;
        style.spacing.scroll = scroll;
    });
}

/// Convert an `RgbColor` to a Win32 `COLORREF` (`0x00BBGGRR`).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn rgb_to_win32_colorref(c: RgbColor) -> u32 {
    (c.r as u32) | ((c.g as u32) << 8) | ((c.b as u32) << 16)
}

/// Synchronize the native OS window title bar with the active `ThemePalette`.
///
/// On Windows 10/11, `winit`'s default `SetWindowCompositionAttribute` path can
/// leave a dark caption background behind light-mode black title text when the
/// OS is in Dark mode and the app starts in Light mode. Setting the documented
/// DWM attributes (`DWMWA_USE_IMMERSIVE_DARK_MODE`, plus Windows 11 caption,
/// text, and border colors) directly ensures the title bar matches the active
/// MyMD theme from the very first visible frame and across runtime switches.
#[cfg(target_os = "windows")]
pub fn apply_native_window_theme<H: raw_window_handle::HasWindowHandle>(
    window: &H,
    palette: &ThemePalette,
) {
    use raw_window_handle::RawWindowHandle;

    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return;
    };
    let hwnd = win32.hwnd.get() as *mut std::ffi::c_void;
    apply_windows_dwm_theme(hwnd, palette);
}

#[cfg(not(target_os = "windows"))]
pub fn apply_native_window_theme<T>(_window: &T, _palette: &ThemePalette) {}

/// Install a lightweight Windows subclass that suppresses:
/// 1. Auto-repeated bare modifier keydowns (`Shift`, `Ctrl`, `Alt` on `WM_KEYDOWN` / `WM_SYSKEYDOWN`
///    with the repeat bit set), which otherwise flood `winit`/`DefWindowProcW`/`egui-winit` at ~30 Hz
///    while holding `Alt`, `Ctrl`, or `Shift` during mouse/keyboard text selection.
/// 2. Bare `Alt` menu-bar activation (`WM_SYSCOMMAND` with `SC_KEYMENU` and `lParam == 0`),
///    preventing Windows from entering a modal menu loop on `Alt` release while keeping
///    `Alt+Space`, `Alt+F4`, `Alt+Tab`, and all `Alt+<key>` shortcuts intact.
#[cfg(target_os = "windows")]
pub fn install_windows_modifier_key_hook<H: raw_window_handle::HasWindowHandle>(
    handle_provider: &H,
) {
    use std::ffi::c_void;

    use raw_window_handle::RawWindowHandle;

    let Ok(window_handle) = handle_provider.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(win32) = window_handle.as_raw() else {
        return;
    };
    let hwnd = win32.hwnd.get() as *mut c_void;

    const WM_NCDESTROY: u32 = 0x0082;
    const WM_KEYDOWN: u32 = 0x0100;
    const WM_SYSKEYDOWN: u32 = 0x0104;
    const WM_SYSCOMMAND: u32 = 0x0112;
    const VK_SHIFT: usize = 0x10;
    const VK_CONTROL: usize = 0x11;
    const VK_MENU: usize = 0x12;
    const VK_LSHIFT: usize = 0xA0;
    const VK_RSHIFT: usize = 0xA1;
    const VK_LCONTROL: usize = 0xA2;
    const VK_RCONTROL: usize = 0xA3;
    const VK_LMENU: usize = 0xA4;
    const VK_RMENU: usize = 0xA5;
    const SC_KEYMENU: usize = 0xF100;
    const KF_REPEAT_MASK: isize = 1 << 30;
    const SUBCLASS_ID: usize = 0x4D59_4D44_414C; // "MYMDAL"

    type SubclassProc = unsafe extern "system" fn(
        hwnd: *mut c_void,
        msg: u32,
        wparam: usize,
        lparam: isize,
        uid_subclass: usize,
        dw_ref_data: usize,
    ) -> isize;

    #[link(name = "comctl32")]
    unsafe extern "system" {
        fn SetWindowSubclass(
            hwnd: *mut c_void,
            pfn_subclass: SubclassProc,
            uid_subclass: usize,
            dw_ref_data: usize,
        ) -> i32;
        fn RemoveWindowSubclass(
            hwnd: *mut c_void,
            pfn_subclass: SubclassProc,
            uid_subclass: usize,
        ) -> i32;
        fn DefSubclassProc(
            hwnd: *mut c_void,
            msg: u32,
            wparam: usize,
            lparam: isize,
        ) -> isize;
    }

    unsafe extern "system" fn modifier_key_subclass_proc(
        hwnd: *mut c_void,
        msg: u32,
        wparam: usize,
        lparam: isize,
        uid_subclass: usize,
        _dw_ref_data: usize,
    ) -> isize {
        if msg == WM_NCDESTROY {
            unsafe {
                let _ = RemoveWindowSubclass(hwnd, modifier_key_subclass_proc, uid_subclass);
                return DefSubclassProc(hwnd, msg, wparam, lparam);
            }
        }
        // Drop auto-repeated bare Shift/Ctrl/Alt keydowns (initial presses still go through so
        // winit updates ModifiersState immediately; combinations like Ctrl+C / Shift+Arrow have
        // a non-modifier wparam and auto-repeat normally).
        if (msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN)
            && (lparam & KF_REPEAT_MASK) != 0
            && matches!(
                wparam,
                VK_SHIFT
                    | VK_CONTROL
                    | VK_MENU
                    | VK_LSHIFT
                    | VK_RSHIFT
                    | VK_LCONTROL
                    | VK_RCONTROL
                    | VK_LMENU
                    | VK_RMENU
            )
        {
            return 0;
        }
        // Prevent bare Alt release from activating a non-existent native menu bar, while
        // preserving Alt+Space (lparam == ' ') and other system commands.
        if msg == WM_SYSCOMMAND && (wparam & 0xFFF0) == SC_KEYMENU && lparam == 0 {
            return 0;
        }
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    }

    unsafe {
        let _ = SetWindowSubclass(hwnd, modifier_key_subclass_proc, SUBCLASS_ID, 0);
    }
}

#[cfg(not(target_os = "windows"))]
pub fn install_windows_modifier_key_hook<T>(_handle_provider: &T) {}

#[cfg(target_os = "windows")]
fn apply_windows_dwm_theme(hwnd: *mut std::ffi::c_void, palette: &ThemePalette) {
    use std::ffi::c_void;
    use std::ptr::null_mut;

    const DWMWA_USE_IMMERSIVE_DARK_MODE_BEFORE_20H1: u32 = 19;
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWA_CAPTION_COLOR: u32 = 35;
    const DWMWA_TEXT_COLOR: u32 = 36;

    const WM_NCACTIVATE: u32 = 0x0086;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_FRAMECHANGED: u32 = 0x0020;

    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: *mut c_void,
            dw_attribute: u32,
            pv_attribute: *const c_void,
            cb_attribute: u32,
        ) -> i32;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetForegroundWindow() -> *mut c_void;
        fn IsWindowVisible(hwnd: *mut c_void) -> i32;
        fn SendMessageW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
        fn SetWindowPos(
            hwnd: *mut c_void,
            hwnd_insert_after: *mut c_void,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            uflags: u32,
        ) -> i32;
    }

    let use_dark: i32 = i32::from(palette.mode == ThemeMode::Dark);
    let caption_color = rgb_to_win32_colorref(palette.ui.bg_toolbar);
    let text_color = rgb_to_win32_colorref(palette.ui.text_primary);
    let border_color = rgb_to_win32_colorref(palette.ui.border);

    unsafe {
        let hr = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&use_dark as *const i32).cast::<c_void>(),
            std::mem::size_of::<i32>() as u32,
        );
        if hr < 0 {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE_BEFORE_20H1,
                (&use_dark as *const i32).cast::<c_void>(),
                std::mem::size_of::<i32>() as u32,
            );
        }

        // Windows 11 (build 22000+) supports explicit caption/text/border colors.
        // Older Windows builds harmlessly return E_INVALIDARG and still honor
        // DWMWA_USE_IMMERSIVE_DARK_MODE above.
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR,
            (&caption_color as *const u32).cast::<c_void>(),
            std::mem::size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TEXT_COLOR,
            (&text_color as *const u32).cast::<c_void>(),
            std::mem::size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&border_color as *const u32).cast::<c_void>(),
            std::mem::size_of::<u32>() as u32,
        );

        let _ = SetWindowPos(
            hwnd,
            null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );

        if IsWindowVisible(hwnd) != 0 {
            if GetForegroundWindow() == hwnd {
                let _ = SendMessageW(hwnd, WM_NCACTIVATE, 0, 0);
                let _ = SendMessageW(hwnd, WM_NCACTIVATE, 1, 0);
            } else {
                let _ = SendMessageW(hwnd, WM_NCACTIVATE, 0, 0);
            }
        }
    }
}

fn one_dark() -> ThemePalette {
    ThemePalette {
        id: "one-dark".to_owned(),
        name: "One Dark".to_owned(),
        mode: ThemeMode::Dark,
        syntect_theme: "base16-ocean.dark".to_owned(),
        ui: UiColors {
            bg_app: rgb(0x21, 0x25, 0x2b),
            bg_panel: rgb(0x28, 0x2c, 0x34),
            bg_toolbar: rgb(0x21, 0x25, 0x2b),
            bg_elevated: rgb(0x2c, 0x31, 0x3c),
            border: rgb(0x3e, 0x44, 0x51),
            text_primary: rgb(0xd7, 0xda, 0xe0),
            text_muted: rgb(0x8e, 0x95, 0xa2),
            accent: rgb(0x61, 0xaf, 0xef),
            accent_text: rgb(0x18, 0x1a, 0x1f),
            selection_bg: rgb(0x3e, 0x44, 0x51),
            hover_bg: rgb(0x32, 0x38, 0x42),
            danger: rgb(0xe0, 0x6c, 0x75),
            success: rgb(0x98, 0xc3, 0x79),
            warning: rgb(0xe5, 0xc0, 0x7b),
        },
        editor: EditorColors {
            bg: rgb(0x28, 0x2c, 0x34),
            gutter_bg: rgb(0x23, 0x27, 0x2e),
            gutter_text: rgb(0x6e, 0x76, 0x85),
            active_line_bg: rgb(0x2c, 0x31, 0x3c),
            text: rgb(0xab, 0xb2, 0xbf),
            heading: rgb(0xe0, 0x6c, 0x75),
            bold: rgb(0xd1, 0x9a, 0x66),
            italic: rgb(0xc6, 0x78, 0xdd),
            strikethrough: rgb(0x7f, 0x84, 0x8e),
            inline_code_fg: rgb(0x98, 0xc3, 0x79),
            inline_code_bg: rgb(0x33, 0x38, 0x42),
            code_fence: rgb(0x56, 0xb6, 0xc2),
            link_text: rgb(0x61, 0xaf, 0xef),
            link_url: rgb(0x56, 0xb6, 0xc2),
            blockquote: rgb(0x98, 0xc3, 0x79),
            list_marker: rgb(0xe5, 0xc0, 0x7b),
            punctuation: rgb(0x63, 0x6d, 0x83),
            caret: rgb(0x52, 0x8b, 0xff),
            selection: rgb(0x3e, 0x44, 0x51),
        },
        preview: PreviewColors {
            bg: rgb(0x28, 0x2c, 0x34),
            text: rgb(0xcd, 0xd3, 0xde),
            heading: rgb(0xe5, 0xea, 0xf2),
            link: rgb(0x61, 0xaf, 0xef),
            inline_code_fg: rgb(0x98, 0xc3, 0x79),
            inline_code_bg: rgb(0x33, 0x38, 0x42),
            code_block_bg: rgb(0x21, 0x25, 0x2b),
            code_block_border: rgb(0x3b, 0x40, 0x48),
            blockquote_border: rgb(0x61, 0xaf, 0xef),
            blockquote_bg: rgb(0x2c, 0x31, 0x3c),
            table_header_bg: rgb(0x35, 0x3b, 0x48),
            table_stripe_bg: rgb(0x20, 0x23, 0x2a),
            table_border: rgb(0x3e, 0x44, 0x51),
            hr: rgb(0x3e, 0x44, 0x51),
            callout_note: rgb(0x61, 0xaf, 0xef),
            callout_tip: rgb(0x98, 0xc3, 0x79),
            callout_important: rgb(0xc6, 0x78, 0xdd),
            callout_warning: rgb(0xe5, 0xc0, 0x7b),
            callout_caution: rgb(0xe0, 0x6c, 0x75),
        },
        popup: PopupColors {
            bg: rgb(0x21, 0x25, 0x2b),
            border: rgb(0x3e, 0x44, 0x51),
            selected_bg: rgb(0x32, 0x38, 0x42),
            text: rgb(0xd7, 0xda, 0xe0),
            detail_text: rgb(0x8e, 0x95, 0xa2),
            badge_snippet: rgb(0xc6, 0x78, 0xdd),
            badge_heading: rgb(0xe0, 0x6c, 0x75),
            badge_lang: rgb(0x56, 0xb6, 0xc2),
            badge_path: rgb(0x98, 0xc3, 0x79),
            badge_emoji: rgb(0xe5, 0xc0, 0x7b),
            badge_syntax: rgb(0x61, 0xaf, 0xef),
        },
    }
}

fn catppuccin_mocha() -> ThemePalette {
    ThemePalette {
        id: "catppuccin-mocha".to_owned(),
        name: "Catppuccin Mocha".to_owned(),
        mode: ThemeMode::Dark,
        syntect_theme: "base16-mocha.dark".to_owned(),
        ui: UiColors {
            bg_app: rgb(0x18, 0x18, 0x25),
            bg_panel: rgb(0x1e, 0x1e, 0x2e),
            bg_toolbar: rgb(0x18, 0x18, 0x25),
            bg_elevated: rgb(0x26, 0x26, 0x37),
            border: rgb(0x31, 0x32, 0x44),
            text_primary: rgb(0xcd, 0xd6, 0xf4),
            text_muted: rgb(0x93, 0x99, 0xb2),
            accent: rgb(0x89, 0xb4, 0xfa),
            accent_text: rgb(0x11, 0x11, 0x1b),
            selection_bg: rgb(0x45, 0x47, 0x5a),
            hover_bg: rgb(0x31, 0x32, 0x44),
            danger: rgb(0xf3, 0x8b, 0xa8),
            success: rgb(0xa6, 0xe3, 0xa1),
            warning: rgb(0xf9, 0xe2, 0xaf),
        },
        editor: EditorColors {
            bg: rgb(0x1e, 0x1e, 0x2e),
            gutter_bg: rgb(0x18, 0x18, 0x25),
            gutter_text: rgb(0x6c, 0x70, 0x86),
            active_line_bg: rgb(0x29, 0x2a, 0x3c),
            text: rgb(0xcd, 0xd6, 0xf4),
            heading: rgb(0xf3, 0x8b, 0xa8),
            bold: rgb(0xfa, 0xb3, 0x87),
            italic: rgb(0xcb, 0xa6, 0xf7),
            strikethrough: rgb(0x7f, 0x84, 0x9c),
            inline_code_fg: rgb(0xa6, 0xe3, 0xa1),
            inline_code_bg: rgb(0x31, 0x32, 0x44),
            code_fence: rgb(0x94, 0xe2, 0xd5),
            link_text: rgb(0x89, 0xb4, 0xfa),
            link_url: rgb(0x74, 0xc7, 0xec),
            blockquote: rgb(0xa6, 0xad, 0xc8),
            list_marker: rgb(0xf9, 0xe2, 0xaf),
            punctuation: rgb(0x7f, 0x84, 0x9c),
            caret: rgb(0xf5, 0xe0, 0xdc),
            selection: rgb(0x45, 0x47, 0x5a),
        },
        preview: PreviewColors {
            bg: rgb(0x1e, 0x1e, 0x2e),
            text: rgb(0xcd, 0xd6, 0xf4),
            heading: rgb(0xe4, 0xe9, 0xfb),
            link: rgb(0x89, 0xb4, 0xfa),
            inline_code_fg: rgb(0xa6, 0xe3, 0xa1),
            inline_code_bg: rgb(0x31, 0x32, 0x44),
            code_block_bg: rgb(0x18, 0x18, 0x25),
            code_block_border: rgb(0x31, 0x32, 0x44),
            blockquote_border: rgb(0xb4, 0xbe, 0xfe),
            blockquote_bg: rgb(0x25, 0x26, 0x38),
            table_header_bg: rgb(0x2f, 0x30, 0x46),
            table_stripe_bg: rgb(0x16, 0x16, 0x24),
            table_border: rgb(0x31, 0x32, 0x44),
            hr: rgb(0x45, 0x47, 0x5a),
            callout_note: rgb(0x89, 0xb4, 0xfa),
            callout_tip: rgb(0xa6, 0xe3, 0xa1),
            callout_important: rgb(0xcb, 0xa6, 0xf7),
            callout_warning: rgb(0xf9, 0xe2, 0xaf),
            callout_caution: rgb(0xf3, 0x8b, 0xa8),
        },
        popup: PopupColors {
            bg: rgb(0x18, 0x18, 0x25),
            border: rgb(0x45, 0x47, 0x5a),
            selected_bg: rgb(0x31, 0x32, 0x44),
            text: rgb(0xcd, 0xd6, 0xf4),
            detail_text: rgb(0x93, 0x99, 0xb2),
            badge_snippet: rgb(0xcb, 0xa6, 0xf7),
            badge_heading: rgb(0xf3, 0x8b, 0xa8),
            badge_lang: rgb(0x74, 0xc7, 0xec),
            badge_path: rgb(0xa6, 0xe3, 0xa1),
            badge_emoji: rgb(0xf9, 0xe2, 0xaf),
            badge_syntax: rgb(0x89, 0xb4, 0xfa),
        },
    }
}

fn tokyo_night() -> ThemePalette {
    ThemePalette {
        id: "tokyo-night".to_owned(),
        name: "Tokyo Night".to_owned(),
        mode: ThemeMode::Dark,
        syntect_theme: "base16-eighties.dark".to_owned(),
        ui: UiColors {
            bg_app: rgb(0x16, 0x16, 0x1e),
            bg_panel: rgb(0x1a, 0x1b, 0x26),
            bg_toolbar: rgb(0x16, 0x16, 0x1e),
            bg_elevated: rgb(0x24, 0x28, 0x3b),
            border: rgb(0x29, 0x2e, 0x42),
            text_primary: rgb(0xc0, 0xca, 0xf5),
            text_muted: rgb(0x78, 0x82, 0xb2),
            accent: rgb(0x7a, 0xa2, 0xf7),
            accent_text: rgb(0x15, 0x16, 0x1e),
            selection_bg: rgb(0x33, 0x46, 0x7c),
            hover_bg: rgb(0x29, 0x2e, 0x42),
            danger: rgb(0xf7, 0x76, 0x8e),
            success: rgb(0x9e, 0xce, 0x6a),
            warning: rgb(0xe0, 0xaf, 0x68),
        },
        editor: EditorColors {
            bg: rgb(0x1a, 0x1b, 0x26),
            gutter_bg: rgb(0x16, 0x16, 0x1e),
            gutter_text: rgb(0x60, 0x68, 0x94),
            active_line_bg: rgb(0x24, 0x28, 0x3b),
            text: rgb(0xc0, 0xca, 0xf5),
            heading: rgb(0x7a, 0xa2, 0xf7),
            bold: rgb(0xff, 0x9e, 0x64),
            italic: rgb(0xbb, 0x9a, 0xf7),
            strikethrough: rgb(0x56, 0x5f, 0x89),
            inline_code_fg: rgb(0x73, 0xda, 0xca),
            inline_code_bg: rgb(0x24, 0x28, 0x3b),
            code_fence: rgb(0x7d, 0xcf, 0xff),
            link_text: rgb(0x7a, 0xa2, 0xf7),
            link_url: rgb(0x2a, 0xc3, 0xde),
            blockquote: rgb(0x9e, 0xce, 0x6a),
            list_marker: rgb(0xe0, 0xaf, 0x68),
            punctuation: rgb(0x56, 0x5f, 0x89),
            caret: rgb(0xc0, 0xca, 0xf5),
            selection: rgb(0x33, 0x46, 0x7c),
        },
        preview: PreviewColors {
            bg: rgb(0x1a, 0x1b, 0x26),
            text: rgb(0xc0, 0xca, 0xf5),
            heading: rgb(0xde, 0xe6, 0xff),
            link: rgb(0x7a, 0xa2, 0xf7),
            inline_code_fg: rgb(0x73, 0xda, 0xca),
            inline_code_bg: rgb(0x24, 0x28, 0x3b),
            code_block_bg: rgb(0x16, 0x16, 0x1e),
            code_block_border: rgb(0x29, 0x2e, 0x42),
            blockquote_border: rgb(0x7a, 0xa2, 0xf7),
            blockquote_bg: rgb(0x20, 0x23, 0x33),
            table_header_bg: rgb(0x28, 0x2d, 0x44),
            table_stripe_bg: rgb(0x22, 0x25, 0x36),
            table_border: rgb(0x29, 0x2e, 0x42),
            hr: rgb(0x29, 0x2e, 0x42),
            callout_note: rgb(0x7a, 0xa2, 0xf7),
            callout_tip: rgb(0x9e, 0xce, 0x6a),
            callout_important: rgb(0xbb, 0x9a, 0xf7),
            callout_warning: rgb(0xe0, 0xaf, 0x68),
            callout_caution: rgb(0xf7, 0x76, 0x8e),
        },
        popup: PopupColors {
            bg: rgb(0x16, 0x16, 0x1e),
            border: rgb(0x29, 0x2e, 0x42),
            selected_bg: rgb(0x29, 0x2e, 0x42),
            text: rgb(0xc0, 0xca, 0xf5),
            detail_text: rgb(0x78, 0x82, 0xb2),
            badge_snippet: rgb(0xbb, 0x9a, 0xf7),
            badge_heading: rgb(0xf7, 0x76, 0x8e),
            badge_lang: rgb(0x7d, 0xcf, 0xff),
            badge_path: rgb(0x9e, 0xce, 0x6a),
            badge_emoji: rgb(0xe0, 0xaf, 0x68),
            badge_syntax: rgb(0x7a, 0xa2, 0xf7),
        },
    }
}

fn dracula() -> ThemePalette {
    ThemePalette {
        id: "dracula".to_owned(),
        name: "Dracula".to_owned(),
        mode: ThemeMode::Dark,
        syntect_theme: "base16-eighties.dark".to_owned(),
        ui: UiColors {
            bg_app: rgb(0x21, 0x22, 0x2c),
            bg_panel: rgb(0x28, 0x2a, 0x36),
            bg_toolbar: rgb(0x21, 0x22, 0x2c),
            bg_elevated: rgb(0x34, 0x37, 0x46),
            border: rgb(0x44, 0x47, 0x5a),
            text_primary: rgb(0xf8, 0xf8, 0xf2),
            text_muted: rgb(0x8b, 0x95, 0xb5),
            accent: rgb(0xbd, 0x93, 0xf9),
            accent_text: rgb(0x1e, 0x1f, 0x29),
            selection_bg: rgb(0x44, 0x47, 0x5a),
            hover_bg: rgb(0x38, 0x3a, 0x4a),
            danger: rgb(0xff, 0x55, 0x55),
            success: rgb(0x50, 0xfa, 0x7b),
            warning: rgb(0xf1, 0xfa, 0x8c),
        },
        editor: EditorColors {
            bg: rgb(0x28, 0x2a, 0x36),
            gutter_bg: rgb(0x21, 0x22, 0x2c),
            gutter_text: rgb(0x62, 0x72, 0xa4),
            active_line_bg: rgb(0x31, 0x34, 0x42),
            text: rgb(0xf8, 0xf8, 0xf2),
            heading: rgb(0xff, 0x79, 0xc6),
            bold: rgb(0xff, 0xb8, 0x6c),
            italic: rgb(0xf1, 0xfa, 0x8c),
            strikethrough: rgb(0x62, 0x72, 0xa4),
            inline_code_fg: rgb(0x50, 0xfa, 0x7b),
            inline_code_bg: rgb(0x34, 0x37, 0x46),
            code_fence: rgb(0x8b, 0xe9, 0xfd),
            link_text: rgb(0x8b, 0xe9, 0xfd),
            link_url: rgb(0xbd, 0x93, 0xf9),
            blockquote: rgb(0x94, 0xa3, 0xd1),
            list_marker: rgb(0xff, 0x79, 0xc6),
            punctuation: rgb(0x62, 0x72, 0xa4),
            caret: rgb(0xf8, 0xf8, 0xf2),
            selection: rgb(0x44, 0x47, 0x5a),
        },
        preview: PreviewColors {
            bg: rgb(0x28, 0x2a, 0x36),
            text: rgb(0xf8, 0xf8, 0xf2),
            heading: rgb(0xff, 0xff, 0xff),
            link: rgb(0x8b, 0xe9, 0xfd),
            inline_code_fg: rgb(0x50, 0xfa, 0x7b),
            inline_code_bg: rgb(0x34, 0x37, 0x46),
            code_block_bg: rgb(0x21, 0x22, 0x2c),
            code_block_border: rgb(0x44, 0x47, 0x5a),
            blockquote_border: rgb(0xbd, 0x93, 0xf9),
            blockquote_bg: rgb(0x31, 0x34, 0x42),
            table_header_bg: rgb(0x38, 0x3b, 0x4d),
            table_stripe_bg: rgb(0x21, 0x22, 0x2c),
            table_border: rgb(0x44, 0x47, 0x5a),
            hr: rgb(0x44, 0x47, 0x5a),
            callout_note: rgb(0x8b, 0xe9, 0xfd),
            callout_tip: rgb(0x50, 0xfa, 0x7b),
            callout_important: rgb(0xbd, 0x93, 0xf9),
            callout_warning: rgb(0xf1, 0xfa, 0x8c),
            callout_caution: rgb(0xff, 0x55, 0x55),
        },
        popup: PopupColors {
            bg: rgb(0x21, 0x22, 0x2c),
            border: rgb(0x44, 0x47, 0x5a),
            selected_bg: rgb(0x44, 0x47, 0x5a),
            text: rgb(0xf8, 0xf8, 0xf2),
            detail_text: rgb(0x8b, 0x95, 0xb5),
            badge_snippet: rgb(0xbd, 0x93, 0xf9),
            badge_heading: rgb(0xff, 0x79, 0xc6),
            badge_lang: rgb(0x8b, 0xe9, 0xfd),
            badge_path: rgb(0x50, 0xfa, 0x7b),
            badge_emoji: rgb(0xf1, 0xfa, 0x8c),
            badge_syntax: rgb(0xff, 0xb8, 0x6c),
        },
    }
}

fn nord() -> ThemePalette {
    ThemePalette {
        id: "nord".to_owned(),
        name: "Nord".to_owned(),
        mode: ThemeMode::Dark,
        syntect_theme: "base16-ocean.dark".to_owned(),
        ui: UiColors {
            bg_app: rgb(0x27, 0x2c, 0x36),
            bg_panel: rgb(0x2e, 0x34, 0x40),
            bg_toolbar: rgb(0x27, 0x2c, 0x36),
            bg_elevated: rgb(0x3b, 0x42, 0x52),
            border: rgb(0x4c, 0x56, 0x6a),
            text_primary: rgb(0xec, 0xef, 0xf4),
            text_muted: rgb(0x9a, 0xa5, 0xb9),
            accent: rgb(0x88, 0xc0, 0xd0),
            accent_text: rgb(0x2e, 0x34, 0x40),
            selection_bg: rgb(0x43, 0x4c, 0x5e),
            hover_bg: rgb(0x3b, 0x42, 0x52),
            danger: rgb(0xbf, 0x61, 0x6a),
            success: rgb(0xa3, 0xbe, 0x8c),
            warning: rgb(0xeb, 0xcb, 0x8b),
        },
        editor: EditorColors {
            bg: rgb(0x2e, 0x34, 0x40),
            gutter_bg: rgb(0x27, 0x2c, 0x36),
            gutter_text: rgb(0x73, 0x81, 0x9d),
            active_line_bg: rgb(0x3b, 0x42, 0x52),
            text: rgb(0xd8, 0xde, 0xe9),
            heading: rgb(0x88, 0xc0, 0xd0),
            bold: rgb(0xd0, 0x87, 0x70),
            italic: rgb(0xb4, 0x8e, 0xad),
            strikethrough: rgb(0x61, 0x6e, 0x88),
            inline_code_fg: rgb(0xa3, 0xbe, 0x8c),
            inline_code_bg: rgb(0x3b, 0x42, 0x52),
            code_fence: rgb(0x8f, 0xbc, 0xbb),
            link_text: rgb(0x81, 0xa1, 0xc1),
            link_url: rgb(0x88, 0xc0, 0xd0),
            blockquote: rgb(0xa3, 0xbe, 0x8c),
            list_marker: rgb(0xeb, 0xcb, 0x8b),
            punctuation: rgb(0x61, 0x6e, 0x88),
            caret: rgb(0xec, 0xef, 0xf4),
            selection: rgb(0x43, 0x4c, 0x5e),
        },
        preview: PreviewColors {
            bg: rgb(0x2e, 0x34, 0x40),
            text: rgb(0xe5, 0xe9, 0xf0),
            heading: rgb(0xec, 0xef, 0xf4),
            link: rgb(0x88, 0xc0, 0xd0),
            inline_code_fg: rgb(0xa3, 0xbe, 0x8c),
            inline_code_bg: rgb(0x3b, 0x42, 0x52),
            code_block_bg: rgb(0x27, 0x2c, 0x36),
            code_block_border: rgb(0x4c, 0x56, 0x6a),
            blockquote_border: rgb(0x81, 0xa1, 0xc1),
            blockquote_bg: rgb(0x35, 0x3c, 0x4a),
            table_header_bg: rgb(0x3f, 0x47, 0x58),
            table_stripe_bg: rgb(0x27, 0x2c, 0x36),
            table_border: rgb(0x4c, 0x56, 0x6a),
            hr: rgb(0x4c, 0x56, 0x6a),
            callout_note: rgb(0x81, 0xa1, 0xc1),
            callout_tip: rgb(0xa3, 0xbe, 0x8c),
            callout_important: rgb(0xb4, 0x8e, 0xad),
            callout_warning: rgb(0xeb, 0xcb, 0x8b),
            callout_caution: rgb(0xbf, 0x61, 0x6a),
        },
        popup: PopupColors {
            bg: rgb(0x27, 0x2c, 0x36),
            border: rgb(0x4c, 0x56, 0x6a),
            selected_bg: rgb(0x43, 0x4c, 0x5e),
            text: rgb(0xec, 0xef, 0xf4),
            detail_text: rgb(0x9a, 0xa5, 0xb9),
            badge_snippet: rgb(0xb4, 0x8e, 0xad),
            badge_heading: rgb(0xbf, 0x61, 0x6a),
            badge_lang: rgb(0x88, 0xc0, 0xd0),
            badge_path: rgb(0xa3, 0xbe, 0x8c),
            badge_emoji: rgb(0xeb, 0xcb, 0x8b),
            badge_syntax: rgb(0x81, 0xa1, 0xc1),
        },
    }
}

fn github_light() -> ThemePalette {
    ThemePalette {
        id: "github-light".to_owned(),
        name: "GitHub Light".to_owned(),
        mode: ThemeMode::Light,
        syntect_theme: "InspiredGitHub".to_owned(),
        ui: UiColors {
            bg_app: rgb(0xec, 0xef, 0xf4),
            bg_panel: rgb(0xf6, 0xf8, 0xfa),
            bg_toolbar: rgb(0xf0, 0xf3, 0xf7),
            bg_elevated: rgb(0xff, 0xff, 0xff),
            border: rgb(0xd0, 0xd7, 0xde),
            text_primary: rgb(0x1f, 0x23, 0x28),
            text_muted: rgb(0x57, 0x60, 0x6a),
            accent: rgb(0x09, 0x69, 0xda),
            accent_text: rgb(0xff, 0xff, 0xff),
            selection_bg: rgb(0xb6, 0xe3, 0xff),
            hover_bg: rgb(0xe6, 0xeb, 0xf1),
            danger: rgb(0xcf, 0x22, 0x2e),
            success: rgb(0x1a, 0x7f, 0x37),
            warning: rgb(0x9a, 0x67, 0x00),
        },
        editor: EditorColors {
            bg: rgb(0xff, 0xff, 0xff),
            gutter_bg: rgb(0xf6, 0xf8, 0xfa),
            gutter_text: rgb(0x8c, 0x95, 0x9f),
            active_line_bg: rgb(0xf6, 0xf8, 0xfa),
            text: rgb(0x1f, 0x23, 0x28),
            heading: rgb(0x05, 0x50, 0xae),
            bold: rgb(0x95, 0x38, 0x00),
            italic: rgb(0x82, 0x50, 0xdf),
            strikethrough: rgb(0x65, 0x6d, 0x76),
            inline_code_fg: rgb(0x0a, 0x30, 0x69),
            inline_code_bg: rgb(0xef, 0xf1, 0xf3),
            code_fence: rgb(0x11, 0x63, 0x29),
            link_text: rgb(0x09, 0x69, 0xda),
            link_url: rgb(0x05, 0x50, 0xae),
            blockquote: rgb(0x57, 0x60, 0x6a),
            list_marker: rgb(0x9a, 0x67, 0x00),
            punctuation: rgb(0x8c, 0x95, 0x9f),
            caret: rgb(0x09, 0x69, 0xda),
            selection: rgb(0xb6, 0xe3, 0xff),
        },
        preview: PreviewColors {
            bg: rgb(0xff, 0xff, 0xff),
            text: rgb(0x1f, 0x23, 0x28),
            heading: rgb(0x11, 0x15, 0x1a),
            link: rgb(0x09, 0x69, 0xda),
            inline_code_fg: rgb(0x0a, 0x30, 0x69),
            inline_code_bg: rgb(0xef, 0xf1, 0xf3),
            code_block_bg: rgb(0xf6, 0xf8, 0xfa),
            code_block_border: rgb(0xd0, 0xd7, 0xde),
            blockquote_border: rgb(0xd0, 0xd7, 0xde),
            blockquote_bg: rgb(0xf6, 0xf8, 0xfa),
            table_header_bg: rgb(0xe8, 0xee, 0xf5),
            table_stripe_bg: rgb(0xf1, 0xf5, 0xf9),
            table_border: rgb(0xd0, 0xd7, 0xde),
            hr: rgb(0xd8, 0xde, 0xe4),
            callout_note: rgb(0x09, 0x69, 0xda),
            callout_tip: rgb(0x1a, 0x7f, 0x37),
            callout_important: rgb(0x82, 0x50, 0xdf),
            callout_warning: rgb(0x9a, 0x67, 0x00),
            callout_caution: rgb(0xcf, 0x22, 0x2e),
        },
        popup: PopupColors {
            bg: rgb(0xff, 0xff, 0xff),
            border: rgb(0xd0, 0xd7, 0xde),
            selected_bg: rgb(0xdd, 0xf4, 0xff),
            text: rgb(0x1f, 0x23, 0x28),
            detail_text: rgb(0x65, 0x6d, 0x76),
            badge_snippet: rgb(0x82, 0x50, 0xdf),
            badge_heading: rgb(0xcf, 0x22, 0x2e),
            badge_lang: rgb(0x05, 0x50, 0xae),
            badge_path: rgb(0x1a, 0x7f, 0x37),
            badge_emoji: rgb(0x9a, 0x67, 0x00),
            badge_syntax: rgb(0x09, 0x69, 0xda),
        },
    }
}

fn catppuccin_latte() -> ThemePalette {
    ThemePalette {
        id: "catppuccin-latte".to_owned(),
        name: "Catppuccin Latte".to_owned(),
        mode: ThemeMode::Light,
        syntect_theme: "base16-ocean.light".to_owned(),
        ui: UiColors {
            bg_app: rgb(0xdc, 0xe0, 0xe8),
            bg_panel: rgb(0xea, 0xed, 0xf3),
            bg_toolbar: rgb(0xe6, 0xe9, 0xef),
            bg_elevated: rgb(0xff, 0xff, 0xff),
            border: rgb(0xcc, 0xd0, 0xda),
            text_primary: rgb(0x4c, 0x4f, 0x69),
            text_muted: rgb(0x5c, 0x5f, 0x77),
            accent: rgb(0x1e, 0x66, 0xf5),
            accent_text: rgb(0xff, 0xff, 0xff),
            selection_bg: rgb(0xbc, 0xc0, 0xcc),
            hover_bg: rgb(0xdc, 0xe0, 0xe8),
            danger: rgb(0xd2, 0x0f, 0x39),
            success: rgb(0x40, 0xa0, 0x2b),
            warning: rgb(0xdf, 0x8e, 0x1d),
        },
        editor: EditorColors {
            bg: rgb(0xef, 0xf1, 0xf5),
            gutter_bg: rgb(0xe6, 0xe9, 0xef),
            gutter_text: rgb(0x8c, 0x8f, 0xa1),
            active_line_bg: rgb(0xe4, 0xe7, 0xee),
            text: rgb(0x4c, 0x4f, 0x69),
            heading: rgb(0xd2, 0x0f, 0x39),
            bold: rgb(0xfe, 0x64, 0x0b),
            italic: rgb(0x88, 0x39, 0xef),
            strikethrough: rgb(0x8c, 0x8f, 0xa1),
            inline_code_fg: rgb(0x40, 0xa0, 0x2b),
            inline_code_bg: rgb(0xdc, 0xe0, 0xe8),
            code_fence: rgb(0x17, 0x92, 0x99),
            link_text: rgb(0x1e, 0x66, 0xf5),
            link_url: rgb(0x20, 0x9f, 0xb5),
            blockquote: rgb(0x6c, 0x6f, 0x85),
            list_marker: rgb(0xdf, 0x8e, 0x1d),
            punctuation: rgb(0x8c, 0x8f, 0xa1),
            caret: rgb(0xdc, 0x8a, 0x78),
            selection: rgb(0xbc, 0xc0, 0xcc),
        },
        preview: PreviewColors {
            bg: rgb(0xef, 0xf1, 0xf5),
            text: rgb(0x4c, 0x4f, 0x69),
            heading: rgb(0x35, 0x38, 0x4d),
            link: rgb(0x1e, 0x66, 0xf5),
            inline_code_fg: rgb(0x40, 0xa0, 0x2b),
            inline_code_bg: rgb(0xdc, 0xe0, 0xe8),
            code_block_bg: rgb(0xe6, 0xe9, 0xef),
            code_block_border: rgb(0xcc, 0xd0, 0xda),
            blockquote_border: rgb(0x72, 0x87, 0xfd),
            blockquote_bg: rgb(0xe6, 0xe9, 0xef),
            table_header_bg: rgb(0xdc, 0xe0, 0xe8),
            table_stripe_bg: rgb(0xe4, 0xe7, 0xef),
            table_border: rgb(0xcc, 0xd0, 0xda),
            hr: rgb(0xbc, 0xc0, 0xcc),
            callout_note: rgb(0x1e, 0x66, 0xf5),
            callout_tip: rgb(0x40, 0xa0, 0x2b),
            callout_important: rgb(0x88, 0x39, 0xef),
            callout_warning: rgb(0xdf, 0x8e, 0x1d),
            callout_caution: rgb(0xd2, 0x0f, 0x39),
        },
        popup: PopupColors {
            bg: rgb(0xff, 0xff, 0xff),
            border: rgb(0xcc, 0xd0, 0xda),
            selected_bg: rgb(0xdc, 0xe0, 0xe8),
            text: rgb(0x4c, 0x4f, 0x69),
            detail_text: rgb(0x6c, 0x6f, 0x85),
            badge_snippet: rgb(0x88, 0x39, 0xef),
            badge_heading: rgb(0xd2, 0x0f, 0x39),
            badge_lang: rgb(0x20, 0x9f, 0xb5),
            badge_path: rgb(0x40, 0xa0, 0x2b),
            badge_emoji: rgb(0xdf, 0x8e, 0x1d),
            badge_syntax: rgb(0x1e, 0x66, 0xf5),
        },
    }
}

fn solarized_light() -> ThemePalette {
    ThemePalette {
        id: "solarized-light".to_owned(),
        name: "Solarized Light".to_owned(),
        mode: ThemeMode::Light,
        syntect_theme: "Solarized (light)".to_owned(),
        ui: UiColors {
            bg_app: rgb(0xe6, 0xdf, 0xcb),
            bg_panel: rgb(0xf6, 0xef, 0xe0),
            bg_toolbar: rgb(0xee, 0xe8, 0xd5),
            bg_elevated: rgb(0xfd, 0xf6, 0xe3),
            border: rgb(0xd3, 0xcb, 0xb7),
            text_primary: rgb(0x47, 0x5a, 0x61),
            text_muted: rgb(0x65, 0x7b, 0x83),
            accent: rgb(0x26, 0x8b, 0xd2),
            accent_text: rgb(0xfd, 0xf6, 0xe3),
            selection_bg: rgb(0xd6, 0xcf, 0xb9),
            hover_bg: rgb(0xe4, 0xdd, 0xc8),
            danger: rgb(0xdc, 0x32, 0x2f),
            success: rgb(0x85, 0x99, 0x00),
            warning: rgb(0xb5, 0x89, 0x00),
        },
        editor: EditorColors {
            bg: rgb(0xfd, 0xf6, 0xe3),
            gutter_bg: rgb(0xee, 0xe8, 0xd5),
            gutter_text: rgb(0x93, 0xa1, 0xa1),
            active_line_bg: rgb(0xf4, 0xee, 0xdc),
            text: rgb(0x58, 0x6e, 0x75),
            heading: rgb(0xcb, 0x4b, 0x16),
            bold: rgb(0xb5, 0x89, 0x00),
            italic: rgb(0x6c, 0x71, 0xc4),
            strikethrough: rgb(0x93, 0xa1, 0xa1),
            inline_code_fg: rgb(0x2a, 0xa1, 0x98),
            inline_code_bg: rgb(0xee, 0xe8, 0xd5),
            code_fence: rgb(0x85, 0x99, 0x00),
            link_text: rgb(0x26, 0x8b, 0xd2),
            link_url: rgb(0x2a, 0xa1, 0x98),
            blockquote: rgb(0x85, 0x99, 0x00),
            list_marker: rgb(0xcb, 0x4b, 0x16),
            punctuation: rgb(0x93, 0xa1, 0xa1),
            caret: rgb(0x07, 0x36, 0x42),
            selection: rgb(0xd6, 0xcf, 0xb9),
        },
        preview: PreviewColors {
            bg: rgb(0xfd, 0xf6, 0xe3),
            text: rgb(0x47, 0x5a, 0x61),
            heading: rgb(0x07, 0x36, 0x42),
            link: rgb(0x26, 0x8b, 0xd2),
            inline_code_fg: rgb(0x2a, 0xa1, 0x98),
            inline_code_bg: rgb(0xee, 0xe8, 0xd5),
            code_block_bg: rgb(0xf5, 0xef, 0xdc),
            code_block_border: rgb(0xd3, 0xcb, 0xb7),
            blockquote_border: rgb(0x26, 0x8b, 0xd2),
            blockquote_bg: rgb(0xf5, 0xef, 0xdc),
            table_header_bg: rgb(0xe7, 0xdf, 0xc8),
            table_stripe_bg: rgb(0xf2, 0xea, 0xd5),
            table_border: rgb(0xd3, 0xcb, 0xb7),
            hr: rgb(0xd3, 0xcb, 0xb7),
            callout_note: rgb(0x26, 0x8b, 0xd2),
            callout_tip: rgb(0x85, 0x99, 0x00),
            callout_important: rgb(0x6c, 0x71, 0xc4),
            callout_warning: rgb(0xb5, 0x89, 0x00),
            callout_caution: rgb(0xdc, 0x32, 0x2f),
        },
        popup: PopupColors {
            bg: rgb(0xfd, 0xf6, 0xe3),
            border: rgb(0xd3, 0xcb, 0xb7),
            selected_bg: rgb(0xee, 0xe8, 0xd5),
            text: rgb(0x47, 0x5a, 0x61),
            detail_text: rgb(0x83, 0x94, 0x96),
            badge_snippet: rgb(0x6c, 0x71, 0xc4),
            badge_heading: rgb(0xdc, 0x32, 0x2f),
            badge_lang: rgb(0x2a, 0xa1, 0x98),
            badge_path: rgb(0x85, 0x99, 0x00),
            badge_emoji: rgb(0xb5, 0x89, 0x00),
            badge_syntax: rgb(0x26, 0x8b, 0xd2),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use tempfile::TempDir;

    use super::*;

    #[test]
    fn builtins_have_eight_unique_themes_with_distinct_colors() {
        let registry = ThemeRegistry::new_with_builtins();
        let all = registry.all();
        assert_eq!(all.len(), 8);

        let expected_ids = [
            "one-dark",
            "catppuccin-mocha",
            "tokyo-night",
            "dracula",
            "nord",
            "github-light",
            "catppuccin-latte",
            "solarized-light",
        ];
        let ids: Vec<&str> = all.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, expected_ids);

        let unique: HashSet<&str> = ids.iter().copied().collect();
        assert_eq!(unique.len(), 8);

        for palette in all {
            assert!(!palette.name.trim().is_empty());

            let callouts = [
                palette.preview.callout_note,
                palette.preview.callout_tip,
                palette.preview.callout_important,
                palette.preview.callout_warning,
                palette.preview.callout_caution,
            ];
            let unique_callouts: HashSet<(u8, u8, u8, u8)> =
                callouts.iter().map(|c| (c.r, c.g, c.b, c.a)).collect();
            assert_eq!(
                unique_callouts.len(),
                5,
                "theme '{}' should have 5 distinct callout colors",
                palette.id
            );

            let badges = [
                palette.popup.badge_snippet,
                palette.popup.badge_heading,
                palette.popup.badge_lang,
                palette.popup.badge_path,
                palette.popup.badge_emoji,
                palette.popup.badge_syntax,
            ];
            let unique_badges: HashSet<(u8, u8, u8, u8)> =
                badges.iter().map(|c| (c.r, c.g, c.b, c.a)).collect();
            assert_eq!(
                unique_badges.len(),
                6,
                "theme '{}' should have 6 distinct popup badge colors",
                palette.id
            );
        }
    }

    #[test]
    fn every_builtin_theme_has_non_empty_code_theme_id() {
        let registry = ThemeRegistry::new_with_builtins();

        for palette in registry.all() {
            assert!(
                !palette.syntect_theme.trim().is_empty(),
                "theme '{}' should keep a non-empty code theme identifier for JSON compatibility",
                palette.id
            );
        }
    }

    #[test]
    fn get_falls_back_to_one_dark_for_unknown_id() {
        let registry = ThemeRegistry::new_with_builtins();
        assert_eq!(registry.get("nord").id, "nord");
        assert_eq!(registry.get("nonexistent").id, "one-dark");
    }

    #[test]
    fn toggle_mode_target_switches_dark_and_light() {
        let registry = ThemeRegistry::new_with_builtins();
        assert_eq!(registry.toggle_mode_target("one-dark"), "github-light");
        assert_eq!(registry.toggle_mode_target("dracula"), "github-light");
        assert_eq!(registry.toggle_mode_target("github-light"), "one-dark");
        assert_eq!(registry.toggle_mode_target("solarized-light"), "one-dark");
    }

    #[test]
    fn export_and_import_round_trip_and_validate() {
        let mut registry = ThemeRegistry::new_with_builtins();
        let exported = registry.export_theme_json("catppuccin-mocha").unwrap();

        let mut custom: ThemePalette = serde_json::from_str(&exported).unwrap();
        custom.id = "custom-mocha".to_owned();
        custom.name = "Custom Mocha".to_owned();
        let custom_json = serde_json::to_string_pretty(&custom).unwrap();

        let imported_id = registry.import_theme_json(&custom_json).unwrap();
        assert_eq!(imported_id, "custom-mocha");
        assert_eq!(registry.all().len(), 9);
        assert_eq!(registry.get("custom-mocha").name, "Custom Mocha");

        // Replacing an existing theme updates in-place without duplicating
        custom.name = "Custom Mocha v2".to_owned();
        let updated_json = serde_json::to_string_pretty(&custom).unwrap();
        registry.import_theme_json(&updated_json).unwrap();
        assert_eq!(registry.all().len(), 9);
        assert_eq!(registry.get("custom-mocha").name, "Custom Mocha v2");

        // Error cases
        assert!(registry.export_theme_json("does-not-exist").is_err());
        assert!(registry.import_theme_json("{not valid json").is_err());

        custom.id = "   ".to_owned();
        let empty_id_json = serde_json::to_string(&custom).unwrap();
        assert!(registry.import_theme_json(&empty_id_json).is_err());

        custom.id = "valid-id".to_owned();
        custom.name = "".to_owned();
        let empty_name_json = serde_json::to_string(&custom).unwrap();
        assert!(registry.import_theme_json(&empty_name_json).is_err());
    }

    #[test]
    fn load_and_save_custom_themes_from_dir() {
        let temp = TempDir::new().unwrap();
        let missing_dir = temp.path().join("does-not-exist");
        let mut registry = ThemeRegistry::new_with_builtins();
        assert!(registry.load_custom_themes_from(&missing_dir).is_empty());

        let custom_dir = temp.path().join("themes");
        let mut custom = registry.get("tokyo-night").clone();
        custom.id = "my/custom:theme".to_owned();
        custom.name = "My Custom Theme".to_owned();
        let imported_id = registry
            .import_theme_json(&serde_json::to_string(&custom).unwrap())
            .unwrap();

        let saved_path = registry
            .save_custom_theme_to_dir(&imported_id, &custom_dir)
            .unwrap();
        assert!(saved_path.exists());
        assert_eq!(saved_path.parent(), Some(custom_dir.as_path()));

        // Add a malformed JSON file and a non-JSON file
        std::fs::write(custom_dir.join("broken.json"), "{ invalid json").unwrap();
        std::fs::write(custom_dir.join("notes.txt"), "ignored").unwrap();

        let mut fresh_registry = ThemeRegistry::new_with_builtins();
        let warnings = fresh_registry.load_custom_themes_from(&custom_dir);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("broken.json"));
        assert_eq!(fresh_registry.all().len(), 9);
        assert_eq!(fresh_registry.get("my/custom:theme").name, "My Custom Theme");
    }

    #[test]
    fn apply_egui_visuals_sets_dark_and_light_modes() {
        let registry = ThemeRegistry::new_with_builtins();
        let ctx = egui::Context::default();

        let dark = registry.get("one-dark");
        apply_egui_visuals(&ctx, dark);
        let dark_style = ctx.global_style();
        assert!(dark_style.visuals.dark_mode);
        assert_eq!(dark_style.visuals.panel_fill, dark.ui.bg_panel.to_color32());
        assert_eq!(
            dark_style.visuals.window_fill,
            dark.ui.bg_elevated.to_color32()
        );
        assert_eq!(
            dark_style.visuals.extreme_bg_color,
            dark.editor.bg.to_color32()
        );
        assert_eq!(
            dark_style.visuals.override_text_color,
            Some(dark.ui.text_primary.to_color32())
        );

        let light = registry.get("github-light");
        apply_egui_visuals(&ctx, light);
        let light_style = ctx.global_style();
        assert!(!light_style.visuals.dark_mode);
        assert_eq!(
            light_style.visuals.panel_fill,
            light.ui.bg_panel.to_color32()
        );
        assert_eq!(
            light_style.visuals.hyperlink_color,
            light.ui.accent.to_color32()
        );
        assert_eq!(
            light_style.visuals.selection.bg_fill,
            light.ui.selection_bg.to_color32()
        );
        #[cfg(target_os = "windows")]
        assert!(!ctx.options(|opt| opt.sync_window_theme));
    }

    #[test]
    fn rgb_to_win32_colorref_packs_bgr_order() {
        assert_eq!(rgb_to_win32_colorref(RgbColor::rgb(0x12, 0x34, 0x56)), 0x0056_3412);
        assert_eq!(rgb_to_win32_colorref(RgbColor::rgb(0xf6, 0xf8, 0xfa)), 0x00fa_f8f6);
    }

    #[test]
    fn builtin_themes_separate_tab_well_and_light_surfaces() {
        let registry = ThemeRegistry::new_with_builtins();
        for palette in registry.all() {
            assert_ne!(
                palette.ui.bg_app, palette.editor.bg,
                "theme '{}' tab-bar well (bg_app) should differ from active tab (editor.bg)",
                palette.id
            );
            if palette.mode == ThemeMode::Light {
                assert_ne!(
                    palette.ui.bg_panel, palette.editor.bg,
                    "light theme '{}' should layer sidebar panel (bg_panel) distinctly from editor canvas",
                    palette.id
                );
            }
        }
    }
}
