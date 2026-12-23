//! Internationalization framework for OASIS_OS.
//!
//! Provides compile-time embedded translations with a `tr!()` macro for
//! localized string lookup. Supports interpolation and falls back to English
//! when a translation key is missing.
//!
//! # Usage
//!
//! ```no_run
//! use oasis_i18n::{tr, set_locale, Locale};
//!
//! // Default locale is English
//! assert_eq!(tr!("ui.ok"), "OK");
//!
//! // Switch to Japanese
//! set_locale(Locale::Japanese);
//! assert_eq!(tr!("ui.cancel"), "キャンセル");
//!
//! // Interpolation
//! set_locale(Locale::English);
//! assert_eq!(tr!("greeting.hello", name = "World"), "Hello, World!");
//!
//! // Reset for other tests
//! set_locale(Locale::English);
//! ```

use std::collections::HashMap;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU8, Ordering};

use serde::Deserialize;

// ---------------------------------------------------------------------------
// Embedded translation data (compiled into the binary)
// ---------------------------------------------------------------------------

const EN_TOML: &str = include_str!("../translations/en.toml");
const JA_TOML: &str = include_str!("../translations/ja.toml");
const ES_TOML: &str = include_str!("../translations/es.toml");
const DE_TOML: &str = include_str!("../translations/de.toml");
const FR_TOML: &str = include_str!("../translations/fr.toml");
const ZH_TOML: &str = include_str!("../translations/zh.toml");
const KO_TOML: &str = include_str!("../translations/ko.toml");

// ---------------------------------------------------------------------------
// Locale enum
// ---------------------------------------------------------------------------

/// Supported locales.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Locale {
    /// English (default fallback language).
    English = 0,
    /// Japanese.
    Japanese = 1,
    /// Spanish.
    Spanish = 2,
    /// German.
    German = 3,
    /// French.
    French = 4,
    /// Chinese Simplified.
    Chinese = 5,
    /// Korean.
    Korean = 6,
}

impl Locale {
    /// Return the locale code string (e.g. `"en"`, `"ja"`).
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::Japanese => "ja",
            Self::Spanish => "es",
            Self::German => "de",
            Self::French => "fr",
            Self::Chinese => "zh",
            Self::Korean => "ko",
        }
    }

    /// Return the human-readable name of the locale.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::Japanese => "日本語",
            Self::Spanish => "Español",
            Self::German => "Deutsch",
            Self::French => "Français",
            Self::Chinese => "简体中文",
            Self::Korean => "한국어",
        }
    }

    /// Return the English name of the locale (always drawable by the
    /// built-in bitmap font).
    #[must_use]
    pub fn english_name(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::Japanese => "Japanese",
            Self::Spanish => "Spanish",
            Self::German => "German",
            Self::French => "French",
            Self::Chinese => "Chinese",
            Self::Korean => "Korean",
        }
    }

    /// List all supported locales.
    #[must_use]
    pub fn all() -> &'static [Locale] {
        &[
            Self::English,
            Self::Japanese,
            Self::Spanish,
            Self::German,
            Self::French,
            Self::Chinese,
            Self::Korean,
        ]
    }

    /// Parse a locale from a code or English name, case-insensitively.
    /// A region / encoding suffix is ignored, so POSIX `LANG` values and
    /// BCP 47 tags work (`ja_JP.UTF-8`, `zh-Hans-CN`, `de-AT`). Returns
    /// `None` if unrecognized.
    #[must_use]
    pub fn from_code(code: &str) -> Option<Self> {
        let lang = code
            .trim()
            .split(['-', '_', '.', '@'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        match lang.as_str() {
            "en" | "english" => Some(Self::English),
            "ja" | "jp" | "japanese" => Some(Self::Japanese),
            "es" | "spanish" => Some(Self::Spanish),
            "de" | "german" => Some(Self::German),
            "fr" | "french" => Some(Self::French),
            "zh" | "chinese" => Some(Self::Chinese),
            "ko" | "korean" => Some(Self::Korean),
            _ => None,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Japanese,
            2 => Self::Spanish,
            3 => Self::German,
            4 => Self::French,
            5 => Self::Chinese,
            6 => Self::Korean,
            _ => Self::English,
        }
    }
}

// ---------------------------------------------------------------------------
// Global locale state
// ---------------------------------------------------------------------------

static CURRENT_LOCALE: AtomicU8 = AtomicU8::new(Locale::English as u8);

/// Set the active locale. Thread-safe.
pub fn set_locale(locale: Locale) {
    CURRENT_LOCALE.store(locale as u8, Ordering::Relaxed);
}

/// Get the active locale. Thread-safe.
#[must_use]
pub fn get_locale() -> Locale {
    Locale::from_u8(CURRENT_LOCALE.load(Ordering::Relaxed))
}

// ---------------------------------------------------------------------------
// Translation catalog
// ---------------------------------------------------------------------------

/// Flat key-value map for a single locale (e.g. `"ui.ok" -> "OK"`).
type TranslationMap = HashMap<String, String>;

/// TOML structure: each section is a table of key = "value".
#[derive(Deserialize)]
#[serde(transparent)]
struct TomlRoot {
    sections: HashMap<String, HashMap<String, String>>,
}

/// Flatten a TOML file into dot-separated keys. `locale_name` is only used to
/// name the offending locale in the panic message — the embedded TOML strings
/// are static, so a parse failure means a malformed in-tree translation file
/// and is treated as an unrecoverable init error.
fn parse_translations(locale_name: &str, toml_str: &str) -> TranslationMap {
    let root: TomlRoot = toml::from_str(toml_str).unwrap_or_else(|e| {
        panic!("oasis-i18n: failed to parse '{locale_name}' translation TOML: {e}");
    });
    let mut map = TranslationMap::new();
    for (section, entries) in &root.sections {
        for (key, value) in entries {
            map.insert(format!("{section}.{key}"), value.clone());
        }
    }
    map
}

struct Catalog {
    locales: HashMap<Locale, TranslationMap>,
}

static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    let mut locales = HashMap::new();
    locales.insert(Locale::English, parse_translations("en", EN_TOML));
    locales.insert(Locale::Japanese, parse_translations("ja", JA_TOML));
    locales.insert(Locale::Spanish, parse_translations("es", ES_TOML));
    locales.insert(Locale::German, parse_translations("de", DE_TOML));
    locales.insert(Locale::French, parse_translations("fr", FR_TOML));
    locales.insert(Locale::Chinese, parse_translations("zh", ZH_TOML));
    locales.insert(Locale::Korean, parse_translations("ko", KO_TOML));
    Catalog { locales }
});

// ---------------------------------------------------------------------------
// Public lookup API
// ---------------------------------------------------------------------------

/// Look up a translation key for a specific locale.
///
/// Falls back to English if the key is not found in the given locale.
/// Returns the key itself if not found in any locale.
#[must_use]
pub fn translate_for(key: &str, locale: Locale) -> &str {
    let catalog = &*CATALOG;

    // Try requested locale first
    if let Some(map) = catalog.locales.get(&locale)
        && let Some(value) = map.get(key)
    {
        return value;
    }

    // Fallback to English
    if locale != Locale::English
        && let Some(map) = catalog.locales.get(&Locale::English)
        && let Some(value) = map.get(key)
    {
        return value;
    }

    // Key not found anywhere -- return key as-is
    key
}

/// Look up a translation key for the current locale.
///
/// Falls back to English if the key is not found in the active locale.
/// Returns the key itself if not found in any locale.
#[must_use]
pub fn translate(key: &str) -> &str {
    translate_for(key, get_locale())
}

/// Look up a translation key for a specific locale and perform `{name}`
/// interpolation.
///
/// Falls back to English if the key is not found in the given locale.
/// Returns the key itself if not found in any locale.
#[must_use]
pub fn translate_with_for(key: &str, args: &[(&str, &str)], locale: Locale) -> String {
    interpolate(translate_for(key, locale), args)
}

/// Replace each `{name}` in `template` with its value from `args`, in one
/// pass over the template: a value that itself contains `{other}` (a file
/// name, user input) is inserted verbatim, never expanded. Unknown
/// placeholders and unmatched braces are kept as written.
fn interpolate(template: &str, args: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let value = after.find('}').and_then(|close| {
            let name = &after[..close];
            args.iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| (*v, close))
        });
        match value {
            Some((v, close)) => {
                out.push_str(v);
                rest = &after[close + 1..];
            },
            None => {
                out.push('{');
                rest = after;
            },
        }
    }
    out.push_str(rest);
    out
}

/// Look up a translation key and perform `{name}` interpolation.
///
/// Falls back to English if the key is not found in the active locale.
/// Returns the key itself if not found in any locale.
#[must_use]
pub fn translate_with(key: &str, args: &[(&str, &str)]) -> String {
    translate_with_for(key, args, get_locale())
}

/// Translation key for a built-in app's (English) display title, if known.
#[must_use]
pub fn app_title_key(title: &str) -> Option<&'static str> {
    Some(match title {
        "Dashboard" => "app.dashboard",
        "Browser" => "app.browser",
        "Terminal" => "app.terminal",
        "Settings" => "app.settings",
        "Games" => "app.games",
        "Music Player" => "app.music_player",
        "Photo Viewer" => "app.photo_viewer",
        "Text Editor" => "app.text_editor",
        "Calculator" => "app.calculator",
        "Paint" => "app.paint",
        "Clock" => "app.clock",
        "TV Guide" => "app.tv_guide",
        "Radio" | "Internet Radio" => "app.radio",
        "File Manager" => "app.file_manager",
        "Network" => "app.network",
        "System Monitor" => "app.system_monitor",
        "Package Manager" => "app.package_manager",
        "Video Embed" => "app.video_embed",
        _ => return None,
    })
}

/// Localized display title for a built-in app in the current locale;
/// unknown titles (plugins, documents) are returned unchanged.
#[must_use]
pub fn translate_app_title(title: &str) -> &str {
    match app_title_key(title) {
        Some(key) => translate(key),
        None => title,
    }
}

// ---------------------------------------------------------------------------
// Font coverage / UI locale selection
// ---------------------------------------------------------------------------

/// Characters in `locale`'s translations that `has_glyph` cannot draw
/// (deduplicated, in first-seen order).
#[must_use]
pub fn missing_glyphs(locale: Locale, has_glyph: impl Fn(char) -> bool) -> Vec<char> {
    let mut missing = Vec::new();
    if let Some(map) = CATALOG.locales.get(&locale) {
        for value in map.values() {
            for ch in value.chars() {
                if !ch.is_control() && !has_glyph(ch) && !missing.contains(&ch) {
                    missing.push(ch);
                }
            }
        }
    }
    missing
}

/// Whether the built-in 8x8 bitmap font (`oasis_types::bitmap_font`) can
/// draw every string of `locale`. Latin-script locales are covered by its
/// Latin-1 table; CJK scripts are not. The result is computed once per
/// locale.
#[must_use]
pub fn bitmap_font_supports(locale: Locale) -> bool {
    static COVERAGE: LazyLock<HashMap<Locale, bool>> = LazyLock::new(|| {
        Locale::all()
            .iter()
            .map(|&l| {
                let ok = missing_glyphs(l, oasis_types::bitmap_font::has_glyph).is_empty();
                (l, ok)
            })
            .collect()
    });
    COVERAGE.get(&locale).copied().unwrap_or(false)
}

/// The locale the UI should actually render for a user-selected locale:
/// `requested` when the bitmap font can draw it, otherwise English.
#[must_use]
pub fn ui_locale_for(requested: Locale) -> Locale {
    if bitmap_font_supports(requested) {
        requested
    } else {
        Locale::English
    }
}

/// Activate a user-selected locale for the UI.
///
/// Sets the global locale to [`ui_locale_for`]`(requested)`, logging a
/// warning when the bitmap font cannot render the requested script and the
/// UI falls back to English. Returns the locale that was activated.
pub fn set_ui_locale(requested: Locale) -> Locale {
    let effective = ui_locale_for(requested);
    if effective != requested {
        log::warn!(
            "oasis-i18n: bitmap font cannot render '{}' ({}); UI falls back to English",
            requested.code(),
            requested.english_name(),
        );
    }
    set_locale(effective);
    effective
}

// ---------------------------------------------------------------------------
// tr!() macro
// ---------------------------------------------------------------------------

/// Translate a string key using the current locale.
///
/// # Simple lookup
/// ```no_run
/// use oasis_i18n::tr;
/// let s = tr!("ui.ok"); // "OK"
/// ```
///
/// # With interpolation
/// ```no_run
/// use oasis_i18n::tr;
/// let s = tr!("greeting.hello", name = "World"); // "Hello, World!"
/// ```
#[macro_export]
macro_rules! tr {
    // Simple key lookup (returns &str, zero allocation)
    ($key:expr) => {
        $crate::translate($key)
    };
    // Key with named interpolation arguments (returns String)
    ($key:expr, $($name:ident = $val:expr),+ $(,)?) => {
        $crate::translate_with($key, &[
            $( (stringify!($name), &$val.to_string()) ),+
        ])
    };
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // Use locale-explicit functions (`translate_for`, `translate_with_for`)
    // to avoid test races from shared global locale state.

    #[test]
    fn test_simple_lookup_en() {
        assert_eq!(translate_for("ui.ok", Locale::English), "OK");
        assert_eq!(translate_for("ui.cancel", Locale::English), "Cancel");
        assert_eq!(translate_for("menu.file", Locale::English), "File");
    }

    #[test]
    fn test_simple_lookup_ja() {
        assert_eq!(translate_for("ui.cancel", Locale::Japanese), "キャンセル");
        assert_eq!(translate_for("ui.close", Locale::Japanese), "閉じる");
        assert_eq!(translate_for("menu.file", Locale::Japanese), "ファイル");
    }

    #[test]
    fn test_interpolation_en() {
        let s = translate_with_for("greeting.hello", &[("name", "World")], Locale::English);
        assert_eq!(s, "Hello, World!");
    }

    #[test]
    fn test_interpolation_ja() {
        let s = translate_with_for("greeting.hello", &[("name", "World")], Locale::Japanese);
        assert_eq!(s, "こんにちは、World！");
    }

    #[test]
    fn test_fallback_to_english() {
        // Unknown key returns key itself regardless of locale
        assert_eq!(
            translate_for("nonexistent.key", Locale::Japanese),
            "nonexistent.key"
        );
    }

    #[test]
    fn test_missing_key_returns_key() {
        assert_eq!(
            translate_for("does.not.exist", Locale::English),
            "does.not.exist"
        );
    }

    #[test]
    fn test_locale_code() {
        assert_eq!(Locale::English.code(), "en");
        assert_eq!(Locale::Japanese.code(), "ja");
    }

    #[test]
    fn test_locale_name() {
        assert_eq!(Locale::English.name(), "English");
        assert_eq!(Locale::Japanese.name(), "日本語");
    }

    #[test]
    fn test_locale_from_code() {
        assert_eq!(Locale::from_code("en"), Some(Locale::English));
        assert_eq!(Locale::from_code("ja"), Some(Locale::Japanese));
        assert_eq!(Locale::from_code("jp"), Some(Locale::Japanese));
        assert_eq!(Locale::from_code("es"), Some(Locale::Spanish));
        assert_eq!(Locale::from_code("de"), Some(Locale::German));
        assert_eq!(Locale::from_code("fr"), Some(Locale::French));
        assert_eq!(Locale::from_code("zh"), Some(Locale::Chinese));
        assert_eq!(Locale::from_code("ko"), Some(Locale::Korean));
        assert_eq!(Locale::from_code("xx"), None);
        // Case, region and encoding suffixes don't matter.
        assert_eq!(Locale::from_code("En"), Some(Locale::English));
        assert_eq!(Locale::from_code("ja_JP.UTF-8"), Some(Locale::Japanese));
        assert_eq!(Locale::from_code("zh-Hans-CN"), Some(Locale::Chinese));
        assert_eq!(Locale::from_code(" de-AT "), Some(Locale::German));
        assert_eq!(Locale::from_code("FRENCH"), Some(Locale::French));
        assert_eq!(Locale::from_code(""), None);
        assert_eq!(Locale::from_code("-en"), None);
    }

    #[test]
    fn interpolation_is_single_pass() {
        // A value containing a placeholder is inserted verbatim.
        assert_eq!(
            interpolate("{a} and {b}", &[("a", "{b}"), ("b", "x")]),
            "{b} and x"
        );
        // Unknown placeholders and stray braces are kept.
        assert_eq!(interpolate("{x} {", &[("a", "1")]), "{x} {");
        assert_eq!(interpolate("}{a}{{a}", &[("a", "1")]), "}1{1");
        assert_eq!(interpolate("{a}{a}", &[("a", "é")]), "éé");
    }

    #[test]
    fn test_locale_all() {
        let all = Locale::all();
        assert_eq!(all.len(), 7);
        assert!(all.contains(&Locale::English));
        assert!(all.contains(&Locale::Japanese));
        assert!(all.contains(&Locale::Spanish));
        assert!(all.contains(&Locale::German));
        assert!(all.contains(&Locale::French));
        assert!(all.contains(&Locale::Chinese));
        assert!(all.contains(&Locale::Korean));
    }

    #[test]
    fn test_terminal_interpolation() {
        let s = translate_with_for(
            "terminal.command_not_found",
            &[("command", "foobar")],
            Locale::English,
        );
        assert_eq!(s, "command not found: foobar");
    }

    #[test]
    fn test_terminal_interpolation_ja() {
        let s = translate_with_for(
            "terminal.file_not_found",
            &[("path", "/tmp/test")],
            Locale::Japanese,
        );
        assert_eq!(s, "ファイルが見つかりません: /tmp/test");
    }

    #[test]
    fn test_app_names() {
        assert_eq!(translate_for("app.dashboard", Locale::English), "Dashboard");
        assert_eq!(translate_for("app.browser", Locale::English), "Browser");
        assert_eq!(
            translate_for("app.dashboard", Locale::Japanese),
            "ダッシュボード"
        );
        assert_eq!(translate_for("app.browser", Locale::Japanese), "ブラウザ");
    }

    #[test]
    fn test_get_set_locale() {
        // This test mutates global state but only checks its own writes
        set_locale(Locale::Japanese);
        assert_eq!(get_locale(), Locale::Japanese);
        set_locale(Locale::English);
        assert_eq!(get_locale(), Locale::English);
    }

    #[test]
    fn test_tr_macro_simple() {
        // tr! macro uses global locale; test with explicit set
        set_locale(Locale::English);
        assert_eq!(tr!("ui.ok"), "OK");
    }

    #[test]
    fn test_tr_macro_interpolation() {
        set_locale(Locale::English);
        let s = tr!("greeting.hello", name = 42);
        assert_eq!(s, "Hello, 42!");
    }

    #[test]
    fn test_system_strings() {
        assert_eq!(
            translate_for("system.language", Locale::English),
            "Language"
        );
        assert_eq!(translate_for("system.language", Locale::Japanese), "言語");
        assert_eq!(
            translate_for("system.connected", Locale::Japanese),
            "接続済み"
        );
    }

    // --- New locale tests ---

    #[test]
    fn test_locale_codes_and_names() {
        assert_eq!(Locale::Spanish.code(), "es");
        assert_eq!(Locale::German.code(), "de");
        assert_eq!(Locale::French.code(), "fr");
        assert_eq!(Locale::Chinese.code(), "zh");
        assert_eq!(Locale::Korean.code(), "ko");

        assert_eq!(Locale::Spanish.name(), "Español");
        assert_eq!(Locale::German.name(), "Deutsch");
        assert_eq!(Locale::French.name(), "Français");
        assert_eq!(Locale::Chinese.name(), "简体中文");
        assert_eq!(Locale::Korean.name(), "한국어");
    }

    #[test]
    fn test_spanish_translations() {
        assert_eq!(translate_for("ui.cancel", Locale::Spanish), "Cancelar");
        assert_eq!(translate_for("menu.file", Locale::Spanish), "Archivo");
        assert_eq!(translate_for("app.browser", Locale::Spanish), "Navegador");
        assert_eq!(translate_for("system.language", Locale::Spanish), "Idioma");
    }

    #[test]
    fn test_german_translations() {
        assert_eq!(translate_for("ui.cancel", Locale::German), "Abbrechen");
        assert_eq!(translate_for("menu.file", Locale::German), "Datei");
        assert_eq!(translate_for("app.browser", Locale::German), "Browser");
        assert_eq!(translate_for("system.language", Locale::German), "Sprache");
    }

    #[test]
    fn test_french_translations() {
        assert_eq!(translate_for("ui.cancel", Locale::French), "Annuler");
        assert_eq!(translate_for("menu.file", Locale::French), "Fichier");
        assert_eq!(translate_for("app.browser", Locale::French), "Navigateur");
        assert_eq!(translate_for("system.language", Locale::French), "Langue");
    }

    #[test]
    fn test_chinese_translations() {
        assert_eq!(translate_for("ui.cancel", Locale::Chinese), "取消");
        assert_eq!(translate_for("menu.file", Locale::Chinese), "文件");
        assert_eq!(translate_for("app.browser", Locale::Chinese), "浏览器");
        assert_eq!(translate_for("system.language", Locale::Chinese), "语言");
    }

    #[test]
    fn test_korean_translations() {
        assert_eq!(translate_for("ui.cancel", Locale::Korean), "취소");
        assert_eq!(translate_for("menu.file", Locale::Korean), "파일");
        assert_eq!(translate_for("app.browser", Locale::Korean), "브라우저");
        assert_eq!(translate_for("system.language", Locale::Korean), "언어");
    }

    #[test]
    fn test_interpolation_new_locales() {
        let es = translate_with_for("greeting.hello", &[("name", "Mundo")], Locale::Spanish);
        assert_eq!(es, "¡Hola, Mundo!");

        let de = translate_with_for("greeting.hello", &[("name", "Welt")], Locale::German);
        assert_eq!(de, "Hallo, Welt!");

        let fr = translate_with_for("greeting.hello", &[("name", "Monde")], Locale::French);
        assert_eq!(fr, "Bonjour, Monde !");

        let zh = translate_with_for("greeting.hello", &[("name", "世界")], Locale::Chinese);
        assert_eq!(zh, "你好，世界！");

        let ko = translate_with_for("greeting.hello", &[("name", "세계")], Locale::Korean);
        assert_eq!(ko, "안녕하세요, 세계!");
    }

    #[test]
    fn test_no_locale_has_keys_missing_from_english() {
        let catalog = &*CATALOG;
        let en_map = catalog.locales.get(&Locale::English).expect("en catalog");
        for locale in Locale::all() {
            let map = catalog.locales.get(locale).expect("catalog");
            for key in map.keys() {
                assert!(
                    en_map.contains_key(key),
                    "locale {} has key {key} that en.toml lacks",
                    locale.code()
                );
            }
        }
    }

    /// `{placeholder}` names in a template, sorted.
    fn placeholders(s: &str) -> Vec<&str> {
        let mut out: Vec<&str> = s
            .split('{')
            .skip(1)
            .filter_map(|rest| rest.split_once('}').map(|(name, _)| name))
            .collect();
        out.sort_unstable();
        out
    }

    #[test]
    fn test_translations_keep_placeholders() {
        let catalog = &*CATALOG;
        let en_map = catalog.locales.get(&Locale::English).expect("en catalog");
        for locale in Locale::all() {
            let map = catalog.locales.get(locale).expect("catalog");
            for (key, en_value) in en_map {
                if let Some(value) = map.get(key) {
                    assert_eq!(
                        placeholders(value),
                        placeholders(en_value),
                        "locale {} key {key}: placeholders differ",
                        locale.code()
                    );
                }
            }
        }
    }

    #[test]
    fn test_bitmap_font_coverage() {
        // Latin-script locales must be fully drawable by the built-in
        // bitmap font (Latin-1 table) -- a missing glyph here means a
        // translation used a character outside it (e.g. U+0153 'oe').
        for locale in [
            Locale::English,
            Locale::Spanish,
            Locale::German,
            Locale::French,
        ] {
            let missing = missing_glyphs(locale, oasis_types::bitmap_font::has_glyph);
            assert!(
                missing.is_empty(),
                "{} not drawable by the bitmap font: {missing:?}",
                locale.code()
            );
            assert!(bitmap_font_supports(locale));
            assert_eq!(ui_locale_for(locale), locale);
        }
        // CJK scripts are not in the 8x8 font: the UI falls back to English.
        for locale in [Locale::Japanese, Locale::Chinese, Locale::Korean] {
            assert!(!bitmap_font_supports(locale));
            assert_eq!(ui_locale_for(locale), Locale::English);
        }
    }

    #[test]
    fn test_app_title_translation() {
        assert_eq!(app_title_key("File Manager"), Some("app.file_manager"));
        assert_eq!(app_title_key("Internet Radio"), Some("app.radio"));
        assert_eq!(translate_app_title("Video Embed"), "YouTube");
        assert_eq!(app_title_key("My Plugin"), None);
        assert_eq!(
            translate_for("app.file_manager", Locale::German),
            "Dateimanager"
        );
    }

    #[test]
    fn test_shell_and_date_keys() {
        assert_eq!(translate_for("shell.tab_audio", Locale::English), "AUDIO");
        assert_eq!(translate_for("date.month_3", Locale::German), "März");
        let fr = translate_with_for(
            "date.format",
            &[("month", "mai"), ("day", "4"), ("year", "2026")],
            Locale::French,
        );
        assert_eq!(fr, "4 mai 2026");
    }

    /// Literal keys passed to `tr!` / `translate*` in a Rust source file.
    fn literal_keys(src: &str) -> Vec<String> {
        const CALLS: [&str; 5] = [
            "tr!(",
            "translate(",
            "translate_for(",
            "translate_with(",
            "translate_with_for(",
        ];
        let mut keys = Vec::new();
        for call in CALLS {
            let mut rest = src;
            while let Some(i) = rest.find(call) {
                // Skip longer identifiers ending in the call name
                // (`my_translate(`) and the function definitions.
                let prev = rest[..i].chars().next_back();
                rest = &rest[i + call.len()..];
                if prev.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                let arg = rest.trim_start();
                let Some(lit) = arg.strip_prefix('"') else {
                    continue;
                };
                let Some(end) = lit.find('"') else {
                    continue;
                };
                let key = &lit[..end];
                let is_key = key.contains('.')
                    && key
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._".contains(c));
                if is_key {
                    keys.push(key.to_string());
                }
            }
        }
        keys
    }

    fn rust_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            if path.is_dir() {
                if name != "target" && name != "fuzz" {
                    rust_files(&path, out);
                }
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }

    #[test]
    fn test_literal_keys_parser() {
        let src = r#"tr!("a.b"); translate_for( "c.d", l); my_translate("x.y"); tr!(k)"#;
        assert_eq!(literal_keys(src), ["a.b", "c.d"]);
    }

    /// Every literal key the workspace looks up exists in `en.toml` (the
    /// fallback catalogue), so no UI ever shows a raw `section.key`.
    #[test]
    fn test_every_key_used_in_code_exists_in_english() {
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let crates_dir = manifest.parent().expect("crates/ dir");
        let mut files = Vec::new();
        rust_files(crates_dir, &mut files);
        let files: Vec<_> = files
            .into_iter()
            .filter(|f| !f.starts_with(manifest))
            .collect();
        assert!(files.len() > 50, "workspace sources not found");
        let en_map = CATALOG.locales.get(&Locale::English).expect("en catalog");
        let mut missing = Vec::new();
        let mut seen = 0usize;
        // (This crate's own files are skipped: its tests use made-up keys.)
        for file in files {
            let Ok(src) = std::fs::read_to_string(&file) else {
                continue;
            };
            for key in literal_keys(&src) {
                seen += 1;
                if !en_map.contains_key(&key) {
                    missing.push(format!("{}: {key}", file.display()));
                }
            }
        }
        assert!(seen > 20, "expected to find translated call sites");
        assert!(
            missing.is_empty(),
            "keys missing from en.toml:\n{}",
            missing.join("\n")
        );
    }

    #[test]
    fn test_all_en_keys_present_in_all_locales() {
        let catalog = &*CATALOG;
        let en_map = catalog.locales.get(&Locale::English).expect("en catalog");
        let en_keys: Vec<&String> = en_map.keys().collect();

        for locale in Locale::all() {
            if *locale == Locale::English {
                continue;
            }
            let map = catalog
                .locales
                .get(locale)
                .unwrap_or_else(|| panic!("missing catalog for {:?}", locale));
            for key in &en_keys {
                assert!(
                    map.contains_key(key.as_str()),
                    "locale {:?} ({}) is missing key: {}",
                    locale,
                    locale.code(),
                    key,
                );
            }
        }
    }
}
