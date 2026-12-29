use std::collections::HashMap;
use std::io::Read;
use std::sync::{Arc, OnceLock, RwLock};

use flate2::read::GzDecoder;
use serde::Deserialize;

include!(concat!(env!("OUT_DIR"), "/locales_index.rs"));

pub const DEVICE_LANGUAGE_TAG: &str = "DEVICE";

#[derive(Debug, Deserialize)]
struct RawLocaleBundle {
    s: HashMap<String, String>,
    p: HashMap<String, HashMap<String, String>>,
}

/// Synchronously queried 31-locale catalog backed by build-time gzipped JSON bundles.
/// `en` is kept loaded as fallback; other locales decompress lazily once on first access.
pub struct I18nCatalog {
    en: Arc<RawLocaleBundle>,
    cache: RwLock<HashMap<String, Arc<RawLocaleBundle>>>,
}

impl Default for I18nCatalog {
    fn default() -> Self {
        Self::new()
    }
}

impl I18nCatalog {
    pub fn new() -> Self {
        let en = decompress_bundle("en").expect("compiled `en` locale bundle missing");
        Self {
            en: Arc::new(en),
            cache: RwLock::new(HashMap::new()),
        }
    }

    pub fn global() -> &'static Self {
        static CATALOG: OnceLock<I18nCatalog> = OnceLock::new();
        CATALOG.get_or_init(Self::new)
    }

    pub fn available_locales() -> Vec<&'static str> {
        LOCALE_BUNDLES.iter().map(|(tag, _)| *tag).collect()
    }

    pub fn total_gzipped_bytes() -> usize {
        TOTAL_COMPILED_GZIP_BYTES
    }

    pub fn bundle_gzipped_bytes(tag: &str) -> Option<usize> {
        let norm = normalize_locale_tag(tag);
        LOCALE_BUNDLES
            .iter()
            .find(|(t, _)| *t == norm)
            .map(|(_, bytes)| bytes.len())
    }

    pub fn string_count(&self, lang: &str) -> usize {
        self.bundle_for(lang).s.len()
    }

    pub fn plural_count(&self, lang: &str) -> usize {
        self.bundle_for(lang).p.len()
    }

    /// Synchronous string lookup with `en` fallback and `%1$s`/`%s`/`%d` formatting.
    pub fn t(&self, lang: &str, key: &str, args: &[&str]) -> String {
        let norm = normalize_locale_tag(lang);
        let bundle = self.bundle_for(&norm);
        let template = bundle
            .s
            .get(key)
            .or_else(|| self.en.s.get(key))
            .map(String::as_str)
            .unwrap_or(key);
        if args.is_empty() {
            template.to_owned()
        } else {
            format_printf_args(template, args)
        }
    }

    /// Synchronous CLDR plural lookup with `other` and `en` fallback.
    /// If `args` is empty, `count` is formatted into the first placeholder.
    pub fn tp(&self, lang: &str, key: &str, count: i64, args: &[&str]) -> String {
        let norm = normalize_locale_tag(lang);
        let bundle = self.bundle_for(&norm);
        let cat = cldr_plural_category(&norm, count);
        let en_cat = cldr_plural_category("en", count);

        let template = bundle
            .p
            .get(key)
            .and_then(|forms| forms.get(cat).or_else(|| forms.get("other")))
            .or_else(|| {
                self.en
                    .p
                    .get(key)
                    .and_then(|forms| forms.get(en_cat).or_else(|| forms.get("other")))
            })
            .map(String::as_str)
            .unwrap_or(key);

        if args.is_empty() {
            let count_str = count.to_string();
            format_printf_args(template, &[count_str.as_str()])
        } else {
            format_printf_args(template, args)
        }
    }

    /// Returns a merged dictionary JSON (`en` base + active locale overrides) for SolidJS IPC.
    pub fn locale_bundle_json(&self, lang: &str) -> String {
        let norm = normalize_locale_tag(lang);
        let active = self.bundle_for(&norm);
        let mut strings: HashMap<&str, &str> =
            self.en.s.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        if norm != "en" {
            for (k, v) in &active.s {
                strings.insert(k.as_str(), v.as_str());
            }
        }
        let mut plurals: HashMap<&str, &HashMap<String, String>> =
            self.en.p.iter().map(|(k, v)| (k.as_str(), v)).collect();
        if norm != "en" {
            for (k, v) in &active.p {
                plurals.insert(k.as_str(), v);
            }
        }
        let payload = serde_json::json!({
            "locale": norm,
            "isRtl": is_rtl(&norm),
            "strings": strings,
            "plurals": plurals,
        });
        serde_json::to_string(&payload).expect("serialize locale bundle json")
    }

    fn bundle_for(&self, norm_lang: &str) -> Arc<RawLocaleBundle> {
        if norm_lang == "en" {
            if self.cache.read().is_ok_and(|r| !r.is_empty())
                && let Ok(mut write) = self.cache.write()
            {
                write.clear();
            }
            return Arc::clone(&self.en);
        }
        if let Ok(read) = self.cache.read() {
            if let Some(cached) = read.get(norm_lang) {
                return Arc::clone(cached);
            }
        }
        let Some(loaded) = decompress_bundle(norm_lang) else {
            return Arc::clone(&self.en);
        };
        let arc = Arc::new(loaded);
        if let Ok(mut write) = self.cache.write() {
            write.retain(|tag, _| tag == norm_lang || tag == "en");
            write.insert(norm_lang.to_owned(), Arc::clone(&arc));
        }
        arc
    }
}

pub fn normalize_locale_tag(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(DEVICE_LANGUAGE_TAG) {
        return resolve_language(DEVICE_LANGUAGE_TAG, &detect_system_locale());
    }
    resolve_language(trimmed, "en")
}

pub fn resolve_language(raw: &str, device_locale: &str) -> String {
    let candidate = if raw.trim().eq_ignore_ascii_case(DEVICE_LANGUAGE_TAG) || raw.trim().is_empty()
    {
        device_locale
    } else {
        raw
    };
    let clean = candidate
        .split('.')
        .next()
        .unwrap_or(candidate)
        .split('@')
        .next()
        .unwrap_or(candidate)
        .trim()
        .replace('_', "-");
    let lower = clean.to_ascii_lowercase();

    // Legacy Android/Java alias mappings (`P1-01`/`P1-22`).
    if lower == "iw" || lower.starts_with("iw-") {
        return "he".to_owned();
    }
    if lower == "in" || lower.starts_with("in-") {
        return "id".to_owned();
    }
    if lower == "pt-br" || lower.starts_with("pt-br-") {
        return "pt-BR".to_owned();
    }
    if lower == "zh-hant"
        || lower.starts_with("zh-hant-")
        || lower == "zh-tw"
        || lower == "zh-hk"
        || lower == "zh-mo"
    {
        return "zh-Hant".to_owned();
    }
    if lower == "zh-hans" || lower.starts_with("zh-hans-") || lower == "zh-cn" || lower == "zh-sg" {
        return "zh".to_owned();
    }

    if let Some((exact, _)) = LOCALE_BUNDLES
        .iter()
        .find(|(tag, _)| tag.eq_ignore_ascii_case(&lower))
    {
        return (*exact).to_owned();
    }
    if let Some(base) = lower.split('-').next() {
        if let Some((found, _)) = LOCALE_BUNDLES
            .iter()
            .find(|(tag, _)| tag.eq_ignore_ascii_case(base))
        {
            return (*found).to_owned();
        }
    }
    "en".to_owned()
}

/// Strictly `true` for Arabic (`ar`), Hebrew (`he`), and Urdu (`ur`).
pub fn is_rtl(tag: &str) -> bool {
    matches!(normalize_locale_tag(tag).as_str(), "ar" | "he" | "ur")
}

/// CLDR integer cardinal plural category for all 31 canonical locales.
pub fn cldr_plural_category(lang: &str, count: i64) -> &'static str {
    let n = count.unsigned_abs();
    match lang {
        "ar" => match n {
            0 => "zero",
            1 => "one",
            2 => "two",
            _ if (3..=10).contains(&(n % 100)) => "few",
            _ if (11..=99).contains(&(n % 100)) => "many",
            _ => "other",
        },
        "ru" | "uk" | "hr" => {
            let m10 = n % 10;
            let m100 = n % 100;
            if m10 == 1 && m100 != 11 {
                "one"
            } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) {
                "few"
            } else if m10 == 0 || (5..=9).contains(&m10) || (11..=14).contains(&m100) {
                "many"
            } else {
                "other"
            }
        }
        "pl" => {
            let m10 = n % 10;
            let m100 = n % 100;
            if n == 1 {
                "one"
            } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) {
                "few"
            } else {
                "many"
            }
        }
        "cs" | "sk" => match n {
            1 => "one",
            2..=4 => "few",
            _ => "other",
        },
        "sl" => match n % 100 {
            1 => "one",
            2 => "two",
            3 | 4 => "few",
            _ => "other",
        },
        "he" => {
            if n == 1 {
                "one"
            } else if n == 2 {
                "two"
            } else if n > 10 && n % 10 == 0 {
                "many"
            } else {
                "other"
            }
        }
        "fr" | "pt-BR" | "bn" => {
            if n == 0 || n == 1 {
                "one"
            } else {
                "other"
            }
        }
        "ja" | "zh" | "zh-Hant" | "vi" | "id" => "other",
        _ => {
            if n == 1 {
                "one"
            } else {
                "other"
            }
        }
    }
}

fn decompress_bundle(tag: &str) -> Option<RawLocaleBundle> {
    let (_, gz) = LOCALE_BUNDLES.iter().find(|(t, _)| *t == tag)?;
    let mut decoder = GzDecoder::new(*gz);
    let mut json = Vec::new();
    decoder.read_to_end(&mut json).ok()?;
    serde_json::from_slice(&json).ok()
}

fn detect_system_locale() -> String {
    #[cfg(target_os = "windows")]
    {
        if let Some(locale) = detect_windows_locale() {
            return locale;
        }
    }
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() && trimmed != "C" && trimmed != "POSIX" {
                return trimmed.to_owned();
            }
        }
    }
    "en".to_owned()
}

#[cfg(target_os = "windows")]
fn detect_windows_locale() -> Option<String> {
    use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;

    // LOCALE_NAME_MAX_LENGTH is 85 UTF-16 code units including the trailing NUL.
    let mut buf = [0u16; 85];
    let len = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 1 {
        return None;
    }
    let s = String::from_utf16_lossy(&buf[..(len as usize - 1)]);
    let trimmed = s.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn format_printf_args(template: &str, args: &[&str]) -> String {
    let mut out = String::with_capacity(template.len() + args.len() * 8);
    let bytes = template.as_bytes();
    let mut i = 0usize;
    let mut next_arg = 0usize;

    while i < bytes.len() {
        if bytes[i] != b'%' || i + 1 >= bytes.len() {
            let ch = template[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        if bytes[i + 1] == b'%' {
            out.push('%');
            i += 2;
            continue;
        }
        let mut j = i + 1;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j > i + 1 && j + 1 < bytes.len() && bytes[j] == b'$' && matches!(bytes[j + 1], b's' | b'd') {
            if let Ok(pos) = template[i + 1..j].parse::<usize>() {
                if pos > 0 && pos <= args.len() {
                    out.push_str(args[pos - 1]);
                    i = j + 2;
                    continue;
                }
            }
        } else if matches!(bytes[i + 1], b's' | b'd') {
            if next_arg < args.len() {
                out.push_str(args[next_arg]);
                next_arg += 1;
                i += 2;
                continue;
            }
        }
        out.push('%');
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiles_all_31_canonical_locales_and_exact_en_counts() {
        let locales = I18nCatalog::available_locales();
        assert_eq!(locales.len(), 31, "expected 31 canonical locales, got {locales:?}");
        assert!(!locales.contains(&"iw"));
        assert!(!locales.contains(&"in"));
        assert!(I18nCatalog::total_gzipped_bytes() > 100_000);

        let catalog = I18nCatalog::global();
        assert_eq!(catalog.string_count("en"), 3478);
        assert_eq!(catalog.plural_count("en"), 10);

        for tag in locales {
            assert!(catalog.string_count(tag) > 0, "empty locale {tag}");
        }
    }

    #[test]
    fn maps_aliases_device_locale_and_rtl_flags() {
        assert_eq!(normalize_locale_tag("iw"), "he");
        assert_eq!(normalize_locale_tag("iw-IL"), "he");
        assert_eq!(normalize_locale_tag("in"), "id");
        assert_eq!(normalize_locale_tag("in_ID"), "id");
        assert_eq!(normalize_locale_tag("zh_TW"), "zh-Hant");
        assert_eq!(normalize_locale_tag("pt_BR"), "pt-BR");
        assert_eq!(resolve_language("DEVICE", "ar_EG.UTF-8"), "ar");
        assert_eq!(resolve_language("DEVICE", "xx_YY"), "en");

        assert!(is_rtl("ar"));
        assert!(is_rtl("he"));
        assert!(is_rtl("iw"));
        assert!(is_rtl("ur"));
        assert!(!is_rtl("en"));
        assert!(!is_rtl("ta"));
        assert!(!is_rtl("zh-Hant"));
    }

    #[test]
    fn formats_strings_plurals_and_fallback_bundle_json() {
        let catalog = I18nCatalog::global();
        assert_eq!(catalog.t("en", "action_play_episode", &["S01E01"]), "Play S01E01");
        assert_eq!(catalog.t("en", "addons_badge_catalogs", &["4"]), "4 catalogs");
        let missing_in_de = catalog
            .en
            .s
            .keys()
            .find(|k| !catalog.bundle_for("de").s.contains_key(*k))
            .expect("de is partial locale and should miss at least one en key");
        assert_eq!(
            catalog.t("de", missing_in_de, &[]),
            catalog.t("en", missing_in_de, &[])
        );
        assert_eq!(catalog.t("en", "missing_key_xyz", &[]), "missing_key_xyz");
        println!(
            "LOCALES_COMPILED={} TOTAL_GZIP_BYTES={} EN_GZIP_BYTES={}",
            I18nCatalog::available_locales().len(),
            I18nCatalog::total_gzipped_bytes(),
            I18nCatalog::bundle_gzipped_bytes("en").unwrap()
        );

        assert_eq!(catalog.tp("en", "calendar_episode_count", 1, &[]), "1 episode");
        assert_eq!(catalog.tp("en", "calendar_episode_count", 3, &[]), "3 episodes");
        assert_eq!(catalog.tp("en", "entity_browse_title_count", 1, &[]), "1 title");
        assert_eq!(catalog.tp("en", "entity_browse_title_count", 5, &[]), "5 titles");
        assert_eq!(
            catalog.tp("en", "usenet_stats_releases_average", 2, &["NZB", "2"]),
            "NZB · 2 releases on average"
        );

        assert_eq!(cldr_plural_category("ar", 0), "zero");
        assert_eq!(cldr_plural_category("ar", 2), "two");
        assert_eq!(cldr_plural_category("ar", 5), "few");
        assert_eq!(cldr_plural_category("ar", 15), "many");
        assert_eq!(cldr_plural_category("ru", 1), "one");
        assert_eq!(cldr_plural_category("ru", 3), "few");
        assert_eq!(cldr_plural_category("ru", 12), "many");
        assert_eq!(cldr_plural_category("pl", 2), "few");
        assert_eq!(cldr_plural_category("sl", 2), "two");
        assert_eq!(cldr_plural_category("ja", 1), "other");

        let json_str = catalog.locale_bundle_json("ar");
        let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        assert_eq!(parsed["locale"], "ar");
        assert_eq!(parsed["isRtl"], true);
        let ar_strings = parsed["strings"].as_object().unwrap();
        assert!(ar_strings.len() >= 3478);
        assert!(catalog.en.s.keys().all(|k| ar_strings.contains_key(k)));
    }

    #[test]
    fn switching_locales_evicts_inactive_bundles_and_clears_on_en() {
        let catalog = I18nCatalog::new();
        assert_eq!(catalog.cache.read().unwrap().len(), 0);

        let _ = catalog.bundle_for("ar");
        assert!(catalog.cache.read().unwrap().len() <= 1);
        assert!(catalog.cache.read().unwrap().contains_key("ar"));

        let _ = catalog.bundle_for("de");
        assert_eq!(catalog.cache.read().unwrap().len(), 1);
        assert!(catalog.cache.read().unwrap().contains_key("de"));

        let _ = catalog.bundle_for("pt-BR");
        assert_eq!(catalog.cache.read().unwrap().len(), 1);
        assert!(catalog.cache.read().unwrap().contains_key("pt-BR"));

        let _ = catalog.bundle_for("en");
        assert_eq!(catalog.cache.read().unwrap().len(), 0);
    }
}
