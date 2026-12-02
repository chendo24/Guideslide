//! GuideSlide internationalization (i18n) — automatic OS language detection
//! plus metadata for the 20 most popular languages worldwide.

/// Embedded 20-language UI translation table shared between Windows WebView2 and macOS SwiftUI.
pub const TRANSLATIONS_JSON: &str = include_str!("i18n_translations.json");

#[derive(Debug, Clone, Copy)]
pub struct LanguageMeta {
    pub code: &'static str,
    pub native_name: &'static str,
    pub english_name: &'static str,
    pub rtl: bool,
}

pub const SUPPORTED_LANGUAGES: &[LanguageMeta] = &[
    LanguageMeta { code: "nl", native_name: "Nederlands", english_name: "Dutch", rtl: false },
    LanguageMeta { code: "en", native_name: "English", english_name: "English", rtl: false },
    LanguageMeta { code: "de", native_name: "Deutsch", english_name: "German", rtl: false },
    LanguageMeta { code: "fr", native_name: "Français", english_name: "French", rtl: false },
    LanguageMeta { code: "es", native_name: "Español", english_name: "Spanish", rtl: false },
    LanguageMeta { code: "pt", native_name: "Português", english_name: "Portuguese", rtl: false },
    LanguageMeta { code: "it", native_name: "Italiano", english_name: "Italian", rtl: false },
    LanguageMeta { code: "pl", native_name: "Polski", english_name: "Polish", rtl: false },
    LanguageMeta { code: "tr", native_name: "Türkçe", english_name: "Turkish", rtl: false },
    LanguageMeta { code: "ru", native_name: "Русский", english_name: "Russian", rtl: false },
    LanguageMeta { code: "uk", native_name: "Українська", english_name: "Ukrainian", rtl: false },
    LanguageMeta { code: "ar", native_name: "العربية", english_name: "Arabic", rtl: true },
    LanguageMeta { code: "hi", native_name: "हिन्दी", english_name: "Hindi", rtl: false },
    LanguageMeta { code: "zh", native_name: "简体中文", english_name: "Simplified Chinese", rtl: false },
    LanguageMeta { code: "ja", native_name: "日本語", english_name: "Japanese", rtl: false },
    LanguageMeta { code: "ko", native_name: "한국어", english_name: "Korean", rtl: false },
    LanguageMeta { code: "id", native_name: "Bahasa Indonesia", english_name: "Indonesian", rtl: false },
    LanguageMeta { code: "vi", native_name: "Tiếng Việt", english_name: "Vietnamese", rtl: false },
    LanguageMeta { code: "sv", native_name: "Svenska", english_name: "Swedish", rtl: false },
    LanguageMeta { code: "da", native_name: "Dansk", english_name: "Danish", rtl: false },
];

/// Maps any BCP-47 / Windows locale string (e.g. `"nl-NL"`, `"en-GB"`, `"pt-BR"`, `"zh-Hans-CN"`)
/// onto one of the 20 supported language codes, falling back cleanly to `"en"`.
pub fn map_locale_to_lang(locale: &str) -> &'static str {
    let primary = locale
        .trim()
        .split(['-', '_', '.'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    for lang in SUPPORTED_LANGUAGES {
        if lang.code == primary {
            return lang.code;
        }
    }
    // Common regional aliases
    match primary.as_str() {
        "in" => "id",
        "nb" | "nn" | "no" => "da",
        "fil" | "tl" => "en",
        _ => "en",
    }
}

/// Validates an explicit language preference (`"auto"` or one of the 20 supported ISO codes).
pub fn normalize_language_pref(raw: &str) -> &'static str {
    let t = raw.trim().to_ascii_lowercase();
    if t.is_empty() || t == "auto" {
        return "auto";
    }
    for lang in SUPPORTED_LANGUAGES {
        if lang.code == t {
            return lang.code;
        }
    }
    "auto"
}

/// Detects the user's Windows display UI language (falling back to user locale, then `"en"`).
#[cfg(windows)]
pub fn detect_system_language() -> &'static str {
    use windows::Win32::Globalization::{
        GetUserDefaultLocaleName, GetUserDefaultUILanguage, LCIDToLocaleName,
    };

    // 1. Prefer the exact Windows Display UI Language (Settings -> Time & Language -> Windows display language)
    let ui_lang_id = unsafe { GetUserDefaultUILanguage() } as u32;
    if ui_lang_id != 0 {
        let mut buf = [0u16; 85];
        let len = unsafe { LCIDToLocaleName(ui_lang_id, Some(&mut buf), 0) };
        if len > 1 {
            let s = String::from_utf16_lossy(&buf[..(len as usize).saturating_sub(1)]);
            if !s.trim().is_empty() {
                return map_locale_to_lang(&s);
            }
        }
    }

    // 2. Fallback to regional user locale
    let mut buf = [0u16; 85];
    let len = unsafe { GetUserDefaultLocaleName(&mut buf) };
    if len > 1 {
        let s = String::from_utf16_lossy(&buf[..(len as usize).saturating_sub(1)]);
        if !s.trim().is_empty() {
            return map_locale_to_lang(&s);
        }
    }

    "en"
}

#[cfg(target_os = "macos")]
pub fn detect_system_language() -> &'static str {
    // Query macOS preferred languages via `defaults read -g AppleLanguages` first (works in GUI apps where LANG is unset)
    if let Ok(out) = std::process::Command::new("defaults")
        .args(["read", "-g", "AppleLanguages"])
        .output()
    {
        if out.status.success() {
            let txt = String::from_utf8_lossy(&out.stdout);
            for line in txt.lines() {
                let cleaned = line
                    .trim()
                    .trim_matches(|c| c == '(' || c == ')' || c == ',' || c == '"');
                if cleaned.len() >= 2 && cleaned.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                    return map_locale_to_lang(cleaned);
                }
            }
        }
    }
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = std::env::var(var) {
            if !val.trim().is_empty() {
                return map_locale_to_lang(&val);
            }
        }
    }
    "en"
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn detect_system_language() -> &'static str {
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = std::env::var(var) {
            if !val.trim().is_empty() {
                return map_locale_to_lang(&val);
            }
        }
    }
    "en"
}

/// Resolves `"auto"` or a chosen code into the active 2-letter language code.
pub fn resolve_effective_language(pref: &str) -> &'static str {
    let norm = normalize_language_pref(pref);
    if norm == "auto" {
        detect_system_language()
    } else {
        norm
    }
}

/// Resolves using an explicitly supplied OS locale string (used by macOS SwiftUI `Locale.preferredLanguages`).
#[allow(dead_code)]
pub fn resolve_effective_language_with_os_locale(pref: &str, os_locale: Option<&str>) -> &'static str {
    let norm = normalize_language_pref(pref);
    if norm == "auto" {
        if let Some(loc) = os_locale.filter(|s| !s.trim().is_empty()) {
            map_locale_to_lang(loc)
        } else {
            detect_system_language()
        }
    } else {
        norm
    }
}

pub fn language_meta(code: &str) -> LanguageMeta {
    SUPPORTED_LANGUAGES
        .iter()
        .copied()
        .find(|l| l.code == code)
        .unwrap_or(SUPPORTED_LANGUAGES[1]) // English fallback
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_all_twenty_languages_and_regional_variants() {
        assert_eq!(SUPPORTED_LANGUAGES.len(), 20);
        assert_eq!(map_locale_to_lang("nl-NL"), "nl");
        assert_eq!(map_locale_to_lang("nl-BE"), "nl");
        assert_eq!(map_locale_to_lang("en-US"), "en");
        assert_eq!(map_locale_to_lang("de-AT"), "de");
        assert_eq!(map_locale_to_lang("fr-CA"), "fr");
        assert_eq!(map_locale_to_lang("es-MX"), "es");
        assert_eq!(map_locale_to_lang("pt-BR"), "pt");
        assert_eq!(map_locale_to_lang("zh-Hans-CN"), "zh");
        assert_eq!(map_locale_to_lang("ar-SA"), "ar");
        assert_eq!(map_locale_to_lang("ja-JP"), "ja");
        assert_eq!(map_locale_to_lang("ko-KR"), "ko");
        assert_eq!(map_locale_to_lang("uk-UA"), "uk");
        assert_eq!(map_locale_to_lang("sv-SE"), "sv");
        assert_eq!(map_locale_to_lang("da-DK"), "da");
        assert_eq!(map_locale_to_lang("xx-YY"), "en");
        assert!(language_meta("ar").rtl);
        assert!(!language_meta("nl").rtl);
        assert_eq!(normalize_language_pref("auto"), "auto");
        assert_eq!(normalize_language_pref("DE"), "de");
        assert_eq!(normalize_language_pref("invalid"), "auto");
    }
}
