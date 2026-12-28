use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, mpsc};

use egui::epaint::text::{
    FallbackRequest, FontInsert, FontPriority, FontProvider, FontTweak, InsertFontFamily,
};
use egui::{FontData, FontDefinitions, FontFamily};
use resvg::usvg::fontdb::{self, Database, Source, Stretch, Style, Weight};

const EDITOR_FAMILY_NAME: &str = "mymd_editor";
const PREVIEW_FAMILY_NAME: &str = "mymd_preview";
const PREVIEW_BOLD_FAMILY_NAME: &str = "mymd_preview_bold";

const EDITOR_DATA_KEY: &str = "mymd_editor_system_font";
const PREVIEW_DATA_KEY: &str = "mymd_preview_system_font";
const PREVIEW_BOLD_DATA_KEY: &str = "mymd_preview_bold_system_font";

/// Named `FontFamily` used by the editor when a custom system monospace font is active.
pub fn editor_font_family() -> FontFamily {
    static NAME: OnceLock<Arc<str>> = OnceLock::new();
    FontFamily::Name(Arc::clone(
        NAME.get_or_init(|| Arc::from(EDITOR_FAMILY_NAME)),
    ))
}

/// Named `FontFamily` used by the preview area when a custom system font is active.
pub fn preview_font_family() -> FontFamily {
    static NAME: OnceLock<Arc<str>> = OnceLock::new();
    FontFamily::Name(Arc::clone(
        NAME.get_or_init(|| Arc::from(PREVIEW_FAMILY_NAME)),
    ))
}

/// Named `FontFamily` used for bold prose in the preview area when a custom system font is active.
pub fn preview_bold_font_family() -> FontFamily {
    static NAME: OnceLock<Arc<str>> = OnceLock::new();
    FontFamily::Name(Arc::clone(
        NAME.get_or_init(|| Arc::from(PREVIEW_BOLD_FAMILY_NAME)),
    ))
}

/// File location and face index (for `.ttc` collections) of an installed system font face.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FontSourceRef {
    pub path: PathBuf,
    pub index: u32,
}

/// One discovered system font family usable in MyMD.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemFontEntry {
    pub family: String,
    pub regular: FontSourceRef,
    pub bold: Option<FontSourceRef>,
    /// `true` iff every printable ASCII glyph (`0x20..=0x7E`) is present in Unicode `cmap`
    /// and has the exact same positive horizontal advance width in `hmtx`.
    pub is_monospace: bool,
}

/// Catalog of installed system fonts partitioned into all usable text fonts and strictly equal-width fonts.
#[derive(Debug, Clone, Default)]
pub struct SystemFontCatalog {
    all_fonts: Vec<SystemFontEntry>,
    monospace_fonts: Vec<SystemFontEntry>,
}

impl SystemFontCatalog {
    /// Scan OS font directories via `fontdb` and verify each family's Unicode text coverage
    /// and strict equal-width (monospace) advance metrics.
    pub fn scan_system_fonts() -> Self {
        let mut db = Database::new();
        db.load_system_fonts();
        Self::from_fontdb(&db)
    }

    /// Build a catalog from an already-populated `fontdb::Database`.
    pub fn from_fontdb(db: &Database) -> Self {
        struct Candidate {
            id: fontdb::ID,
            source: FontSourceRef,
            style: Style,
            weight: u16,
            stretch: Stretch,
        }

        let mut grouped: BTreeMap<String, Vec<Candidate>> = BTreeMap::new();

        for face in db.faces() {
            let Some((raw_family, _)) = face.families.first() else {
                continue;
            };
            let family = raw_family.trim();
            if family.is_empty() || family.starts_with('@') || family.starts_with('.') {
                continue;
            }
            let path = match &face.source {
                Source::File(p) => p.clone(),
                Source::SharedFile(p, _) => p.clone(),
                Source::Binary(_) => continue,
            };
            grouped
                .entry(family.to_owned())
                .or_default()
                .push(Candidate {
                    id: face.id,
                    source: FontSourceRef {
                        path,
                        index: face.index,
                    },
                    style: face.style,
                    weight: face.weight.0,
                    stretch: face.stretch,
                });
        }

        let mut all_fonts = Vec::with_capacity(grouped.len());
        let mut monospace_fonts = Vec::new();

        for (family, candidates) in grouped {
            let Some(reg) = candidates.iter().min_by_key(|c| regular_face_rank(c.style, c.stretch, c.weight)) else {
                continue;
            };

            let metrics = db
                .with_face_data(reg.id, inspect_sfnt_face)
                .unwrap_or_default();
            if !metrics.usable_text {
                continue;
            }

            let bold = candidates
                .iter()
                .filter(|c| c.id != reg.id && c.style == Style::Normal && c.weight >= 600)
                .min_by_key(|c| bold_face_rank(c.stretch, c.weight))
                .map(|c| c.source.clone());

            let entry = SystemFontEntry {
                family,
                regular: reg.source.clone(),
                bold,
                is_monospace: metrics.strict_monospace,
            };
            if entry.is_monospace {
                monospace_fonts.push(entry.clone());
            }
            all_fonts.push(entry);
        }

        all_fonts.sort_by(|a, b| {
            a.family
                .to_ascii_lowercase()
                .cmp(&b.family.to_ascii_lowercase())
                .then_with(|| a.family.cmp(&b.family))
        });
        monospace_fonts.sort_by(|a, b| {
            a.family
                .to_ascii_lowercase()
                .cmp(&b.family.to_ascii_lowercase())
                .then_with(|| a.family.cmp(&b.family))
        });

        Self {
            all_fonts,
            monospace_fonts,
        }
    }

    /// Build a catalog directly from pre-constructed entries (useful for unit tests).
    #[cfg(test)]
    pub fn from_entries(entries: Vec<SystemFontEntry>) -> Self {
        let mut all_fonts = entries;
        all_fonts.sort_by(|a, b| {
            a.family
                .to_ascii_lowercase()
                .cmp(&b.family.to_ascii_lowercase())
                .then_with(|| a.family.cmp(&b.family))
        });
        let monospace_fonts = all_fonts
            .iter()
            .filter(|e| e.is_monospace)
            .cloned()
            .collect();
        Self {
            all_fonts,
            monospace_fonts,
        }
    }

    /// All discovered usable system text fonts (for the preview area).
    pub fn preview_fonts(&self) -> &[SystemFontEntry] {
        &self.all_fonts
    }

    /// Strictly equal-width system fonts (for the edit area).
    pub fn editor_fonts(&self) -> &[SystemFontEntry] {
        &self.monospace_fonts
    }

    /// Look up a strictly equal-width font for the edit area (case-insensitive).
    pub fn find_editor_font(&self, family: &str) -> Option<&SystemFontEntry> {
        let needle = family.trim();
        if needle.is_empty() {
            return None;
        }
        self.monospace_fonts
            .iter()
            .find(|e| e.family.eq_ignore_ascii_case(needle))
    }

    /// Look up any usable system font for the preview area (case-insensitive).
    pub fn find_preview_font(&self, family: &str) -> Option<&SystemFontEntry> {
        let needle = family.trim();
        if needle.is_empty() {
            return None;
        }
        self.all_fonts
            .iter()
            .find(|e| e.family.eq_ignore_ascii_case(needle))
    }
}

/// Active resolved font families currently installed into `egui::Context`.
#[derive(Debug, Clone, PartialEq)]
pub struct AppliedFonts {
    pub editor_family: FontFamily,
    pub preview_family: FontFamily,
    pub preview_bold_family: FontFamily,
    pub editor_font_name: Option<String>,
    pub preview_font_name: Option<String>,
    /// Multiplier applied to prose font size for monospace inline code in the preview pane,
    /// calibrated so inline code sits proportionally inside the active preview font's line height.
    pub preview_inline_code_scale: f32,
    pub generation: u64,
}

impl Default for AppliedFonts {
    fn default() -> Self {
        Self {
            editor_family: FontFamily::Monospace,
            preview_family: FontFamily::Proportional,
            preview_bold_family: FontFamily::Proportional,
            editor_font_name: None,
            preview_font_name: None,
            preview_inline_code_scale: DEFAULT_INLINE_CODE_SCALE,
            generation: 0,
        }
    }
}

/// Default inline-code multiplier for the default preview and monospace fonts
/// (`0.94 * REFERENCE_PREVIEW_VH / REFERENCE_MONO_VH`).
pub const DEFAULT_INLINE_CODE_SCALE: f32 = 0.89;

// MyMD no longer ships egui's bundled Hack and Ubuntu-Light (about 0.67 MB of the binary).
// The default fonts come from the system instead, scaled and given the line metrics those
// fonts had, so text sizes, row heights and inline-code sizing stay as they were.

/// Visual Latin height (see `measure_visual_height_ratio`) of the former default prose font.
const REFERENCE_PREVIEW_VH: f32 = 0.5874;
const REFERENCE_PREVIEW_ASCENT: f32 = 0.932;
/// Descent plus line gap of the former default prose font.
const REFERENCE_PREVIEW_BELOW_BASELINE: f32 = 0.217;
/// Visual Latin height of the former default monospace font.
const REFERENCE_MONO_VH: f32 = 0.6197;
const REFERENCE_MONO_ASCENT: f32 = 0.928;
const REFERENCE_MONO_BELOW_BASELINE: f32 = 0.236;

const DEFAULT_UI_DATA_KEY: &str = "mymd_default_ui";
const DEFAULT_MONO_DATA_KEY: &str = "mymd_default_mono";
const DEFAULT_ARABIC_FALLBACK_KEY: &str = "mymd_fallback_arabic";
const DEFAULT_HEBREW_FALLBACK_KEY: &str = "mymd_fallback_hebrew";
const EGUI_ICONS_DATA_KEY: &str = "egui-icons";

/// Default prose font files, best first.
fn default_ui_font_candidates() -> Vec<PathBuf> {
    font_candidates(
        &["segoeui.ttf", "arial.ttf", "tahoma.ttf"],
        &[
            "/System/Library/Fonts/Helvetica.ttc",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
        ],
    )
}

/// Default monospace font files, best first.
fn default_mono_font_candidates() -> Vec<PathBuf> {
    font_candidates(
        &["consola.ttf", "cour.ttf", "lucon.ttf"],
        &[
            "/System/Library/Fonts/Menlo.ttc",
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
            "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
        ],
    )
}

/// Curated Arabic fallback font files, best first.
fn arabic_fallback_font_candidates() -> Vec<PathBuf> {
    font_candidates(
        &["segoeui.ttf", "tahoma.ttf", "arial.ttf"],
        &[
            "/System/Library/Fonts/GeezaPro.ttc",
            "/System/Library/Fonts/Supplemental/Arial.ttf",
            "/usr/share/fonts/truetype/noto/NotoSansArabic-Regular.ttf",
            "/usr/share/fonts/noto/NotoSansArabic-Regular.ttf",
            "/usr/share/fonts/truetype/noto/NotoNaskhArabic-Regular.ttf",
            "/usr/share/fonts/noto/NotoNaskhArabic-Regular.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
        ],
    )
}

/// Curated Hebrew fallback font files, best first.
fn hebrew_fallback_font_candidates() -> Vec<PathBuf> {
    font_candidates(
        &["segoeui.ttf", "tahoma.ttf", "arial.ttf"],
        &[
            "/System/Library/Fonts/Supplemental/ArialHB.ttc",
            "/System/Library/Fonts/SFHebrew.ttf",
            "/System/Library/Fonts/Supplemental/Arial.ttf",
            "/usr/share/fonts/truetype/noto/NotoSansHebrew-Regular.ttf",
            "/usr/share/fonts/noto/NotoSansHebrew-Regular.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
        ],
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CjkRegion {
    TraditionalChinese,
    SimplifiedChinese,
    Japanese,
    Korean,
}

fn system_locale_tag() -> Option<String> {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetUserDefaultLocaleName(lp_locale_name: *mut u16, cch_locale_name: i32) -> i32;
        }
        let mut buf = [0u16; 85];
        // SAFETY: `buf` is a writable stack buffer of 85 UTF-16 code units (`LOCALE_NAME_MAX_LENGTH`).
        let len = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
        if len > 1 {
            return Some(String::from_utf16_lossy(&buf[..(len as usize - 1)]));
        }
        None
    }
    #[cfg(not(windows))]
    {
        for key in ["LC_ALL", "LC_CTYPE", "LANG"] {
            if let Ok(val) = std::env::var(key) {
                let trimmed = val.trim();
                if !trimmed.is_empty() && trimmed != "C" && trimmed != "POSIX" {
                    let tag = trimmed
                        .split('.')
                        .next()
                        .unwrap_or(trimmed)
                        .replace('_', "-");
                    return Some(tag);
                }
            }
        }
        None
    }
}

fn cjk_region_from_locale(locale: Option<&str>) -> CjkRegion {
    let Some(raw) = locale else {
        return CjkRegion::SimplifiedChinese;
    };
    let tag = raw.trim().replace('_', "-").to_ascii_lowercase();
    if tag.starts_with("ja") {
        CjkRegion::Japanese
    } else if tag.starts_with("ko") {
        CjkRegion::Korean
    } else if tag.starts_with("zh")
        && (tag.contains("-hant")
            || tag.contains("-tw")
            || tag.contains("-hk")
            || tag.contains("-mo"))
    {
        CjkRegion::TraditionalChinese
    } else {
        CjkRegion::SimplifiedChinese
    }
}

/// Platform CJK outline font files ordered by regional preference (best first).
fn cjk_fallback_font_candidates(region: CjkRegion) -> Vec<PathBuf> {
    let win: &[&str] = match region {
        CjkRegion::TraditionalChinese => &[
            "msjh.ttc",
            "msyh.ttc",
            "YuGothR.ttc",
            "malgun.ttf",
            "mingliu.ttc",
            "simsun.ttc",
            "msgothic.ttc",
        ],
        CjkRegion::Japanese => &[
            "YuGothR.ttc",
            "meiryo.ttc",
            "msgothic.ttc",
            "msyh.ttc",
            "msjh.ttc",
            "malgun.ttf",
        ],
        CjkRegion::Korean => &[
            "malgun.ttf",
            "msyh.ttc",
            "msjh.ttc",
            "YuGothR.ttc",
            "meiryo.ttc",
        ],
        CjkRegion::SimplifiedChinese => &[
            "msyh.ttc",
            "msjh.ttc",
            "YuGothR.ttc",
            "malgun.ttf",
            "meiryo.ttc",
            "simsun.ttc",
            "mingliu.ttc",
            "msgothic.ttc",
        ],
    };
    let other: &[&str] = match region {
        CjkRegion::TraditionalChinese => &[
            "/System/Library/Fonts/PingFang.ttc",
            "/System/Library/Fonts/STHeiti Light.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
            "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc",
            "/System/Library/Fonts/AppleSDGothicNeo.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansTC-Regular.otf",
            "/usr/share/fonts/opentype/noto/NotoSansSC-Regular.otf",
            "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
            "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
            "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        ],
        CjkRegion::Japanese => &[
            "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
            "/System/Library/Fonts/PingFang.ttc",
            "/System/Library/Fonts/AppleSDGothicNeo.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansJP-Regular.otf",
            "/usr/share/fonts/opentype/noto/NotoSansSC-Regular.otf",
            "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
            "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        ],
        CjkRegion::Korean => &[
            "/System/Library/Fonts/AppleSDGothicNeo.ttc",
            "/System/Library/Fonts/PingFang.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansKR-Regular.otf",
            "/usr/share/fonts/opentype/noto/NotoSansSC-Regular.otf",
            "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
            "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        ],
        CjkRegion::SimplifiedChinese => &[
            "/System/Library/Fonts/PingFang.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
            "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc",
            "/System/Library/Fonts/STHeiti Light.ttc",
            "/System/Library/Fonts/AppleSDGothicNeo.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansSC-Regular.otf",
            "/usr/share/fonts/opentype/noto/NotoSansTC-Regular.otf",
            "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
            "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
            "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        ],
    };
    font_candidates(win, other)
}

/// Returns `true` for characters whose Unicode script is `Common` (or fullwidth Latin/ASCII)
/// that `egui_system_font_provider` 0.37 fails to resolve because generic OS families lack them
/// and only CJK fonts provide their glyphs (e.g. `１；２；３；`, `：＂｜（）`, `、。「」〜`, `￥`, `①`).
fn needs_cjk_fallback(ch: char) -> bool {
    matches!(
        ch as u32,
        0x2027               // HYPHENATION POINT `‧`
        | 0x203B             // REFERENCE MARK `※`
        | 0x2460..=0x24FF    // Enclosed Alphanumerics (`①`..`⑳`)
        | 0x25CE             // BULLSEYE `◎`
        | 0x3000..=0x303F    // CJK Symbols and Punctuation (`　`, `、`, `。`, `「`, `」`, `〜`, …)
        | 0x3200..=0x33FF    // Enclosed CJK Letters & Months, CJK Compatibility
        | 0xFE10..=0xFE1F    // Vertical Forms
        | 0xFE30..=0xFE6F    // CJK Compatibility Forms & Small Form Variants
        | 0xFF00..=0xFFEF    // Halfwidth and Fullwidth Forms (`１`, `；`, `：`, `Ａ`, `￥`, …)
    )
}

struct FallbackFontSlot {
    path: PathBuf,
    name: String,
    /// `None` = not read yet; `Some(None)` = unreadable/invalid; `Some(Some(data))` = loaded.
    loaded: Option<Option<FontData>>,
}

/// Lazy fallback [`FontProvider`] installed after `eframe`'s `SystemFontProvider`.
///
/// `egui_system_font_provider` 0.37 only queries generic families (`Consolas`, `Segoe UI`,
/// `Times New Roman`, …) for characters whose Unicode script is `Common` — which includes all
/// fullwidth digits/punctuation (`１；２；３；`, `（`, `）`, `：`, `￥`) and CJK punctuation
/// (`、`, `。`, `「`, `」`). When a family (typically `Monospace` in the editor) has not yet
/// discovered a CJK font from a Han character, those characters fall through to `.notdef` tofu.
/// This provider lazily loads the locale-preferred system CJK outline font on demand.
struct ScriptlessFallbackFontProvider {
    slots: Mutex<Vec<FallbackFontSlot>>,
}

impl ScriptlessFallbackFontProvider {
    fn for_system() -> Self {
        let region = cjk_region_from_locale(system_locale_tag().as_deref());
        Self::for_region(region)
    }

    fn for_region(region: CjkRegion) -> Self {
        let mut slots = Vec::new();
        // Keep at most one primary CJK outline font (first existing on disk) so a miss never
        // reads multiple ~20 MB CJK collections into memory.
        if let Some(cjk_path) = cjk_fallback_font_candidates(region)
            .into_iter()
            .find(|p| p.is_file())
        {
            let file_stem = cjk_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("cjk");
            slots.push(FallbackFontSlot {
                name: format!("mymd_cjk_fallback:{file_stem}:0"),
                path: cjk_path,
                loaded: None,
            });
        }
        Self {
            slots: Mutex::new(slots),
        }
    }
}

impl FontProvider for ScriptlessFallbackFontProvider {
    fn font_for(&self, request: &FallbackRequest<'_>) -> Option<FontInsert> {
        let base_char = request.cluster.chars().next()?;
        if !needs_cjk_fallback(base_char) {
            return None;
        }
        let mut slots = self.slots.lock().ok()?;
        for slot in slots.iter_mut() {
            if slot.loaded.is_none() {
                let loaded = std::fs::read(&slot.path).ok().and_then(|mut raw| {
                    strip_monochrome_bitmap_tables(&mut raw);
                    let has_outlines = resolve_sfnt_face_offset(&raw, 0)
                        .and_then(|off| parse_sfnt_tables(&raw, off))
                        .is_some_and(|t| t.has_outlines);
                    has_outlines.then(|| FontData::from_blob(Arc::new(raw), 0))
                });
                slot.loaded = Some(loaded);
            }
            if let Some(Some(data)) = &slot.loaded
                && sfnt_face_covers_char(data.bytes(), data.index, base_char)
            {
                return Some(FontInsert::new(
                    &slot.name,
                    data.clone(),
                    vec![InsertFontFamily {
                        family: request.family.clone(),
                        priority: FontPriority::Lowest,
                    }],
                ));
            }
        }
        None
    }
}

fn ensure_fallback_font_provider(ctx: &egui::Context) {
    let id = egui::Id::unique("mymd_scriptless_fallback_font_provider");
    let already_installed = ctx.data_mut(|d| {
        let flag = d.get_temp_mut_or_default::<bool>(id);
        let prev = *flag;
        *flag = true;
        prev
    });
    if !already_installed {
        static PROVIDER: OnceLock<Arc<ScriptlessFallbackFontProvider>> = OnceLock::new();
        let provider = Arc::clone(
            PROVIDER.get_or_init(|| Arc::new(ScriptlessFallbackFontProvider::for_system())),
        );
        ctx.add_font_provider(provider);
    }
}

fn font_candidates(windows_files: &[&str], other_paths: &[&str]) -> Vec<PathBuf> {
    if cfg!(windows) {
        let windir = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
        let fonts = PathBuf::from(windir).join("Fonts");
        windows_files.iter().map(|f| fonts.join(f)).collect()
    } else {
        other_paths.iter().map(PathBuf::from).collect()
    }
}

/// Load the first usable font among `candidates`, scaled so its visual height matches
/// `reference_vh` and with its line metrics set to `ascent` / `below_baseline` (fractions
/// of the scaled em).
fn load_default_face(
    candidates: &[PathBuf],
    require_monospace: bool,
    reference_vh: f32,
    ascent: f32,
    below_baseline: f32,
) -> Option<Arc<FontData>> {
    candidates.iter().find_map(|path| {
        let mut raw = std::fs::read(path).ok()?;
        strip_monochrome_bitmap_tables(&mut raw);
        let face = inspect_sfnt_face(&raw, 0);
        if !face.usable_text || (require_monospace && !face.strict_monospace) {
            return None;
        }
        let scale = measure_visual_height_ratio(&raw, 0)
            .filter(|&vh| vh > 0.05)
            .map_or(1.0, |vh| (reference_vh / vh).clamp(0.8, 1.25));
        normalize_sfnt_vertical_metrics(&mut raw, 0, ascent / scale, below_baseline / scale);
        let mut data = FontData::from_blob(Arc::new(raw), 0);
        if (scale - 1.0).abs() > 0.01 {
            data = data.tweak(FontTweak {
                scale,
                ..Default::default()
            });
        }
        Some(Arc::new(data))
    })
}

/// Load the first fallback font among `candidates` that covers `required_char`, normalizing
/// its vertical metrics with the widened Arabic/Hebrew bounds so stacked diacritics are not clipped.
fn load_rtl_fallback_face(candidates: &[PathBuf], required_char: char) -> Option<Arc<FontData>> {
    candidates.iter().find_map(|path| {
        let mut raw = std::fs::read(path).ok()?;
        strip_monochrome_bitmap_tables(&mut raw);
        let face = inspect_sfnt_face(&raw, 0);
        if !face.usable_text || !sfnt_face_covers_char(&raw, 0, required_char) {
            return None;
        }
        let scale = measure_visual_height_ratio(&raw, 0)
            .filter(|&vh| vh > 0.05)
            .map_or(1.0, |vh| (REFERENCE_PREVIEW_VH / vh).clamp(0.8, 1.25));
        let ((min_asc, max_asc), (min_desc, max_desc)) = preview_vertical_metric_bounds(true);
        let raw_v = read_sfnt_vertical_metrics(&raw, 0);
        let target_asc_scaled = (raw_v.map_or(1.05, |v| v.ascent_ratio) * scale).clamp(min_asc, max_asc);
        let target_desc_scaled = (raw_v.map_or(0.30, |v| v.descent_ratio) * scale).clamp(min_desc, max_desc);
        normalize_sfnt_vertical_metrics(
            &mut raw,
            0,
            target_asc_scaled / scale,
            target_desc_scaled / scale,
        );
        let mut data = FontData::from_blob(Arc::new(raw), 0);
        if (scale - 1.0).abs() > 0.01 {
            data = data.tweak(FontTweak {
                scale,
                ..Default::default()
            });
        }
        Some(Arc::new(data))
    })
}

/// The default prose, monospace, and RTL fallback faces, read from disk once per `FontManager`.
struct DefaultFaces {
    ui: Option<Arc<FontData>>,
    mono: Option<Arc<FontData>>,
    arabic_fallback: Option<Arc<FontData>>,
    hebrew_fallback: Option<Arc<FontData>>,
}

impl DefaultFaces {
    fn load() -> Self {
        let ui = load_default_face(
            &default_ui_font_candidates(),
            false,
            REFERENCE_PREVIEW_VH,
            REFERENCE_PREVIEW_ASCENT,
            REFERENCE_PREVIEW_BELOW_BASELINE,
        );
        let mono = load_default_face(
            &default_mono_font_candidates(),
            true,
            REFERENCE_MONO_VH,
            REFERENCE_MONO_ASCENT,
            REFERENCE_MONO_BELOW_BASELINE,
        );
        let ui_covers_arabic = ui
            .as_ref()
            .is_some_and(|f| sfnt_face_covers_arabic(f.bytes(), f.index));
        let ui_covers_hebrew = ui
            .as_ref()
            .is_some_and(|f| sfnt_face_covers_hebrew(f.bytes(), f.index));

        let arabic_fallback = if ui_covers_arabic {
            None
        } else {
            load_rtl_fallback_face(&arabic_fallback_font_candidates(), '\u{0627}')
        };

        let arabic_also_covers_hebrew = arabic_fallback
            .as_ref()
            .is_some_and(|f| sfnt_face_covers_hebrew(f.bytes(), f.index));
        let hebrew_fallback = if ui_covers_hebrew || arabic_also_covers_hebrew {
            None
        } else {
            load_rtl_fallback_face(&hebrew_fallback_font_candidates(), '\u{05D0}')
        };

        Self {
            ui,
            mono,
            arabic_fallback,
            hebrew_fallback,
        }
    }

    /// `FontDefinitions` with the default faces, Arabic/Hebrew fallbacks when needed, and egui's
    /// icon glyphs. Other missing scripts (CJK, emoji, ...) come from eframe's system font fallback.
    fn definitions(&self) -> FontDefinitions {
        let mut defs = FontDefinitions::empty();
        let mut mono_chain = Vec::new();
        let mut prop_chain = Vec::new();
        if let Some(mono) = &self.mono {
            defs.font_data
                .insert(DEFAULT_MONO_DATA_KEY.to_owned(), Arc::clone(mono));
            mono_chain.push(DEFAULT_MONO_DATA_KEY.to_owned());
        }
        if let Some(ui) = &self.ui {
            defs.font_data
                .insert(DEFAULT_UI_DATA_KEY.to_owned(), Arc::clone(ui));
            // Also the monospace fallback, for symbols such as `√`.
            mono_chain.push(DEFAULT_UI_DATA_KEY.to_owned());
            prop_chain.push(DEFAULT_UI_DATA_KEY.to_owned());
        }
        if let Some(ar) = &self.arabic_fallback {
            defs.font_data
                .insert(DEFAULT_ARABIC_FALLBACK_KEY.to_owned(), Arc::clone(ar));
            mono_chain.push(DEFAULT_ARABIC_FALLBACK_KEY.to_owned());
            prop_chain.push(DEFAULT_ARABIC_FALLBACK_KEY.to_owned());
        }
        if let Some(he) = &self.hebrew_fallback {
            defs.font_data
                .insert(DEFAULT_HEBREW_FALLBACK_KEY.to_owned(), Arc::clone(he));
            mono_chain.push(DEFAULT_HEBREW_FALLBACK_KEY.to_owned());
            prop_chain.push(DEFAULT_HEBREW_FALLBACK_KEY.to_owned());
        }
        // The few `egui::special_emojis` icons, which no platform font has.
        defs.font_data.insert(
            EGUI_ICONS_DATA_KEY.to_owned(),
            Arc::new(
                FontData::from_static(epaint_default_fonts::EGUI_ICONS).tweak(FontTweak {
                    scale: 0.90,
                    ..Default::default()
                }),
            ),
        );
        mono_chain.push(EGUI_ICONS_DATA_KEY.to_owned());
        prop_chain.push(EGUI_ICONS_DATA_KEY.to_owned());
        defs.families.insert(FontFamily::Monospace, mono_chain);
        defs.families.insert(FontFamily::Proportional, prop_chain);
        defs
    }
}

/// Target visual height of inline code relative to the surrounding preview prose.
const INLINE_CODE_VISUAL_RATIO: f32 = 0.94;

const MIN_PREVIEW_FONT_SCALE: f32 = 0.85;
const MAX_PREVIEW_FONT_SCALE: f32 = 1.55;
const MIN_INLINE_CODE_SCALE: f32 = 0.55;
const MAX_INLINE_CODE_SCALE: f32 = 0.94;
const MIN_PREVIEW_ASCENT_RATIO: f32 = 0.88;
const MAX_PREVIEW_ASCENT_RATIO: f32 = 1.15;
const MIN_PREVIEW_DESCENT_RATIO: f32 = 0.15;
const MAX_PREVIEW_DESCENT_RATIO: f32 = 0.30;
const MIN_RTL_PREVIEW_ASCENT_RATIO: f32 = 0.95;
const MAX_RTL_PREVIEW_ASCENT_RATIO: f32 = 1.30;
const MIN_RTL_PREVIEW_DESCENT_RATIO: f32 = 0.25;
const MAX_RTL_PREVIEW_DESCENT_RATIO: f32 = 0.45;

/// Vertical metric clamp bounds `((min_ascent, max_ascent), (min_descent, max_descent))` as
/// fractions of em. Faces covering Arabic or Hebrew receive widened bounds so stacked harakat,
/// Arabic descenders, and Hebrew niqqud are not clipped.
pub(crate) fn preview_vertical_metric_bounds(covers_arabic_or_hebrew: bool) -> ((f32, f32), (f32, f32)) {
    if covers_arabic_or_hebrew {
        (
            (MIN_RTL_PREVIEW_ASCENT_RATIO, MAX_RTL_PREVIEW_ASCENT_RATIO),
            (MIN_RTL_PREVIEW_DESCENT_RATIO, MAX_RTL_PREVIEW_DESCENT_RATIO),
        )
    } else {
        (
            (MIN_PREVIEW_ASCENT_RATIO, MAX_PREVIEW_ASCENT_RATIO),
            (MIN_PREVIEW_DESCENT_RATIO, MAX_PREVIEW_DESCENT_RATIO),
        )
    }
}

/// Manages asynchronous system font discovery, file byte caching, and `egui::FontDefinitions` updates.
pub struct FontManager {
    catalog: SystemFontCatalog,
    scanning: bool,
    rx: Option<mpsc::Receiver<SystemFontCatalog>>,
    blob_cache: HashMap<PathBuf, Arc<Vec<u8>>>,
    default_faces: Option<DefaultFaces>,
    applied: AppliedFonts,
}

impl Default for FontManager {
    fn default() -> Self {
        Self::new()
    }
}

impl FontManager {
    pub fn new() -> Self {
        Self {
            catalog: SystemFontCatalog::default(),
            scanning: false,
            rx: None,
            blob_cache: HashMap::new(),
            default_faces: None,
            applied: AppliedFonts::default(),
        }
    }

    /// Kick off a non-blocking background scan of installed system fonts.
    pub fn start_scan(&mut self, ctx: egui::Context) {
        if self.scanning {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.scanning = true;
        let _ = std::thread::Builder::new()
            .name("mymd-font-scanner".to_owned())
            .spawn(move || {
                let catalog = SystemFontCatalog::scan_system_fonts();
                let _ = tx.send(catalog);
                ctx.request_repaint();
            });
    }

    /// Poll for completion of the background font scan. Returns `true` on the frame it completes.
    pub fn poll_scan(&mut self) -> bool {
        let Some(rx) = self.rx.as_ref() else {
            return false;
        };
        match rx.try_recv() {
            Ok(catalog) => {
                self.catalog = catalog;
                self.scanning = false;
                self.rx = None;
                true
            }
            Err(mpsc::TryRecvError::Empty) => false,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.scanning = false;
                self.rx = None;
                false
            }
        }
    }

    pub fn is_scanning(&self) -> bool {
        self.scanning
    }

    pub fn catalog(&self) -> &SystemFontCatalog {
        &self.catalog
    }

    pub fn applied(&self) -> &AppliedFonts {
        &self.applied
    }

    /// Build and apply `FontDefinitions` for the requested `(editor_font, preview_font)` pair.
    ///
    /// Always registers the custom `editor`, `preview`, and `preview_bold` families so switching
    /// fonts never leaves an unregistered `FontFamily::Name` in `egui`.
    pub fn apply_to_context(
        &mut self,
        ctx: &egui::Context,
        editor_font: Option<&str>,
        preview_font: Option<&str>,
    ) -> AppliedFonts {
        let mut defs = self
            .default_faces
            .get_or_insert_with(DefaultFaces::load)
            .definitions();

        let default_mono_chain = defs
            .families
            .get(&FontFamily::Monospace)
            .cloned()
            .unwrap_or_default();
        let default_prop_chain = defs
            .families
            .get(&FontFamily::Proportional)
            .cloned()
            .unwrap_or_default();

        // 1. Edit area: strictly equal-width fonts only.
        let mut editor_chain = default_mono_chain.clone();
        let mut editor_family = FontFamily::Monospace;
        let mut editor_font_name = None;

        if let Some(requested) = editor_font
            && let Some(entry) = self.catalog.find_editor_font(requested).cloned()
            && let Some(font_data) = self.load_font_data(&entry.regular)
        {
            defs.font_data
                .insert(EDITOR_DATA_KEY.to_owned(), Arc::new(font_data));
            editor_chain.insert(0, EDITOR_DATA_KEY.to_owned());
            editor_family = editor_font_family();
            editor_font_name = Some(entry.family);
        }
        defs.families.insert(editor_font_family(), editor_chain);

        // 2. Preview area: any usable system text font (+ dedicated bold face when available).
        let (ref_preview_vh, ref_mono_vh) = (REFERENCE_PREVIEW_VH, REFERENCE_MONO_VH);
        let ref_mono_below_baseline = REFERENCE_MONO_BELOW_BASELINE;
        let mut preview_chain = default_prop_chain.clone();
        let mut preview_bold_chain = default_prop_chain;
        let mut preview_family = FontFamily::Proportional;
        let mut preview_bold_family = FontFamily::Proportional;
        let mut preview_font_name = None;
        let mut preview_inline_code_scale =
            compute_inline_code_scale(ref_preview_vh, 1.0, ref_mono_vh);

        if let Some(requested) = preview_font
            && let Some(entry) = self.catalog.find_preview_font(requested).cloned()
            && let Some(regular_data) = self.load_font_data(&entry.regular)
        {
            let font_vh = measure_visual_height_ratio(regular_data.bytes(), regular_data.index);
            let preview_scale = compute_preview_font_scale(font_vh, ref_preview_vh);
            preview_inline_code_scale = compute_inline_code_scale(
                font_vh.unwrap_or(ref_preview_vh),
                preview_scale,
                ref_mono_vh,
            );

            // Normalize preview vertical metrics (ascent, descent, lineGap) in-memory so fonts
            // with tall calligraphic/diacritic boxes (e.g. Amiri Quran, Gabriola, Microsoft
            // Himalaya, Calibri) keep natural line spacing and align baselines cleanly with
            // inline code pills (`epaint` aligns mixed sections via `Align::BOTTOM`, so matching
            // `descent + lineGap` makes `y_code == y_prose`).
            let raw_asc = read_sfnt_vertical_metrics(regular_data.bytes(), regular_data.index)
                .map_or(0.95, |v| v.ascent_ratio);
            let covers_rtl = sfnt_face_covers_arabic(regular_data.bytes(), regular_data.index)
                || sfnt_face_covers_hebrew(regular_data.bytes(), regular_data.index);
            let ((min_asc, max_asc), (min_desc, max_desc)) =
                preview_vertical_metric_bounds(covers_rtl);
            let target_asc_scaled = (raw_asc * preview_scale).clamp(min_asc, max_asc);
            let target_desc_scaled = (ref_mono_below_baseline * preview_inline_code_scale)
                .clamp(min_desc, max_desc);
            let target_asc_ratio = target_asc_scaled / preview_scale;
            let target_desc_ratio = target_desc_scaled / preview_scale;

            let regular_data = build_normalized_preview_font_data(
                &regular_data,
                preview_scale,
                target_asc_ratio,
                target_desc_ratio,
            );

            defs.font_data
                .insert(PREVIEW_DATA_KEY.to_owned(), Arc::new(regular_data));
            preview_chain.insert(0, PREVIEW_DATA_KEY.to_owned());
            preview_bold_chain.insert(0, PREVIEW_DATA_KEY.to_owned());
            preview_family = preview_font_family();
            preview_bold_family = preview_font_family();

            if let Some(bold_ref) = entry.bold.as_ref()
                && let Some(bold_data) = self.load_font_data(bold_ref)
            {
                let bold_data = build_normalized_preview_font_data(
                    &bold_data,
                    preview_scale,
                    target_asc_ratio,
                    target_desc_ratio,
                );
                defs.font_data
                    .insert(PREVIEW_BOLD_DATA_KEY.to_owned(), Arc::new(bold_data));
                preview_bold_chain.insert(0, PREVIEW_BOLD_DATA_KEY.to_owned());
                preview_bold_family = preview_bold_font_family();
            }

            preview_font_name = Some(entry.family);
        }
        defs.families.insert(preview_font_family(), preview_chain);
        defs.families
            .insert(preview_bold_font_family(), preview_bold_chain);

        ensure_fallback_font_provider(ctx);
        ctx.set_fonts(defs);

        // Keep only recently used blobs in cache to bound memory usage.
        if self.blob_cache.len() > 16 {
            self.blob_cache.clear();
        }

        let next_gen = self.applied.generation.wrapping_add(1);
        self.applied = AppliedFonts {
            editor_family,
            preview_family,
            preview_bold_family,
            editor_font_name,
            preview_font_name,
            preview_inline_code_scale,
            generation: next_gen,
        };
        self.applied.clone()
    }

    fn load_font_data(&mut self, src: &FontSourceRef) -> Option<FontData> {
        let bytes = if let Some(cached) = self.blob_cache.get(&src.path) {
            Arc::clone(cached)
        } else {
            let mut raw = std::fs::read(&src.path).ok()?;
            // Work around epaint 0.37 treating monochrome EBDT bitmap strikes as untintable
            // color glyphs (which renders fonts like Lucida Console / MingLiU / MS Gothic as
            // solid white, ignoring theme & syntax colors). Removing the monochrome bitmap
            // table records forces epaint to rasterize the font's scalable vector outlines.
            strip_monochrome_bitmap_tables(&mut raw);
            let arc = Arc::new(raw);
            self.blob_cache.insert(src.path.clone(), Arc::clone(&arc));
            arc
        };
        Some(FontData::from_blob(bytes, src.index))
    }
}

/// Apply the preview font family to all proportional `TextStyle` entries inside a scoped `egui::Ui`.
pub fn apply_preview_font_to_style(style: &mut egui::Style, preview_family: &FontFamily) {
    if *preview_family == FontFamily::Proportional {
        return;
    }
    for font_id in style.text_styles.values_mut() {
        if font_id.family == FontFamily::Proportional {
            font_id.family = preview_family.clone();
        }
    }
}

/// Resolve the active preview prose `FontFamily` from the current `Ui` style.
pub fn preview_prose_family_from_ui(ui: &egui::Ui) -> FontFamily {
    ui.style()
        .text_styles
        .get(&egui::TextStyle::Body)
        .map(|f| f.family.clone())
        .unwrap_or(FontFamily::Proportional)
}

fn regular_face_rank(style: Style, stretch: Stretch, weight: u16) -> (u8, u16, u16) {
    let style_rank = match style {
        Style::Normal => 0,
        Style::Oblique => 1,
        Style::Italic => 2,
    };
    let stretch_diff = stretch.to_number().abs_diff(Stretch::Normal.to_number());
    let weight_diff = weight.abs_diff(Weight::NORMAL.0);
    (style_rank, stretch_diff, weight_diff)
}

fn bold_face_rank(stretch: Stretch, weight: u16) -> (u16, u16) {
    let stretch_diff = stretch.to_number().abs_diff(Stretch::Normal.to_number());
    let weight_diff = weight.abs_diff(Weight::BOLD.0);
    (stretch_diff, weight_diff)
}

/// Metrics extracted directly from an SFNT (`ttf`/`otf`/`ttc`) face's `cmap`, `hhea`, and `hmtx` tables.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SfntFaceMetrics {
    /// True if the face has a valid Unicode `cmap` mapping basic Latin letters, digits, and space
    /// to non-zero glyphs with positive advance widths (filters out icon/dingbat/symbol fonts).
    pub usable_text: bool,
    /// True if every printable ASCII character (`0x20..=0x7E`) maps to a non-zero glyph ID in a
    /// Unicode `cmap` subtable AND has the exact same positive horizontal advance width in `hmtx`.
    pub strict_monospace: bool,
}

/// Returns `true` if the SFNT face at `face_index` maps `ch` to a non-zero glyph ID in its
/// Unicode `cmap` subtable.
pub fn sfnt_face_covers_char(data: &[u8], face_index: u32, ch: char) -> bool {
    let Some(sfnt_offset) = resolve_sfnt_face_offset(data, face_index) else {
        return false;
    };
    let Some(tables) = parse_sfnt_tables(data, sfnt_offset) else {
        return false;
    };
    let Some(unicode_cmap) = tables.cmap.and_then(find_best_unicode_cmap_subtable) else {
        return false;
    };
    lookup_cmap_glyph(unicode_cmap, ch as u32).is_some_and(|gid| gid != 0)
}

/// Returns `true` if the SFNT face covers Arabic (`U+0627` ARABIC LETTER ALEF).
pub fn sfnt_face_covers_arabic(data: &[u8], face_index: u32) -> bool {
    sfnt_face_covers_char(data, face_index, '\u{0627}')
}

/// Returns `true` if the SFNT face covers Hebrew (`U+05D0` HEBREW LETTER ALEF).
pub fn sfnt_face_covers_hebrew(data: &[u8], face_index: u32) -> bool {
    sfnt_face_covers_char(data, face_index, '\u{05D0}')
}

/// Inspect a raw TrueType/OpenType/TTC font buffer at `face_index` to determine whether it is a
/// usable text font and whether it is strictly equal-width across all printable ASCII characters.
pub fn inspect_sfnt_face(data: &[u8], face_index: u32) -> SfntFaceMetrics {
    let Some(sfnt_offset) = resolve_sfnt_face_offset(data, face_index) else {
        return SfntFaceMetrics::default();
    };
    let Some(tables) = parse_sfnt_tables(data, sfnt_offset) else {
        return SfntFaceMetrics::default();
    };
    if !tables.has_outlines {
        return SfntFaceMetrics::default();
    }
    let (Some(cmap), Some(hhea), Some(hmtx)) = (tables.cmap, tables.hhea, tables.hmtx) else {
        return SfntFaceMetrics::default();
    };
    let Some(num_h_metrics) = read_u16_be(hhea, 34).map(usize::from) else {
        return SfntFaceMetrics::default();
    };
    if num_h_metrics == 0 || hmtx.len() < num_h_metrics * 4 {
        return SfntFaceMetrics::default();
    }
    let Some(unicode_cmap) = find_best_unicode_cmap_subtable(cmap) else {
        return SfntFaceMetrics::default();
    };

    let advance_for_char = |ch: char| -> Option<u16> {
        let gid = lookup_cmap_glyph(unicode_cmap, ch as u32)?;
        if gid == 0 {
            return None;
        }
        let metric_idx = (gid as usize).min(num_h_metrics - 1);
        let adv = read_u16_be(hmtx, metric_idx * 4)?;
        (adv > 0).then_some(adv)
    };

    // Basic usability check: must map core Latin letters/digits/space, OR core Arabic letters
    // (U+0627..=U+063A, U+0641..=U+064A), OR core Hebrew letters (U+05D0..=U+05EA).
    const REQUIRED_TEXT_CHARS: &[char] = &[' ', '0', '9', 'A', 'Z', 'a', 'z'];
    let covers_latin = REQUIRED_TEXT_CHARS
        .iter()
        .all(|&ch| advance_for_char(ch).is_some());
    let covers_arabic = ('\u{0627}'..='\u{063A}')
        .chain('\u{0641}'..='\u{064A}')
        .all(|ch| advance_for_char(ch).is_some());
    let covers_hebrew = ('\u{05D0}'..='\u{05EA}').all(|ch| advance_for_char(ch).is_some());
    let usable_text = covers_latin || covers_arabic || covers_hebrew;
    if !usable_text {
        return SfntFaceMetrics {
            usable_text: false,
            strict_monospace: false,
        };
    }

    // Strict equal-width check: every printable ASCII character 0x20..=0x7E must exist
    // and share the exact same positive horizontal advance width.
    let mut expected_advance: Option<u16> = None;
    let mut strict_monospace = covers_latin;
    if strict_monospace {
        for byte in 0x20u8..=0x7Eu8 {
            let Some(adv) = advance_for_char(byte as char) else {
                strict_monospace = false;
                break;
            };
            match expected_advance {
                None => expected_advance = Some(adv),
                Some(first) if first != adv => {
                    strict_monospace = false;
                    break;
                }
                Some(_) => {}
            }
        }
    }

    SfntFaceMetrics {
        usable_text: true,
        strict_monospace,
    }
}

struct SfntTables<'a> {
    cmap: Option<&'a [u8]>,
    hhea: Option<&'a [u8]>,
    hmtx: Option<&'a [u8]>,
    head: Option<&'a [u8]>,
    os2: Option<&'a [u8]>,
    loca: Option<&'a [u8]>,
    glyf: Option<&'a [u8]>,
    has_outlines: bool,
}

fn build_normalized_preview_font_data(
    source: &FontData,
    preview_scale: f32,
    target_asc_ratio: f32,
    target_desc_ratio: f32,
) -> FontData {
    let mut bytes = source.bytes().to_vec();
    normalize_sfnt_vertical_metrics(&mut bytes, source.index, target_asc_ratio, target_desc_ratio);
    let mut data = FontData::from_blob(Arc::new(bytes), source.index);
    if (preview_scale - 1.0).abs() > 0.01 {
        data = data.tweak(FontTweak {
            scale: preview_scale,
            ..Default::default()
        });
    }
    data
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct SfntVerticalMetrics {
    /// Positive ascender distance above baseline, as a fraction of `unitsPerEm`.
    ascent_ratio: f32,
    /// Positive descender distance below baseline (`-descent`), as a fraction of `unitsPerEm`.
    descent_ratio: f32,
    /// Positive line gap / leading, as a fraction of `unitsPerEm`.
    leading_ratio: f32,
}

/// Read vertical line metrics (`ascent`, `descent`, `leading`) using the same precedence as
/// `skrifa::metrics::Metrics::new`: `OS/2` typographic metrics when `USE_TYPO_METRICS` (`0x0080`)
/// is set, otherwise `hhea` metrics, falling back to `OS/2` typo/win metrics.
fn read_sfnt_vertical_metrics(data: &[u8], face_index: u32) -> Option<SfntVerticalMetrics> {
    let sfnt_offset = resolve_sfnt_face_offset(data, face_index)?;
    let tables = parse_sfnt_tables(data, sfnt_offset)?;
    let upem = read_u16_be(tables.head?, 18)? as f32;
    if upem <= 0.0 {
        return None;
    }

    let os2_typo = tables.os2.and_then(|os2| {
        if os2.len() < 74 {
            return None;
        }
        let fs_selection = read_u16_be(os2, 62)?;
        let asc = read_i16_be(os2, 68)? as f32;
        let desc = read_i16_be(os2, 70)? as f32;
        let gap = read_i16_be(os2, 72)? as f32;
        Some(((fs_selection & 0x0080) != 0, asc, desc, gap))
    });

    let (asc, desc, gap) = if let Some((true, a, d, g)) = os2_typo {
        (a, d, g)
    } else if let Some(hhea) = tables.hhea
        && hhea.len() >= 10
        && let (Some(a), Some(d), Some(g)) = (
            read_i16_be(hhea, 4),
            read_i16_be(hhea, 6),
            read_i16_be(hhea, 8),
        )
        && (a != 0 || d != 0)
    {
        (a as f32, d as f32, g as f32)
    } else if let Some((_, a, d, g)) = os2_typo
        && (a != 0.0 || d != 0.0)
    {
        (a, d, g)
    } else if let Some(os2) = tables.os2
        && os2.len() >= 78
    {
        let a = read_u16_be(os2, 74)? as f32;
        let d = -(read_u16_be(os2, 76)? as f32);
        (a, d, 0.0)
    } else {
        return None;
    };

    Some(SfntVerticalMetrics {
        ascent_ratio: (asc / upem).max(0.0),
        descent_ratio: (-desc / upem).max(0.0),
        leading_ratio: (gap / upem).max(0.0),
    })
}

/// Patch `hhea` and `OS/2` vertical line metrics (`ascender`, `descender`, `lineGap`) in-place
/// for a single SFNT face inside an owned in-memory font buffer.
pub(crate) fn normalize_sfnt_vertical_metrics(
    data: &mut [u8],
    face_index: u32,
    target_ascent_ratio: f32,
    target_descent_ratio: f32,
) {
    let Some(sfnt_offset) = resolve_sfnt_face_offset(data, face_index) else {
        return;
    };
    let Some(num_tables) = read_u16_be(data, sfnt_offset + 4).map(usize::from) else {
        return;
    };
    let Some(records_start) = sfnt_offset.checked_add(12) else {
        return;
    };
    let Some(records_end) = records_start.checked_add(num_tables.saturating_mul(16)) else {
        return;
    };
    if records_end > data.len() {
        return;
    }

    let mut head_loc: Option<(usize, usize)> = None;
    let mut hhea_loc: Option<(usize, usize)> = None;
    let mut os2_loc: Option<(usize, usize)> = None;

    for i in 0..num_tables {
        let rec = records_start + i * 16;
        let tag = &data[rec..rec + 4];
        let Some(off) = read_u32_be(data, rec + 8).map(|v| v as usize) else {
            return;
        };
        let Some(len) = read_u32_be(data, rec + 12).map(|v| v as usize) else {
            return;
        };
        if off.checked_add(len).is_none_or(|end| end > data.len()) {
            continue;
        }
        match tag {
            b"head" => head_loc = Some((off, len)),
            b"hhea" => hhea_loc = Some((off, len)),
            b"OS/2" => os2_loc = Some((off, len)),
            _ => {}
        }
    }

    let Some((head_off, head_len)) = head_loc else {
        return;
    };
    if head_len < 20 {
        return;
    }
    let Some(upem) = read_u16_be(data, head_off + 18).filter(|&u| u > 0) else {
        return;
    };
    let upem_f = upem as f32;

    let new_asc = (target_ascent_ratio * upem_f)
        .round()
        .clamp(1.0, i16::MAX as f32) as i16;
    let new_desc = -(target_descent_ratio * upem_f)
        .round()
        .clamp(1.0, i16::MAX as f32) as i16;
    let new_gap: i16 = 0;

    if let Some((off, len)) = hhea_loc
        && len >= 10
    {
        data[off + 4..off + 6].copy_from_slice(&new_asc.to_be_bytes());
        data[off + 6..off + 8].copy_from_slice(&new_desc.to_be_bytes());
        data[off + 8..off + 10].copy_from_slice(&new_gap.to_be_bytes());
    }

    if let Some((off, len)) = os2_loc
        && len >= 78
    {
        data[off + 68..off + 70].copy_from_slice(&new_asc.to_be_bytes());
        data[off + 70..off + 72].copy_from_slice(&new_desc.to_be_bytes());
        data[off + 72..off + 74].copy_from_slice(&new_gap.to_be_bytes());
        let win_asc = new_asc.max(0) as u16;
        let win_desc = new_desc.unsigned_abs();
        data[off + 74..off + 76].copy_from_slice(&win_asc.to_be_bytes());
        data[off + 76..off + 78].copy_from_slice(&win_desc.to_be_bytes());
    }
}

fn compute_preview_font_scale(font_vh: Option<f32>, reference_preview_vh: f32) -> f32 {
    match font_vh {
        Some(vh) if vh > 0.05 && reference_preview_vh > 0.05 => {
            (reference_preview_vh / vh).clamp(MIN_PREVIEW_FONT_SCALE, MAX_PREVIEW_FONT_SCALE)
        }
        _ => 1.0,
    }
}

fn compute_inline_code_scale(preview_vh: f32, preview_scale: f32, mono_vh: f32) -> f32 {
    if preview_vh <= 0.05 || mono_vh <= 0.05 {
        return DEFAULT_INLINE_CODE_SCALE;
    }
    let effective_preview_vh = preview_vh * preview_scale;
    (INLINE_CODE_VISUAL_RATIO * effective_preview_vh / mono_vh)
        .clamp(MIN_INLINE_CODE_SCALE, MAX_INLINE_CODE_SCALE)
}

/// Measure a face's visual Latin height as a fraction of its `unitsPerEm` (weighted blend of
/// cap-height `'H'` and x-height `'x'`), reading `OS/2` metrics first and falling back to
/// TrueType `glyf`/`loca` glyph bounding boxes when `OS/2` omits them.
pub fn measure_visual_height_ratio(data: &[u8], face_index: u32) -> Option<f32> {
    let sfnt_offset = resolve_sfnt_face_offset(data, face_index)?;
    let tables = parse_sfnt_tables(data, sfnt_offset)?;
    let head = tables.head?;
    let units_per_em = read_u16_be(head, 18)? as f32;
    if units_per_em <= 0.0 {
        return None;
    }

    let mut x_height: Option<f32> = None;
    let mut cap_height: Option<f32> = None;

    if let Some(os2) = tables.os2
        && let Some(version) = read_u16_be(os2, 0)
        && version >= 2
        && os2.len() >= 90
    {
        if let Some(xh) = read_i16_be(os2, 86)
            && xh > 0
        {
            x_height = Some(xh as f32);
        }
        if let Some(ch) = read_i16_be(os2, 88)
            && ch > 0
        {
            cap_height = Some(ch as f32);
        }
    }

    // Fallback to actual TrueType glyph bounding-box `yMax` for `'H'` and `'x'`.
    if (x_height.is_none() || cap_height.is_none())
        && let (Some(cmap), Some(loca), Some(glyf), Some(loc_fmt)) = (
            tables.cmap.and_then(find_best_unicode_cmap_subtable),
            tables.loca,
            tables.glyf,
            read_i16_be(head, 50),
        )
    {
        if cap_height.is_none()
            && let Some(gid) = lookup_cmap_glyph(cmap, 'H' as u32).filter(|&g| g != 0)
            && let Some(ymax) = read_glyf_ymax(glyf, loca, loc_fmt, gid)
            && ymax > 0
        {
            cap_height = Some(ymax as f32);
        }
        if x_height.is_none()
            && let Some(gid) = lookup_cmap_glyph(cmap, 'x' as u32).filter(|&g| g != 0)
            && let Some(ymax) = read_glyf_ymax(glyf, loca, loc_fmt, gid)
            && ymax > 0
        {
            x_height = Some(ymax as f32);
        }
    }

    let weighted = match (cap_height, x_height) {
        (Some(cap), Some(x)) => 0.4 * cap + 0.6 * x,
        (Some(cap), None) => 0.85 * cap,
        (None, Some(x)) => 1.14 * x,
        (None, None) => return None,
    };

    let ratio = weighted / units_per_em;
    (ratio.is_finite() && ratio > 0.05 && ratio < 2.0).then_some(ratio)
}

fn read_glyf_ymax(glyf: &[u8], loca: &[u8], index_to_loc_format: i16, glyph_id: u16) -> Option<i16> {
    let idx = glyph_id as usize;
    let (start, end) = match index_to_loc_format {
        0 => {
            let s = (read_u16_be(loca, idx.checked_mul(2)?)? as usize) * 2;
            let e = (read_u16_be(loca, (idx + 1).checked_mul(2)?)? as usize) * 2;
            (s, e)
        }
        1 => {
            let s = read_u32_be(loca, idx.checked_mul(4)?)? as usize;
            let e = read_u32_be(loca, (idx + 1).checked_mul(4)?)? as usize;
            (s, e)
        }
        _ => return None,
    };
    if end <= start || end > glyf.len() || start.checked_add(10)? > glyf.len() {
        return None;
    }
    // TrueType glyph header: numberOfContours(0..2), xMin(2..4), yMin(4..6), xMax(6..8), yMax(8..10).
    read_i16_be(glyf, start + 8)
}

/// Strip monochrome embedded bitmap strike table entries (`EBDT`, `EBLC`, `EBSC`, `bdat`, `bloc`)
/// from the SFNT table directory of every face that contains scalable vector outlines (`glyf`,
/// `CFF `, or `CFF2`).
///
/// Works in-place for both standalone `.ttf`/`.otf` files and `.ttc` font collections while
/// keeping table records sorted and leaving all absolute table offsets and color emoji tables
/// (`COLR`, `CBDT`, `CBLC`, `sbix`) untouched.
pub(crate) fn strip_monochrome_bitmap_tables(data: &mut [u8]) {
    let face_offsets: Vec<usize> = if data.len() >= 12 && &data[0..4] == b"ttcf" {
        let Some(num_fonts) = read_u32_be(data, 8) else {
            return;
        };
        (0..num_fonts)
            .filter_map(|i| {
                let pos = 12usize.checked_add((i as usize).checked_mul(4)?)?;
                let off = read_u32_be(data, pos)? as usize;
                (off < data.len()).then_some(off)
            })
            .collect()
    } else if data.len() >= 12 {
        vec![0]
    } else {
        return;
    };

    for offset in face_offsets {
        strip_monochrome_bitmap_tables_for_face(data, offset);
    }
}

fn strip_monochrome_bitmap_tables_for_face(data: &mut [u8], offset: usize) {
    let Some(tag) = data.get(offset..offset + 4) else {
        return;
    };
    let valid_sfnt = tag == [0x00, 0x01, 0x00, 0x00]
        || tag == b"OTTO"
        || tag == b"true"
        || tag == b"typ1";
    if !valid_sfnt {
        return;
    }
    let Some(num_tables) = read_u16_be(data, offset + 4).map(usize::from) else {
        return;
    };
    let Some(records_start) = offset.checked_add(12) else {
        return;
    };
    let Some(records_end) = records_start.checked_add(num_tables.saturating_mul(16)) else {
        return;
    };
    if records_end > data.len() || num_tables == 0 {
        return;
    }

    let mut has_outlines = false;
    let mut has_mono_bitmap = false;
    for i in 0..num_tables {
        let rec = records_start + i * 16;
        let rec_tag = &data[rec..rec + 4];
        if matches!(rec_tag, b"glyf" | b"CFF " | b"CFF2") {
            has_outlines = true;
        } else if matches!(rec_tag, b"EBDT" | b"EBLC" | b"EBSC" | b"bdat" | b"bloc") {
            has_mono_bitmap = true;
        }
    }

    if !has_outlines || !has_mono_bitmap {
        return;
    }

    let mut kept_records: Vec<[u8; 16]> = Vec::with_capacity(num_tables);
    for i in 0..num_tables {
        let rec = records_start + i * 16;
        let rec_tag = &data[rec..rec + 4];
        if matches!(rec_tag, b"EBDT" | b"EBLC" | b"EBSC" | b"bdat" | b"bloc") {
            continue;
        }
        let mut entry = [0u8; 16];
        entry.copy_from_slice(&data[rec..rec + 16]);
        kept_records.push(entry);
    }

    if kept_records.is_empty() || kept_records.len() == num_tables {
        return;
    }

    // Write retained records back in sorted order and zero out vacated directory slots.
    let new_count = kept_records.len() as u16;
    for (i, rec_bytes) in kept_records.iter().enumerate() {
        let dst = records_start + i * 16;
        data[dst..dst + 16].copy_from_slice(rec_bytes);
    }
    let zero_start = records_start + kept_records.len() * 16;
    data[zero_start..records_end].fill(0);

    // Update OpenType offset table header (`numTables`, `searchRange`, `entrySelector`, `rangeShift`).
    let max_pow2 = 1u16 << (15 - new_count.leading_zeros());
    let search_range = max_pow2 * 16;
    let entry_selector = max_pow2.trailing_zeros() as u16;
    let range_shift = new_count * 16 - search_range;

    data[offset + 4..offset + 6].copy_from_slice(&new_count.to_be_bytes());
    data[offset + 6..offset + 8].copy_from_slice(&search_range.to_be_bytes());
    data[offset + 8..offset + 10].copy_from_slice(&entry_selector.to_be_bytes());
    data[offset + 10..offset + 12].copy_from_slice(&range_shift.to_be_bytes());
}

fn resolve_sfnt_face_offset(data: &[u8], face_index: u32) -> Option<usize> {
    if data.len() < 12 {
        return None;
    }
    if &data[0..4] == b"ttcf" {
        let num_fonts = read_u32_be(data, 8)?;
        if face_index >= num_fonts {
            return None;
        }
        let table_pos = 12usize.checked_add((face_index as usize).checked_mul(4)?)?;
        let offset = read_u32_be(data, table_pos)? as usize;
        (offset < data.len()).then_some(offset)
    } else if face_index == 0 {
        Some(0)
    } else {
        None
    }
}

fn parse_sfnt_tables(data: &[u8], offset: usize) -> Option<SfntTables<'_>> {
    let tag = data.get(offset..offset + 4)?;
    let valid_sfnt = tag == [0x00, 0x01, 0x00, 0x00]
        || tag == b"OTTO"
        || tag == b"true"
        || tag == b"typ1";
    if !valid_sfnt {
        return None;
    }
    let num_tables = read_u16_be(data, offset + 4)? as usize;
    let records_start = offset.checked_add(12)?;
    let records_end = records_start.checked_add(num_tables.checked_mul(16)?)?;
    if records_end > data.len() {
        return None;
    }

    let mut out = SfntTables {
        cmap: None,
        hhea: None,
        hmtx: None,
        head: None,
        os2: None,
        loca: None,
        glyf: None,
        has_outlines: false,
    };

    for i in 0..num_tables {
        let rec = records_start + i * 16;
        let rec_tag = &data[rec..rec + 4];
        let tbl_off = read_u32_be(data, rec + 8)? as usize;
        let tbl_len = read_u32_be(data, rec + 12)? as usize;
        let tbl_end = tbl_off.checked_add(tbl_len)?;
        if tbl_end > data.len() {
            continue;
        }
        match rec_tag {
            b"cmap" => out.cmap = Some(&data[tbl_off..tbl_end]),
            b"hhea" => out.hhea = Some(&data[tbl_off..tbl_end]),
            b"hmtx" => out.hmtx = Some(&data[tbl_off..tbl_end]),
            b"head" => out.head = Some(&data[tbl_off..tbl_end]),
            b"OS/2" => out.os2 = Some(&data[tbl_off..tbl_end]),
            b"loca" => out.loca = Some(&data[tbl_off..tbl_end]),
            b"glyf" => {
                out.glyf = Some(&data[tbl_off..tbl_end]);
                out.has_outlines = true;
            }
            b"CFF " | b"CFF2" => out.has_outlines = true,
            _ => {}
        }
    }

    Some(out)
}

#[derive(Clone, Copy)]
enum UnicodeCmap<'a> {
    Format4(&'a [u8]),
    Format12(&'a [u8]),
}

fn find_best_unicode_cmap_subtable(cmap: &[u8]) -> Option<UnicodeCmap<'_>> {
    let num_subtables = read_u16_be(cmap, 2)? as usize;
    let mut best: Option<(u8, UnicodeCmap<'_>)> = None;

    for i in 0..num_subtables {
        let rec = 4usize.checked_add(i.checked_mul(8)?)?;
        let platform = read_u16_be(cmap, rec)?;
        let encoding = read_u16_be(cmap, rec + 2)?;
        let sub_off = read_u32_be(cmap, rec + 4)? as usize;
        let Some(sub) = cmap.get(sub_off..) else {
            continue;
        };
        let Some(format) = read_u16_be(sub, 0) else {
            continue;
        };

        // Strictly accept Unicode platform encodings only (exclude Windows Symbol platform=3, encoding=0).
        let priority = match (platform, encoding, format) {
            (3, 10, 12) | (0, 4, 12) => 4,
            (3, 1, 4) => 3,
            (0, 3, 4) => 2,
            (0, 0..=2, 4) => 1,
            _ => continue,
        };

        let parsed = match format {
            4 => UnicodeCmap::Format4(sub),
            12 => UnicodeCmap::Format12(sub),
            _ => continue,
        };

        if best.is_none_or(|(p, _)| priority > p) {
            best = Some((priority, parsed));
        }
    }

    best.map(|(_, sub)| sub)
}

fn lookup_cmap_glyph(cmap: UnicodeCmap<'_>, cp: u32) -> Option<u16> {
    match cmap {
        UnicodeCmap::Format4(sub) => {
            if cp > 0xFFFF {
                return None;
            }
            let cp16 = cp as u16;
            let seg_count_x2 = read_u16_be(sub, 6)? as usize;
            if seg_count_x2 == 0 || seg_count_x2 % 2 != 0 {
                return None;
            }
            let seg_count = seg_count_x2 / 2;
            let end_codes_off = 14usize;
            let start_codes_off = end_codes_off.checked_add(seg_count_x2)?.checked_add(2)?;
            let id_deltas_off = start_codes_off.checked_add(seg_count_x2)?;
            let id_range_offsets_off = id_deltas_off.checked_add(seg_count_x2)?;
            if id_range_offsets_off.checked_add(seg_count_x2)? > sub.len() {
                return None;
            }

            // Binary search segments by end_code.
            let mut lo = 0usize;
            let mut hi = seg_count;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                let end_code = read_u16_be(sub, end_codes_off + mid * 2)?;
                if end_code < cp16 {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            if lo >= seg_count {
                return None;
            }
            let start_code = read_u16_be(sub, start_codes_off + lo * 2)?;
            let end_code = read_u16_be(sub, end_codes_off + lo * 2)?;
            if cp16 < start_code || cp16 > end_code {
                return None;
            }

            let id_delta = read_u16_be(sub, id_deltas_off + lo * 2)?;
            let range_off_pos = id_range_offsets_off + lo * 2;
            let id_range_offset = read_u16_be(sub, range_off_pos)? as usize;

            if id_range_offset == 0 {
                Some(cp16.wrapping_add(id_delta))
            } else {
                let glyph_pos = range_off_pos
                    .checked_add(id_range_offset)?
                    .checked_add((cp16 - start_code) as usize * 2)?;
                let raw_gid = read_u16_be(sub, glyph_pos)?;
                if raw_gid == 0 {
                    Some(0)
                } else {
                    Some(raw_gid.wrapping_add(id_delta))
                }
            }
        }
        UnicodeCmap::Format12(sub) => {
            let num_groups = read_u32_be(sub, 12)? as usize;
            let groups_end = 16usize.checked_add(num_groups.checked_mul(12)?)?;
            if groups_end > sub.len() {
                return None;
            }
            let mut lo = 0usize;
            let mut hi = num_groups;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                let g = 16 + mid * 12;
                let end_char = read_u32_be(sub, g + 4)?;
                if end_char < cp {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            if lo >= num_groups {
                return None;
            }
            let g = 16 + lo * 12;
            let start_char = read_u32_be(sub, g)?;
            let end_char = read_u32_be(sub, g + 4)?;
            let start_glyph = read_u32_be(sub, g + 8)?;
            if cp < start_char || cp > end_char {
                return None;
            }
            let gid = start_glyph.checked_add(cp - start_char)?;
            u16::try_from(gid).ok()
        }
    }
}

#[inline]
fn read_i16_be(data: &[u8], offset: usize) -> Option<i16> {
    let bytes: [u8; 2] = data.get(offset..offset + 2)?.try_into().ok()?;
    Some(i16::from_be_bytes(bytes))
}

#[inline]
fn read_u16_be(data: &[u8], offset: usize) -> Option<u16> {
    let bytes: [u8; 2] = data.get(offset..offset + 2)?.try_into().ok()?;
    Some(u16::from_be_bytes(bytes))
}

#[inline]
fn read_u32_be(data: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_be_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_fonts_come_from_the_system_and_match_the_former_bundled_metrics() {
        let defs = DefaultFaces::load().definitions();
        for bundled in ["Hack", "Ubuntu-Light"] {
            assert!(!defs.font_data.contains_key(bundled), "{bundled} must not be used");
        }

        let mono = defs
            .font_data
            .get(DEFAULT_MONO_DATA_KEY)
            .expect("a system monospace font (Consolas on Windows)");
        assert_eq!(
            inspect_sfnt_face(mono.bytes(), mono.index),
            SfntFaceMetrics {
                usable_text: true,
                strict_monospace: true,
            },
            "the default editor font must be strictly equal-width"
        );
        let ui = defs
            .font_data
            .get(DEFAULT_UI_DATA_KEY)
            .expect("a system text font (Segoe UI on Windows)");
        assert!(inspect_sfnt_face(ui.bytes(), ui.index).usable_text);

        // Scaled to the former fonts' visual height and given their line metrics.
        for (data, reference_vh, ascent, below) in [
            (
                mono,
                REFERENCE_MONO_VH,
                REFERENCE_MONO_ASCENT,
                REFERENCE_MONO_BELOW_BASELINE,
            ),
            (
                ui,
                REFERENCE_PREVIEW_VH,
                REFERENCE_PREVIEW_ASCENT,
                REFERENCE_PREVIEW_BELOW_BASELINE,
            ),
        ] {
            let scale = data.tweak.scale;
            let vh = measure_visual_height_ratio(data.bytes(), data.index).unwrap() * scale;
            assert!((vh - reference_vh).abs() < 0.01, "visual height {vh} vs {reference_vh}");
            let metrics = read_sfnt_vertical_metrics(data.bytes(), data.index).unwrap();
            assert!((metrics.ascent_ratio * scale - ascent).abs() < 0.01);
            let actual_below = (metrics.descent_ratio + metrics.leading_ratio) * scale;
            assert!((actual_below - below).abs() < 0.01);
        }

        assert_eq!(
            defs.families[&FontFamily::Monospace],
            [DEFAULT_MONO_DATA_KEY, DEFAULT_UI_DATA_KEY, EGUI_ICONS_DATA_KEY]
        );
        assert_eq!(
            defs.families[&FontFamily::Proportional],
            [DEFAULT_UI_DATA_KEY, EGUI_ICONS_DATA_KEY]
        );
        let icons = &defs.font_data[EGUI_ICONS_DATA_KEY];
        let icons_metrics = inspect_sfnt_face(icons.bytes(), icons.index);
        assert!(
            !icons_metrics.usable_text && !icons_metrics.strict_monospace,
            "Icon-only font must be rejected for both editor and preview text"
        );
    }

    #[test]
    fn editor_font_lookup_strictly_rejects_proportional_fonts() {
        let catalog = SystemFontCatalog::from_entries(vec![
            SystemFontEntry {
                family: "Arial".to_owned(),
                regular: FontSourceRef {
                    path: PathBuf::from("arial.ttf"),
                    index: 0,
                },
                bold: None,
                is_monospace: false,
            },
            SystemFontEntry {
                family: "Consolas".to_owned(),
                regular: FontSourceRef {
                    path: PathBuf::from("consola.ttf"),
                    index: 0,
                },
                bold: None,
                is_monospace: true,
            },
        ]);

        assert_eq!(catalog.editor_fonts().len(), 1);
        assert_eq!(catalog.preview_fonts().len(), 2);
        assert!(catalog.find_editor_font("Consolas").is_some());
        assert!(catalog.find_editor_font("consolas").is_some());
        assert!(catalog.find_editor_font("Arial").is_none());
        assert!(catalog.find_preview_font("Arial").is_some());
        assert!(catalog.find_preview_font("Consolas").is_some());
    }

    #[test]
    fn system_font_scan_discovers_fonts_and_separates_strict_monospace() {
        let catalog = SystemFontCatalog::scan_system_fonts();
        // Every desktop OS has multiple system fonts, including at least one monospace font.
        assert!(
            !catalog.preview_fonts().is_empty(),
            "Expected at least one system text font"
        );
        assert!(
            !catalog.editor_fonts().is_empty(),
            "Expected at least one strictly equal-width system font"
        );
        assert!(
            catalog.editor_fonts().len() <= catalog.preview_fonts().len(),
            "Monospace editor fonts must be a subset of all preview fonts"
        );
        assert!(
            catalog.editor_fonts().iter().all(|f| f.is_monospace),
            "Every editor font entry must be strictly equal-width"
        );

        #[cfg(windows)]
        {
            assert!(
                catalog.find_editor_font("Consolas").is_some()
                    || catalog.find_editor_font("Courier New").is_some(),
                "Windows should discover Consolas or Courier New as equal-width"
            );
            assert!(
                catalog.find_editor_font("Arial").is_none(),
                "Arial is proportional and must never appear in editor fonts"
            );
            assert!(
                catalog.find_editor_font("Segoe UI").is_none(),
                "Segoe UI is proportional and must never appear in editor fonts"
            );
            assert!(
                catalog.find_preview_font("Segoe UI").is_some()
                    || catalog.find_preview_font("Arial").is_some(),
                "Windows should discover Segoe UI or Arial for preview"
            );
        }
    }

    #[test]
    fn font_manager_applies_independent_editor_and_preview_fonts_to_egui_context() {
        let mut mgr = FontManager::new();
        mgr.catalog = SystemFontCatalog::scan_system_fonts();
        let ctx = egui::Context::default();

        // Default (None, None) keeps Monospace and Proportional while registering custom families.
        let applied_default = mgr.apply_to_context(&ctx, None, None);
        assert_eq!(applied_default.editor_family, FontFamily::Monospace);
        assert_eq!(applied_default.preview_family, FontFamily::Proportional);
        assert_eq!(applied_default.editor_font_name, None);
        assert_eq!(applied_default.preview_font_name, None);

        // Pick a real system monospace font for editor and a proportional font for preview.
        let mono_name = mgr.catalog.editor_fonts().first().map(|e| e.family.clone());
        let prop_name = mgr
            .catalog
            .preview_fonts()
            .iter()
            .find(|e| !e.is_monospace)
            .map(|e| e.family.clone());

        if let (Some(mono), Some(prop)) = (mono_name, prop_name) {
            let applied = mgr.apply_to_context(&ctx, Some(&mono), Some(&prop));
            assert_eq!(applied.editor_family, editor_font_family());
            assert_eq!(applied.preview_family, preview_font_family());
            assert_eq!(applied.editor_font_name.as_deref(), Some(mono.as_str()));
            assert_eq!(applied.preview_font_name.as_deref(), Some(prop.as_str()));
            assert!(applied.generation > applied_default.generation);

            // Attempting to assign a proportional font to the editor falls back to default Monospace.
            let rejected = mgr.apply_to_context(&ctx, Some(&prop), Some(&prop));
            assert_eq!(rejected.editor_family, FontFamily::Monospace);
            assert_eq!(rejected.editor_font_name, None);
            assert_eq!(rejected.preview_family, preview_font_family());
            assert_eq!(rejected.preview_font_name.as_deref(), Some(prop.as_str()));
        }
    }

    #[test]
    fn loaded_system_fonts_render_as_tintable_outlines_not_white_ebdt_bitmaps() {
        let mut mgr = FontManager::new();
        mgr.catalog = SystemFontCatalog::scan_system_fonts();

        // Regression test for fonts containing monochrome EBDT/EBLC embedded bitmap strikes
        // (e.g. Lucida Console, MingLiU, MS Gothic, SimSun on Windows), which epaint 0.37 would
        // otherwise misclassify as untintable white color glyphs.
        let candidates = ["Lucida Console", "MingLiU", "MS Gothic", "SimSun", "Consolas"];
        let mut tested = 0usize;

        for name in candidates {
            let Some(entry) = mgr.catalog.find_editor_font(name).cloned() else {
                continue;
            };
            let ctx = egui::Context::default();
            let applied = mgr.apply_to_context(&ctx, Some(&entry.family), None);
            assert_eq!(applied.editor_family, editor_font_family());

            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let font_id = egui::FontId::new(14.5, applied.editor_family.clone());
                let galley = ui.fonts_mut(|f| {
                    f.layout_no_wrap("Hello 123 .md".to_owned(), font_id, egui::Color32::BLACK)
                });
                assert!(!galley.rows.is_empty());
                let glyphs = &galley.rows[0].row.glyphs;
                assert!(!glyphs.is_empty());
                for g in glyphs {
                    assert!(
                        !g.is_color,
                        "Font '{}' glyph {:?} was rasterized as an untintable color glyph!",
                        entry.family, g.chr
                    );
                    if g.chr != ' ' {
                        assert!(
                            !g.uv_rect.is_nothing(),
                            "Font '{}' glyph {:?} produced an empty UV rect",
                            entry.family, g.chr
                        );
                    }
                }
            });
            out.textures_delta.clear();
            tested += 1;
        }

        assert!(tested > 0, "Expected at least one test system font on this OS");
    }

    #[test]
    fn visual_height_metrics_normalize_small_metric_preview_fonts_and_inline_code() {
        let (ref_preview_vh, ref_mono_vh) = (REFERENCE_PREVIEW_VH, REFERENCE_MONO_VH);
        assert!(
            (DEFAULT_INLINE_CODE_SCALE
                - compute_inline_code_scale(ref_preview_vh, 1.0, ref_mono_vh))
            .abs()
                < 0.01
        );

        // Default preview font keeps a ~0.85..=0.94 inline-code scale.
        let default_code_scale = compute_inline_code_scale(ref_preview_vh, 1.0, ref_mono_vh);
        assert!(
            (0.84..=0.94).contains(&default_code_scale),
            "Unexpected default inline code scale: {default_code_scale}"
        );

        // A font with tiny Latin metrics (like Microsoft Himalaya, vh ≈ 0.30) gets boosted up
        // to MAX_PREVIEW_FONT_SCALE and its inline code shrinks proportionally to match.
        let tiny_vh = 0.30;
        let tiny_preview_scale = compute_preview_font_scale(Some(tiny_vh), ref_preview_vh);
        assert_eq!(tiny_preview_scale, MAX_PREVIEW_FONT_SCALE);
        let tiny_code_scale = compute_inline_code_scale(tiny_vh, tiny_preview_scale, ref_mono_vh);
        assert!(
            tiny_code_scale < default_code_scale - 0.10,
            "Expected smaller inline code scale for tiny-metric preview font: {tiny_code_scale} vs {default_code_scale}"
        );

        // Verify Microsoft Himalaya directly if installed on Windows.
        let mut mgr = FontManager::new();
        mgr.catalog = SystemFontCatalog::scan_system_fonts();
        if let Some(entry) = mgr.catalog.find_preview_font("Microsoft Himalaya").cloned() {
            let ctx = egui::Context::default();
            let applied = mgr.apply_to_context(&ctx, None, Some(&entry.family));
            assert!(
                applied.preview_inline_code_scale < default_code_scale,
                "Microsoft Himalaya should reduce inline code scale below default ({} vs {})",
                applied.preview_inline_code_scale,
                default_code_scale
            );
        }
    }

    #[test]
    fn preview_fonts_align_baselines_and_row_heights_with_inline_code() {
        let mut mgr = FontManager::new();
        mgr.catalog = SystemFontCatalog::scan_system_fonts();

        let candidates = [
            "Amiri Quran",
            "Amiri",
            "Gabriola",
            "Microsoft Himalaya",
            "Calibri",
            "Myanmar Text",
            "Javanese Text",
            "Times New Roman",
            "Segoe UI",
        ];
        let body_size = 15.0f32;
        let mut tested = 0usize;

        for name in candidates {
            let Some(entry) = mgr.catalog.find_preview_font(name).cloned() else {
                continue;
            };
            let ctx = egui::Context::default();
            let applied = mgr.apply_to_context(&ctx, None, Some(&entry.family));
            let code_size = (body_size * applied.preview_inline_code_scale).round().max(8.0);

            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let mut job = egui::text::LayoutJob::default();
                job.append(
                    "Drop ",
                    0.0,
                    egui::TextFormat::simple(
                        egui::FontId::new(body_size, applied.preview_family.clone()),
                        egui::Color32::WHITE,
                    ),
                );
                job.append(
                    "Bold ",
                    0.0,
                    egui::TextFormat::simple(
                        egui::FontId::new(body_size, applied.preview_bold_family.clone()),
                        egui::Color32::WHITE,
                    ),
                );
                job.append(
                    ".md",
                    0.0,
                    egui::TextFormat {
                        font_id: egui::FontId::new(code_size, FontFamily::Monospace),
                        color: egui::Color32::GREEN,
                        background: egui::Color32::DARK_GRAY,
                        ..Default::default()
                    },
                );

                let galley = ui.fonts_mut(|f| f.layout_job(job));
                assert_eq!(galley.rows.len(), 1);
                let row = &galley.rows[0].row;
                let prose_y = row.glyphs[0].pos.y; // 'D' in "Drop "
                let bold_y = row.glyphs[5].pos.y; // 'B' in "Bold "
                let code_y = row.glyphs[11].pos.y; // 'm' in ".md"

                assert!(
                    (prose_y - code_y).abs() <= 1.0,
                    "Font '{}' baseline mismatch: prose_y={prose_y}, code_y={code_y}, row_h={}",
                    entry.family,
                    row.size.y
                );
                assert!(
                    (prose_y - bold_y).abs() <= 1.0,
                    "Font '{}' bold baseline mismatch: prose_y={prose_y}, bold_y={bold_y}",
                    entry.family
                );
                assert!(
                    row.size.y <= body_size * 1.65,
                    "Font '{}' row height is overly tall: row_h={} for body_size={body_size}",
                    entry.family,
                    row.size.y
                );
            });
            out.textures_delta.clear();
            tested += 1;
        }

        assert!(tested > 0, "Expected at least one test preview font on this OS");
    }

    #[test]
    fn arabic_hebrew_coverage_and_widened_vertical_metric_bounds() {
        let ((lat_min_a, lat_max_a), (lat_min_d, lat_max_d)) =
            preview_vertical_metric_bounds(false);
        assert_eq!((lat_min_a, lat_max_a), (0.88, 1.15));
        assert_eq!((lat_min_d, lat_max_d), (0.15, 0.30));

        let ((rtl_min_a, rtl_max_a), (rtl_min_d, rtl_max_d)) =
            preview_vertical_metric_bounds(true);
        assert_eq!((rtl_min_a, rtl_max_a), (0.95, 1.30));
        assert_eq!((rtl_min_d, rtl_max_d), (0.25, 0.45));
        assert!(rtl_max_a > lat_max_a && rtl_max_d > lat_max_d);

        // Verify glyph coverage detection on system default faces.
        let faces = DefaultFaces::load();
        let ui = faces.ui.as_ref().expect("default UI face");
        let mono = faces.mono.as_ref().expect("default mono face");

        #[cfg(windows)]
        {
            // Segoe UI covers both Arabic and Hebrew; Consolas covers neither.
            assert!(sfnt_face_covers_arabic(ui.bytes(), ui.index));
            assert!(sfnt_face_covers_hebrew(ui.bytes(), ui.index));
            assert!(!sfnt_face_covers_arabic(mono.bytes(), mono.index));
            assert!(!sfnt_face_covers_hebrew(mono.bytes(), mono.index));
        }

        // Verify fallback chain placement when dedicated Arabic/Hebrew fallbacks are present.
        let synthetic = DefaultFaces {
            ui: Some(Arc::clone(mono)),
            mono: Some(Arc::clone(mono)),
            arabic_fallback: Some(Arc::clone(ui)),
            hebrew_fallback: Some(Arc::clone(ui)),
        };
        let defs = synthetic.definitions();
        assert_eq!(
            defs.families[&FontFamily::Proportional],
            [
                DEFAULT_UI_DATA_KEY,
                DEFAULT_ARABIC_FALLBACK_KEY,
                DEFAULT_HEBREW_FALLBACK_KEY,
                EGUI_ICONS_DATA_KEY,
            ]
        );
        assert_eq!(
            defs.families[&FontFamily::Monospace],
            [
                DEFAULT_MONO_DATA_KEY,
                DEFAULT_UI_DATA_KEY,
                DEFAULT_ARABIC_FALLBACK_KEY,
                DEFAULT_HEBREW_FALLBACK_KEY,
                EGUI_ICONS_DATA_KEY,
            ]
        );
    }

    #[test]
    fn cjk_region_mapping_distinguishes_hant_hans_ja_and_ko() {
        assert_eq!(
            cjk_region_from_locale(Some("zh-TW")),
            CjkRegion::TraditionalChinese
        );
        assert_eq!(
            cjk_region_from_locale(Some("zh_HK.UTF-8")),
            CjkRegion::TraditionalChinese
        );
        assert_eq!(
            cjk_region_from_locale(Some("zh-Hant")),
            CjkRegion::TraditionalChinese
        );
        assert_eq!(
            cjk_region_from_locale(Some("zh-CN")),
            CjkRegion::SimplifiedChinese
        );
        assert_eq!(
            cjk_region_from_locale(Some("en-US")),
            CjkRegion::SimplifiedChinese
        );
        assert_eq!(cjk_region_from_locale(None), CjkRegion::SimplifiedChinese);
        assert_eq!(cjk_region_from_locale(Some("ja-JP")), CjkRegion::Japanese);
        assert_eq!(cjk_region_from_locale(Some("ko-KR")), CjkRegion::Korean);
    }

    #[test]
    fn scriptless_fallback_provider_skips_unrelated_chars_without_loading_fonts() {
        let provider = ScriptlessFallbackFontProvider::for_system();
        for cluster in ["\u{E000}", "❤", "👨"] {
            let req = FallbackRequest {
                cluster,
                family: &FontFamily::Monospace,
            };
            assert!(provider.font_for(&req).is_none());
        }
        let slots = provider.slots.lock().unwrap();
        assert!(
            slots.iter().all(|s| s.loaded.is_none()),
            "Unrelated chars must not trigger loading CJK fallback font files"
        );
    }

    #[test]
    fn fullwidth_and_cjk_punctuation_render_without_tofu_in_editor_and_preview() {
        let mut mgr = FontManager::new();
        mgr.catalog = SystemFontCatalog::scan_system_fonts();
        let ctx = egui::Context::default();
        ctx.set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Panic);

        let applied = mgr.apply_to_context(&ctx, None, None);

        // Regression test for fullwidth digits/semicolons (`１；２；３；`) and CJK punctuation
        // rendering as `.notdef` tofu boxes in the editor (`FontFamily::Monospace`) when no Han
        // character has previously populated that family's fallback chain.
        let sample = "1;2;3\n\n１；２；３；";
        let extra_chars = "：＂｜（）、。「」〜～￥Ａ";

        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            for family in [
                applied.editor_family.clone(),
                applied.preview_family.clone(),
            ] {
                let font_id = egui::FontId::new(14.5, family.clone());
                ui.fonts_mut(|f| {
                    for ch in "１；２；３；".chars().chain(extra_chars.chars()) {
                        assert!(
                            f.has_glyph(&font_id, ch),
                            "Missing glyph for {ch:?} (U+{:04X}) in {family:?}",
                            ch as u32
                        );
                    }
                    let galley = f.layout_no_wrap(
                        sample.to_owned(),
                        font_id.clone(),
                        egui::Color32::BLACK,
                    );
                    assert_eq!(galley.rows.len(), 3);
                    let row0 = &galley.rows[0].row;
                    let row2 = &galley.rows[2].row;
                    assert_eq!(row2.glyphs.len(), 6);
                    for g in &row2.glyphs {
                        assert!(
                            !g.is_color,
                            "Fallback glyph {:?} in {family:?} rendered as untintable color glyph",
                            g.chr
                        );
                        assert!(
                            !g.uv_rect.is_nothing(),
                            "Fallback glyph {:?} in {family:?} produced an empty UV rect",
                            g.chr
                        );
                    }
                    assert!(
                        (row0.size.y - row2.size.y).abs() <= 1.0,
                        "Fullwidth row height drifted from ASCII row in {family:?}: {} vs {}",
                        row2.size.y,
                        row0.size.y
                    );
                });
            }
        });
        out.textures_delta.clear();

        // Also verify custom system monospace editor font (e.g. Consolas / Courier New).
        if let Some(mono) = mgr.catalog.editor_fonts().first().cloned() {
            let applied_custom = mgr.apply_to_context(&ctx, Some(&mono.family), None);
            assert_eq!(applied_custom.editor_family, editor_font_family());
            let mut out2 = ctx.run_ui(egui::RawInput::default(), |ui| {
                let font_id = egui::FontId::new(14.5, applied_custom.editor_family.clone());
                let galley = ui.fonts_mut(|f| {
                    f.layout_no_wrap("１；２；３；".to_owned(), font_id, egui::Color32::BLACK)
                });
                assert_eq!(galley.rows.len(), 1);
                assert_eq!(galley.rows[0].row.glyphs.len(), 6);
                for g in &galley.rows[0].row.glyphs {
                    assert!(!g.is_color && !g.uv_rect.is_nothing());
                }
            });
            out2.textures_delta.clear();
        }
    }
}
