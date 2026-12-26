use std::collections::HashMap;
use std::sync::LazyLock;

use chardetng::EncodingDetector;
use encoding_rs::{
    BIG5, EUC_KR, Encoding, GB18030, KOI8_R, SHIFT_JIS, UTF_16BE, UTF_16LE, WINDOWS_874,
    WINDOWS_1250, WINDOWS_1251, WINDOWS_1252, WINDOWS_1253, WINDOWS_1254, WINDOWS_1255,
    WINDOWS_1256, WINDOWS_1258,
};
use regex::Regex;

const MAX_SAMPLE_BYTES: usize = 4_096;

static WIN1252_REVERSE_MAP: LazyLock<HashMap<char, u8>> = LazyLock::new(|| {
    let mut map = HashMap::with_capacity(256);
    for b in 0u8..=255 {
        let single = [b];
        if let Some(decoded) = WINDOWS_1252
            .decode_without_bom_handling_and_without_replacement(&single)
            && decoded.chars().count() == 1
            && let Some(ch) = decoded.chars().next()
        {
            map.insert(ch, b);
        }
    }
    map
});

static SDH_SQUARE_BRACKETS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[[^\]]*\][ \t]*").expect("valid sdh bracket regex"));
static SDH_PARENS_ASCII: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\([^)]*\)[ \t]*").expect("valid sdh paren regex"));
static SDH_PARENS_FULLWIDTH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"（[^）]*）[ \t]*").expect("valid sdh fullwidth paren regex"));
static SDH_MUSIC_NOTES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"♪[^♪\r\n]*♪?[ \t]*").expect("valid sdh music regex"));
static SDH_SPEAKER_LABEL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^([ \t]*-[ \t]*)?(?:[A-Za-z0-9 ()'#.,]+|\[[^\]\r\n]*\]):(?:\s|$)[ \t]*")
        .expect("valid sdh speaker regex")
});

/// Subtitle charset detector using BOM checks -> strict UTF-8 -> language-hinted legacy encodings
/// -> `chardetng` + `encoding_rs`, followed by Ktuvit double-encoded Hebrew mojibake repair.
pub struct SubtitleCharsetDetector;

impl SubtitleCharsetDetector {
    pub fn decode(bytes: &[u8], language_hint: Option<&str>) -> String {
        Self::decode_with_charset(bytes, language_hint).0
    }

    pub fn decode_with_charset(bytes: &[u8], language_hint: Option<&str>) -> (String, &'static str) {
        if bytes.is_empty() {
            return (String::new(), "UTF-8");
        }

        if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
            let text = String::from_utf8_lossy(rest).into_owned();
            return (repair_ktuvit_hebrew_if_needed(&text, language_hint), "UTF-8-BOM");
        }
        if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
            let (text, _) = UTF_16LE.decode_without_bom_handling(rest);
            return (text.into_owned(), "UTF-16LE");
        }
        if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
            let (text, _) = UTF_16BE.decode_without_bom_handling(rest);
            return (text.into_owned(), "UTF-16BE");
        }

        if let Ok(utf8) = std::str::from_utf8(bytes) {
            return (repair_ktuvit_hebrew_if_needed(utf8, language_hint), "UTF-8");
        }

        let encoding = resolve_encoding_from_hint(bytes, language_hint)
            .unwrap_or_else(|| detect_with_chardetng(bytes));
        let (decoded, _) = encoding.decode_without_bom_handling(bytes);
        let repaired = repair_ktuvit_hebrew_if_needed(&decoded, language_hint);
        (repaired, encoding.name())
    }

    pub fn normalize_to_utf8(bytes: &[u8], language_hint: Option<&str>) -> Vec<u8> {
        Self::decode(bytes, language_hint).into_bytes()
    }
}

/// Repairs double-encoded Hebrew mojibake common on Ktuvit:
/// 1. Windows-1255 Hebrew bytes misread as Windows-1252/Latin-1 and re-saved as UTF-8.
/// 2. UTF-8 Hebrew bytes (`0xD7 0x90..0xBA` / `0xD6 0xB0..0xCF`) misread as Windows-1252 and re-saved as UTF-8.
pub fn repair_ktuvit_hebrew_if_needed(text: &str, language_hint: Option<&str>) -> String {
    if text.is_empty() {
        return String::new();
    }
    let normalized = language_hint
        .map(|h| {
            h.trim()
                .to_ascii_lowercase()
                .split(['-', '_'])
                .next()
                .unwrap_or("")
                .to_owned()
        })
        .unwrap_or_default();
    let is_hebrew_hint = matches!(normalized.as_str(), "heb" | "he" | "iw")
        || normalized.starts_with("hebrew");

    if !is_hebrew_hint && !normalized.is_empty() {
        return text.to_owned();
    }

    if let Some(repaired) = try_repair_utf8_as_latin1_hebrew(text) {
        return repaired;
    }

    let words: Vec<&str> = text
        .split_whitespace()
        .filter(|w| w.chars().count() >= 2 && w.chars().any(char::is_alphabetic))
        .collect();
    if words.is_empty() {
        return text.to_owned();
    }

    let mojibake_words = words
        .iter()
        .filter(|word| {
            word.chars().all(|c| {
                ('\u{00E0}'..='\u{00FA}').contains(&c)
                    || "<i></i>-.,!?:'\"<>/\\_()\r\n".contains(c)
            })
        })
        .count();

    let threshold = if is_hebrew_hint { 5 } else { 10 };
    if mojibake_words >= threshold && mojibake_words * 2 >= words.len() {
        if let Some(win1252_bytes) = encode_strict_win1252(text) {
            let (candidate, _) = WINDOWS_1255.decode_without_bom_handling(&win1252_bytes);
            let hebrew_chars = candidate
                .chars()
                .filter(|c| ('\u{0590}'..='\u{05FF}').contains(c))
                .count();
            if hebrew_chars >= 10 {
                return candidate.into_owned();
            }
        }
    }

    text.to_owned()
}

fn try_repair_utf8_as_latin1_hebrew(text: &str) -> Option<String> {
    if !text.contains('\u{00D7}') && !text.contains('\u{00D6}') {
        return None;
    }
    let bytes = encode_strict_win1252(text)?;
    let recovered = std::str::from_utf8(&bytes).ok()?;
    let hebrew_chars = recovered
        .chars()
        .filter(|c| ('\u{0590}'..='\u{05FF}').contains(c))
        .count();
    let artifact_before = text.chars().filter(|&c| c == '\u{00D7}' || c == '\u{00D6}').count();
    let artifact_after = recovered
        .chars()
        .filter(|&c| c == '\u{00D7}' || c == '\u{00D6}')
        .count();
    (hebrew_chars >= 2 && artifact_after < artifact_before).then(|| recovered.to_owned())
}

fn encode_strict_win1252(text: &str) -> Option<Vec<u8>> {
    let map = &*WIN1252_REVERSE_MAP;
    let mut out = Vec::with_capacity(text.len());
    for ch in text.chars() {
        out.push(*map.get(&ch)?);
    }
    Some(out)
}

fn detect_with_chardetng(bytes: &[u8]) -> &'static Encoding {
    let sample = &bytes[..bytes.len().min(MAX_SAMPLE_BYTES)];
    let mut detector = EncodingDetector::new();
    detector.feed(sample, bytes.len() <= MAX_SAMPLE_BYTES);
    let guessed = detector.guess(None, true);
    if guessed == encoding_rs::UTF_8 {
        WINDOWS_1252
    } else {
        guessed
    }
}

fn resolve_encoding_from_hint(bytes: &[u8], language_hint: Option<&str>) -> Option<&'static Encoding> {
    let normalized = language_hint?.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return None;
    }
    let lang = normalized.split(['-', '_']).next()?;
    let enc = if matches!(lang, "heb" | "he" | "iw") || lang.starts_with("hebrew") {
        WINDOWS_1255
    } else if matches!(lang, "ara" | "ar") || lang.starts_with("arabic") {
        WINDOWS_1256
    } else if matches!(lang, "ell" | "el" | "gre") || lang.starts_with("greek") {
        WINDOWS_1253
    } else if matches!(lang, "tur" | "tr") || lang.starts_with("turkish") {
        WINDOWS_1254
    } else if matches!(lang, "rus" | "ru" | "ukr" | "uk" | "bel" | "be" | "bul" | "bg" | "mkd" | "mk" | "srp" | "sr")
        || lang.starts_with("russian")
        || lang.starts_with("ukrainian")
        || lang.starts_with("bulgarian")
        || lang.starts_with("serbian")
        || lang.starts_with("cyrillic")
    {
        if has_koi8_vowels(bytes) {
            KOI8_R
        } else {
            WINDOWS_1251
        }
    } else if matches!(
        lang,
        "por" | "pt" | "spa" | "es" | "fra" | "fre" | "fr" | "deu" | "ger" | "de"
            | "ita" | "it" | "nld" | "dut" | "nl" | "eng" | "en" | "dan" | "da"
            | "swe" | "sv" | "nor" | "no" | "fin" | "fi" | "cat" | "ca" | "glg" | "gl"
            | "eus" | "baq" | "eu"
    ) || lang.starts_with("portuguese")
        || lang.starts_with("spanish")
        || lang.starts_with("french")
        || lang.starts_with("german")
        || lang.starts_with("italian")
        || lang.starts_with("dutch")
        || lang.starts_with("english")
    {
        WINDOWS_1252
    } else if matches!(lang, "tha" | "th") || lang.starts_with("thai") {
        WINDOWS_874
    } else if matches!(lang, "vie" | "vi") || lang.starts_with("vietnamese") {
        WINDOWS_1258
    } else if matches!(
        lang,
        "pol" | "pl" | "ces" | "cs" | "cze" | "hun" | "hu" | "slv" | "sl" | "hrv" | "hr"
            | "ron" | "ro" | "rum" | "slk" | "sk"
    ) || lang.starts_with("polish")
        || lang.starts_with("czech")
        || lang.starts_with("hungarian")
        || lang.starts_with("romanian")
        || lang.starts_with("croatian")
        || lang.starts_with("slovak")
        || lang.starts_with("slovenian")
    {
        WINDOWS_1250
    } else if matches!(lang, "zho" | "zh" | "chi") || lang.starts_with("chinese") {
        if normalized.contains("tw")
            || normalized.contains("hk")
            || normalized.contains("traditional")
            || normalized.contains("hant")
        {
            BIG5
        } else {
            GB18030
        }
    } else if matches!(lang, "jpn" | "ja") || lang.starts_with("japanese") {
        SHIFT_JIS
    } else if matches!(lang, "kor" | "ko") || lang.starts_with("korean") {
        EUC_KR
    } else {
        return None;
    };
    Some(enc)
}

fn has_koi8_vowels(bytes: &[u8]) -> bool {
    let sample = &bytes[..bytes.len().min(MAX_SAMPLE_BYTES)];
    let mut win1251_vowels = 0usize;
    let mut koi8_vowels = 0usize;
    for &b in sample {
        if matches!(b, 0xEE | 0xE0 | 0xE5 | 0xE8 | 0xFF | 0xFB) {
            win1251_vowels += 1;
        }
        if matches!(b, 0xCF | 0xC1 | 0xC5 | 0xC9 | 0xD5 | 0xDF) {
            koi8_vowels += 1;
        }
    }
    koi8_vowels > win1251_vowels && koi8_vowels >= 3
}

/// Strips SDH annotations: speaker labels, `[music]`, `(sighs)`, `（sighs）`, and `♪...♪` cues.
/// Mirrors `SubtitleSdhFilter.kt` (preserving pure numeric parentheticals like `(1999)`).
pub fn strip_sdh(text: &str) -> Option<String> {
    let after_speaker = SDH_SPEAKER_LABEL.replace_all(text, |caps: &regex::Captures<'_>| {
        caps.get(1).map_or("", |m| m.as_str()).to_owned()
    });
    let after_brackets = SDH_SQUARE_BRACKETS.replace_all(&after_speaker, "");
    let after_music = SDH_MUSIC_NOTES.replace_all(&after_brackets, "");
    let after_ascii_parens = strip_non_numeric_parens(&after_music, &SDH_PARENS_ASCII, '(', ')');
    let after_fw_parens =
        strip_non_numeric_parens(&after_ascii_parens, &SDH_PARENS_FULLWIDTH, '（', '）');

    let cleaned: String = after_fw_parens
        .lines()
        .map(str::trim_end)
        .filter(|line| line.chars().any(|c| !c.is_whitespace() && c != '-'))
        .collect::<Vec<_>>()
        .join("\n");
    (!cleaned.trim().is_empty()).then_some(cleaned)
}

fn strip_non_numeric_parens(text: &str, re: &Regex, open: char, close: char) -> String {
    re.replace_all(text, |caps: &regex::Captures<'_>| {
        let matched = caps.get(0).map_or("", |m| m.as_str());
        let trimmed = matched.trim_end_matches([' ', '\t']);
        let inner = trimmed
            .strip_prefix(open)
            .and_then(|s| s.strip_suffix(close))
            .unwrap_or("");
        if !inner.is_empty() && inner.chars().all(|c| c.is_ascii_digit()) {
            return matched.to_owned();
        }
        String::new()
    })
    .into_owned()
}
