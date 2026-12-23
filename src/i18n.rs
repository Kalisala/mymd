use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use crate::bidi::{TextDir, dir_from_locale_id};
use crate::config;

const BUILTIN_LOCALES: &[(&str, &str)] = &[
    ("en", include_str!("../locales/en.toml")),
    ("zh-TW", include_str!("../locales/zh-TW.toml")),
    ("ja", include_str!("../locales/ja.toml")),
    ("es", include_str!("../locales/es.toml")),
    ("fr", include_str!("../locales/fr.toml")),
    ("de", include_str!("../locales/de.toml")),
    ("ar", include_str!("../locales/ar.toml")),
    ("he", include_str!("../locales/he.toml")),
];

/// A single parsed TOML locale pack.
#[derive(Debug, Clone)]
pub struct LocalePack {
    pub id: String,
    pub name: String,
    pub native_name: String,
    pub direction: TextDir,
    pub source_path: Option<PathBuf>,
    strings: HashMap<String, String>,
}

impl LocalePack {
    pub fn string_count(&self) -> usize {
        self.strings.len()
    }

    pub fn get_raw(&self, key: &str) -> Option<&str> {
        self.strings.get(key).map(String::as_str)
    }
}

/// Active translator snapshot passed to UI renderers.
#[derive(Debug, Clone)]
pub struct I18n {
    locale_id: String,
    name: String,
    native_name: String,
    direction: TextDir,
    strings: HashMap<String, String>,
    fallback: HashMap<String, String>,
}

impl Default for I18n {
    fn default() -> Self {
        let reg = LocaleRegistry::new_with_builtins();
        reg.build_i18n("en")
    }
}

impl I18n {
    pub fn locale_id(&self) -> &str {
        &self.locale_id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn native_name(&self) -> &str {
        &self.native_name
    }

    pub fn direction(&self) -> TextDir {
        self.direction
    }

    pub fn is_rtl(&self) -> bool {
        self.direction.is_rtl()
    }

    /// Look up a localized string by dot-separated key, falling back to English and then the key itself.
    pub fn t<'a>(&'a self, key: &'a str) -> &'a str {
        self.strings
            .get(key)
            .or_else(|| self.fallback.get(key))
            .map(String::as_str)
            .unwrap_or(key)
    }

    /// Look up a localized template and substitute `{name}` placeholders in a single pass.
    pub fn tf(&self, key: &str, args: &[(&str, &str)]) -> String {
        let template = self.t(key);
        interpolate_placeholders(template, args)
    }
}

/// Single-pass `{name}` placeholder replacement so replacement values are never re-expanded.
pub fn interpolate_placeholders(template: &str, args: &[(&str, &str)]) -> String {
    if args.is_empty() || !template.contains('{') {
        return template.to_owned();
    }

    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;

    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        if let Some(close) = after_open.find('}') {
            let name = &after_open[..close];
            if let Some((_, val)) = args.iter().find(|(k, _)| *k == name) {
                out.push_str(val);
            } else {
                out.push('{');
                out.push_str(name);
                out.push('}');
            }
            rest = &after_open[close + 1..];
        } else {
            out.push('{');
            rest = after_open;
        }
    }
    out.push_str(rest);
    out
}

/// Manages built-in fallback locales and external `*.toml` locale files discovered on disk.
#[derive(Debug, Clone)]
pub struct LocaleRegistry {
    locales: Vec<LocalePack>,
    fallback_strings: HashMap<String, String>,
}

impl Default for LocaleRegistry {
    fn default() -> Self {
        Self::new_with_builtins()
    }
}

impl LocaleRegistry {
    /// Create a registry pre-populated with bundled TOML fallbacks from `locales/*.toml`.
    pub fn new_with_builtins() -> Self {
        let mut reg = Self {
            locales: Vec::new(),
            fallback_strings: HashMap::new(),
        };
        for &(id, raw) in BUILTIN_LOCALES {
            if let Err(err) = reg.import_locale_toml(raw, None) {
                debug_assert!(false, "Built-in locale '{id}' failed to parse: {err}");
            }
        }
        reg
    }

    /// Create a registry initialized with built-ins and overlaid with external `locales/*.toml` files.
    pub fn load_default() -> (Self, Vec<String>) {
        let mut reg = Self::new_with_builtins();
        let warnings = reg.load_external_from_default_dirs();
        (reg, warnings)
    }

    /// Return candidate external `locales/` directories in ascending priority order.
    pub fn default_external_dirs() -> Vec<PathBuf> {
        let mut candidates = Vec::new();

        let manifest_locales = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("locales");
        if manifest_locales.is_dir() {
            candidates.push(manifest_locales);
        }

        if let Ok(cwd) = std::env::current_dir() {
            let cwd_locales = cwd.join("locales");
            if cwd_locales.is_dir() {
                candidates.push(cwd_locales);
            }
        }

        if let Ok(exe) = std::env::current_exe() {
            if let Some(exe_dir) = exe.parent() {
                let exe_locales = exe_dir.join("locales");
                if exe_locales.is_dir() {
                    candidates.push(exe_locales);
                }
            }
        }

        if let Some(user_locales) = config::locales_dir() {
            if user_locales.is_dir() {
                candidates.push(user_locales);
            }
        }

        // Deduplicate paths (using canonicalize when possible) while preserving priority order.
        let mut unique: Vec<PathBuf> = Vec::new();
        let mut seen_canon: Vec<PathBuf> = Vec::new();
        for dir in candidates {
            let canon = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
            if !seen_canon.iter().any(|existing| existing == &canon) {
                seen_canon.push(canon);
                unique.push(dir);
            }
        }
        unique
    }

    /// Load external `*.toml` locale files from all default search directories.
    pub fn load_external_from_default_dirs(&mut self) -> Vec<String> {
        let mut warnings = Vec::new();
        for dir in Self::default_external_dirs() {
            warnings.extend(self.load_locales_from(&dir));
        }
        warnings
    }

    /// Load external `*.toml` locale files from `dir`, returning warnings for invalid files.
    pub fn load_locales_from(&mut self, dir: &Path) -> Vec<String> {
        let mut warnings = Vec::new();
        if !dir.exists() {
            return warnings;
        }

        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(err) => {
                warnings.push(format!(
                    "Failed to read locales directory {}: {err}",
                    dir.display()
                ));
                return warnings;
            }
        };

        let mut toml_paths = Vec::new();
        for entry in entries {
            match entry {
                Ok(entry) => {
                    let path = entry.path();
                    if path.is_file()
                        && path
                            .extension()
                            .and_then(|ext| ext.to_str())
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
                    {
                        toml_paths.push(path);
                    }
                }
                Err(err) => warnings.push(format!(
                    "Failed to inspect entry in {}: {err}",
                    dir.display()
                )),
            }
        }
        toml_paths.sort();

        for path in toml_paths {
            let contents = match std::fs::read_to_string(&path) {
                Ok(contents) => contents,
                Err(err) => {
                    warnings.push(format!(
                        "Failed to read locale file {}: {err}",
                        path.display()
                    ));
                    continue;
                }
            };

            if let Err(err) = self.import_locale_toml(&contents, Some(path.clone())) {
                warnings.push(format!(
                    "Failed to load locale file {}: {err}",
                    path.display()
                ));
            }
        }

        warnings
    }

    /// Parse a TOML locale payload and register or merge it into the registry.
    pub fn import_locale_toml(
        &mut self,
        raw: &str,
        source_path: Option<PathBuf>,
    ) -> Result<String, String> {
        let value: toml::Value =
            toml::from_str(raw).map_err(|err| format!("Invalid locale TOML: {err}"))?;
        let Some(root_table) = value.as_table() else {
            return Err("Locale TOML root must be a table".to_owned());
        };

        let meta_table = root_table.get("meta").and_then(toml::Value::as_table);

        let id_from_meta = meta_table
            .and_then(|m| m.get("id"))
            .and_then(toml::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let id = id_from_meta
            .or_else(|| {
                source_path
                    .as_deref()
                    .and_then(Path::file_stem)
                    .and_then(|s| s.to_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .ok_or_else(|| "Locale TOML must specify [meta].id".to_owned())?;

        let name = meta_table
            .and_then(|m| m.get("name"))
            .and_then(toml::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| id.clone());

        let native_name = meta_table
            .and_then(|m| m.get("native_name"))
            .and_then(toml::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| name.clone());

        let direction = meta_table
            .and_then(|m| m.get("direction").or_else(|| m.get("dir")))
            .and_then(toml::Value::as_str)
            .map(str::trim)
            .and_then(|raw| {
                if raw.eq_ignore_ascii_case("rtl") {
                    Some(TextDir::Rtl)
                } else if raw.eq_ignore_ascii_case("ltr") {
                    Some(TextDir::Ltr)
                } else {
                    None
                }
            })
            .unwrap_or_else(|| dir_from_locale_id(&id));

        let mut strings = HashMap::new();
        for (key, val) in root_table {
            if key == "meta" {
                continue;
            }
            flatten_toml_strings(key, val, &mut strings)?;
        }

        if strings.is_empty() {
            return Err(format!("Locale '{id}' contains no translation strings"));
        }

        if id.eq_ignore_ascii_case("en") {
            self.fallback_strings.extend(strings.clone());
        }

        if let Some(existing) = self
            .locales
            .iter_mut()
            .find(|pack| pack.id.eq_ignore_ascii_case(&id))
        {
            existing.name = name;
            existing.native_name = native_name;
            existing.direction = direction;
            if source_path.is_some() {
                existing.source_path = source_path;
            }
            existing.strings.extend(strings);
            Ok(existing.id.clone())
        } else {
            self.locales.push(LocalePack {
                id: id.clone(),
                name,
                native_name,
                direction,
                source_path,
                strings,
            });
            Ok(id)
        }
    }

    /// Serialize a registered locale (merged with English fallback keys) to clean grouped TOML.
    pub fn export_locale_toml(&self, id: &str) -> Result<String, String> {
        let pack = self
            .locales
            .iter()
            .find(|l| l.id.eq_ignore_ascii_case(id))
            .ok_or_else(|| format!("Unknown locale id '{id}'"))?;

        let mut merged: BTreeMap<String, String> = BTreeMap::new();
        for (k, v) in &self.fallback_strings {
            merged.insert(k.clone(), v.clone());
        }
        for (k, v) in &pack.strings {
            merged.insert(k.clone(), v.clone());
        }

        let mut sections: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        let mut root_keys: BTreeMap<String, String> = BTreeMap::new();

        for (full_key, val) in merged {
            if let Some((section, leaf)) = full_key.split_once('.') {
                sections
                    .entry(section.to_owned())
                    .or_default()
                    .insert(leaf.to_owned(), val);
            } else {
                root_keys.insert(full_key, val);
            }
        }

        let mut out = String::new();
        out.push_str("[meta]\n");
        out.push_str(&format!("id = {}\n", toml::Value::String(pack.id.clone())));
        out.push_str(&format!("name = {}\n", toml::Value::String(pack.name.clone())));
        out.push_str(&format!(
            "native_name = {}\n",
            toml::Value::String(pack.native_name.clone())
        ));
        let dir_str = if pack.direction.is_rtl() { "rtl" } else { "ltr" };
        out.push_str(&format!(
            "direction = {}\n",
            toml::Value::String(dir_str.to_owned())
        ));

        for (k, v) in root_keys {
            out.push_str(&format!("{k} = {}\n", toml::Value::String(v)));
        }

        for (section, entries) in sections {
            out.push('\n');
            out.push_str(&format!("[{section}]\n"));
            for (k, v) in entries {
                out.push_str(&format!("{k} = {}\n", toml::Value::String(v)));
            }
        }

        Ok(out)
    }

    /// Save a custom locale TOML file as `<sanitized_id>.toml` inside `dir`.
    pub fn save_custom_locale_to_dir(
        &self,
        id: &str,
        raw_toml: &str,
        dir: &Path,
    ) -> Result<PathBuf, String> {
        std::fs::create_dir_all(dir).map_err(|err| {
            format!(
                "Failed to create locales directory {}: {err}",
                dir.display()
            )
        })?;

        let stem = sanitize_locale_filename(id);
        let path = dir.join(format!("{stem}.toml"));
        std::fs::write(&path, raw_toml)
            .map_err(|err| format!("Failed to write locale file {}: {err}", path.display()))?;
        Ok(path)
    }

    pub fn all(&self) -> &[LocalePack] {
        &self.locales
    }

    /// Resolve a locale ID (exact -> case-insensitive -> primary language subtag -> `"en"`).
    pub fn get(&self, id: &str) -> &LocalePack {
        let trimmed = id.trim();
        self.locales
            .iter()
            .find(|l| l.id == trimmed)
            .or_else(|| {
                self.locales
                    .iter()
                    .find(|l| l.id.eq_ignore_ascii_case(trimmed))
            })
            .or_else(|| {
                let primary = trimmed.split(['-', '_']).next().unwrap_or("");
                if primary.is_empty() {
                    None
                } else {
                    self.locales.iter().find(|l| {
                        l.id.split(['-', '_'])
                            .next()
                            .is_some_and(|p| p.eq_ignore_ascii_case(primary))
                    })
                }
            })
            .or_else(|| self.locales.iter().find(|l| l.id == "en"))
            .unwrap_or(&self.locales[0])
    }

    /// Build an owned `I18n` translator snapshot for the resolved locale ID.
    pub fn build_i18n(&self, id: &str) -> I18n {
        let pack = self.get(id);
        I18n {
            locale_id: pack.id.clone(),
            name: pack.name.clone(),
            native_name: pack.native_name.clone(),
            direction: pack.direction,
            strings: pack.strings.clone(),
            fallback: self.fallback_strings.clone(),
        }
    }
}

fn flatten_toml_strings(
    prefix: &str,
    value: &toml::Value,
    out: &mut HashMap<String, String>,
) -> Result<(), String> {
    match value {
        toml::Value::String(s) => {
            out.insert(prefix.to_owned(), s.clone());
            Ok(())
        }
        toml::Value::Table(table) => {
            for (k, v) in table {
                let next = format!("{prefix}.{k}");
                flatten_toml_strings(&next, v, out)?;
            }
            Ok(())
        }
        other => Err(format!(
            "Expected string or table for key '{prefix}', found {}",
            other.type_str()
        )),
    }
}

fn sanitize_locale_filename(id: &str) -> String {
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
        "custom-locale".to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use tempfile::tempdir;

    fn extract_placeholders(template: &str) -> BTreeSet<String> {
        let mut set = BTreeSet::new();
        let mut rest = template;
        while let Some(open) = rest.find('{') {
            let after_open = &rest[open + 1..];
            if let Some(close) = after_open.find('}') {
                set.insert(after_open[..close].to_owned());
                rest = &after_open[close + 1..];
            } else {
                break;
            }
        }
        set
    }

    #[test]
    fn all_shipped_locales_parse_and_match_english_keys_and_placeholders() {
        let reg = LocaleRegistry::new_with_builtins();
        assert_eq!(reg.all().len(), BUILTIN_LOCALES.len());

        let en = reg.get("en");
        let en_keys: BTreeSet<&str> = en.strings.keys().map(String::as_str).collect();
        assert!(!en_keys.is_empty());

        for pack in reg.all() {
            let pack_keys: BTreeSet<&str> = pack.strings.keys().map(String::as_str).collect();
            let missing: Vec<&str> = en_keys.difference(&pack_keys).copied().collect();
            let extra: Vec<&str> = pack_keys.difference(&en_keys).copied().collect();
            assert!(
                missing.is_empty(),
                "Locale '{}' is missing keys: {:?}",
                pack.id,
                missing
            );
            assert!(
                extra.is_empty(),
                "Locale '{}' has unknown extra keys: {:?}",
                pack.id,
                extra
            );

            for &key in &en_keys {
                let en_ph = extract_placeholders(&en.strings[key]);
                let loc_ph = extract_placeholders(&pack.strings[key]);
                assert_eq!(
                    loc_ph, en_ph,
                    "Placeholder mismatch in locale '{}' for key '{}'",
                    pack.id, key
                );
            }
        }
    }

    #[test]
    fn external_toml_loading_overrides_and_falls_back_to_english() {
        let dir = tempdir().unwrap();

        // Partial custom locale
        std::fs::write(
            dir.path().join("pt-BR.toml"),
            r#"
[meta]
id = "pt-BR"
name = "Portuguese (Brazil)"
native_name = "Português (Brasil)"

[toolbar]
file = "Arquivo"
edit = "Editar"
"#,
        )
        .unwrap();

        // External override of English
        std::fs::write(
            dir.path().join("en.toml"),
            r#"
[meta]
id = "en"
name = "English"
native_name = "English"

[toolbar]
file = "Custom File"
"#,
        )
        .unwrap();

        // Malformed TOML should produce a warning, not panic
        std::fs::write(dir.path().join("broken.toml"), "not valid = [toml").unwrap();

        let mut reg = LocaleRegistry::new_with_builtins();
        let warnings = reg.load_locales_from(dir.path());
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("broken.toml"));

        let pt = reg.build_i18n("pt-BR");
        assert_eq!(pt.locale_id(), "pt-BR");
        assert_eq!(pt.native_name(), "Português (Brasil)");
        assert_eq!(pt.t("toolbar.file"), "Arquivo");
        assert_eq!(pt.t("toolbar.edit"), "Editar");
        // Missing key falls back to English
        assert_eq!(pt.t("file_menu.save"), "Save");

        // External en.toml overrode toolbar.file while keeping other English keys
        let en = reg.build_i18n("en");
        assert_eq!(en.t("toolbar.file"), "Custom File");
        assert_eq!(en.t("toolbar.edit"), "Edit");

        // Primary subtag fallback ("pt" -> "pt-BR", "zh" -> "zh-TW")
        assert_eq!(reg.get("pt").id, "pt-BR");
        assert_eq!(reg.get("zh").id, "zh-TW");
        assert_eq!(reg.get("unknown-locale").id, "en");
    }

    #[test]
    fn placeholder_interpolation_is_single_pass_and_safe() {
        let out = interpolate_placeholders(
            "Saved {title} ({count})",
            &[("title", "{count}.md"), ("count", "3")],
        );
        assert_eq!(out, "Saved {count}.md (3)");

        let untouched = interpolate_placeholders("Hello {unknown} {a}", &[("a", "world")]);
        assert_eq!(untouched, "Hello {unknown} world");
    }

    #[test]
    fn export_and_save_locale_toml_roundtrip() {
        let dir = tempdir().unwrap();
        let reg = LocaleRegistry::new_with_builtins();
        let exported = reg.export_locale_toml("ja").unwrap();
        let saved_path = reg
            .save_custom_locale_to_dir("ja", &exported, dir.path())
            .unwrap();
        assert!(saved_path.exists());

        let mut reg2 = LocaleRegistry::new_with_builtins();
        let warnings = reg2.load_locales_from(dir.path());
        assert!(warnings.is_empty());
        let ja = reg2.build_i18n("ja");
        assert_eq!(ja.t("toolbar.file"), "ファイル");
        assert_eq!(ja.t("modal.save"), "保存");
        assert_eq!(ja.direction(), TextDir::Ltr);
        assert!(!ja.is_rtl());

        // Round-trip an RTL locale through export -> import
        let exported_ar = reg.export_locale_toml("ar").unwrap();
        assert!(exported_ar.contains("direction = \"rtl\""));
        let mut reg3 = LocaleRegistry::new_with_builtins();
        reg3.import_locale_toml(&exported_ar, None).unwrap();
        let ar = reg3.build_i18n("ar");
        assert_eq!(ar.direction(), TextDir::Rtl);
        assert!(ar.is_rtl());
    }

    #[test]
    fn builtin_and_custom_locales_resolve_text_direction() {
        let mut reg = LocaleRegistry::new_with_builtins();

        for rtl_id in ["ar", "he"] {
            let loc = reg.build_i18n(rtl_id);
            assert!(loc.is_rtl(), "Expected {rtl_id} to be RTL");
            assert_eq!(loc.direction(), TextDir::Rtl);
        }
        for ltr_id in ["en", "zh-TW", "ja", "es", "fr", "de"] {
            let loc = reg.build_i18n(ltr_id);
            assert!(!loc.is_rtl(), "Expected {ltr_id} to be LTR");
            assert_eq!(loc.direction(), TextDir::Ltr);
        }

        // Explicit `direction = "rtl"`
        reg.import_locale_toml(
            r#"
[meta]
id = "x-custom-rtl"
name = "Custom RTL"
direction = "RTL"

[toolbar]
file = "File"
"#,
            None,
        )
        .unwrap();
        assert_eq!(reg.build_i18n("x-custom-rtl").direction(), TextDir::Rtl);

        // Alias `dir = "rtl"`
        reg.import_locale_toml(
            r#"
[meta]
id = "x-alias-rtl"
name = "Alias RTL"
dir = "rtl"

[toolbar]
file = "File"
"#,
            None,
        )
        .unwrap();
        assert_eq!(reg.build_i18n("x-alias-rtl").direction(), TextDir::Rtl);

        // Omitted direction inferred from BCP-47 locale id (`fa` -> Persian -> RTL)
        reg.import_locale_toml(
            r#"
[meta]
id = "fa"
name = "Persian"
native_name = "فارسی"

[toolbar]
file = "پرونده"
"#,
            None,
        )
        .unwrap();
        assert_eq!(reg.build_i18n("fa").direction(), TextDir::Rtl);
        assert!(reg.build_i18n("fa").is_rtl());
    }
}
