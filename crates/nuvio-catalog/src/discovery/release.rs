//! Live date provider and release-date parsing matching `EpisodeReleaseDateParser.kt` & `ReleaseInfoUtils.kt`.

use std::sync::LazyLock;

use chrono::{Datelike, FixedOffset, Local, NaiveDate, NaiveDateTime, TimeZone, Utc};
use regex::Regex;

use crate::models::MetaPreview;

static YEAR_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(19|20)\d{2}\b").expect("valid year regex"));
static EMBEDDED_ISO_DATE_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b\d{4}-\d{2}-\d{2}\b").expect("valid iso date regex"));
static ZONED_ISO_DT_REGEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.(\d{1,9}))?(Z|[+-]\d{2}:?\d{2})$")
        .expect("valid zoned datetime regex")
});
static LOCAL_ISO_DT_REGEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.(\d{1,9}))?$")
        .expect("valid local datetime regex")
});

/// Returns the viewer's live local calendar date (never hardcoded).
pub fn today_iso_date() -> NaiveDate {
    Local::now().date_naive()
}

pub fn today_iso_string() -> String {
    today_iso_date().format("%Y-%m-%d").to_string()
}

pub fn now_epoch_ms() -> i64 {
    Utc::now().timestamp_millis()
}

/// Parses a strict `YYYY-MM-DD` calendar date string.
pub fn parse_iso_date(raw: &str) -> Option<NaiveDate> {
    let trimmed = raw.trim();
    if trimmed.len() != 10 {
        return None;
    }
    NaiveDate::parse_from_str(trimmed, "%Y-%m-%d").ok()
}

/// Parses episode/item release timestamp matching `EpisodeReleaseDateParser.kt`:
/// - Zoned ISO datetime (`Z` or `±HH:MM` / `±HHMM`) -> exact UTC epoch ms.
/// - Naive local ISO datetime (no zone suffix) -> viewer's local timezone epoch ms.
/// - Plain `YYYY-MM-DD` -> UTC midnight epoch ms.
/// - Embedded `YYYY-MM-DD` -> UTC midnight epoch ms.
pub fn parse_episode_release_epoch_ms(raw: &str) -> Option<i64> {
    let value = raw.trim();
    if value.is_empty() {
        return None;
    }
    if let Some(ms) = parse_zoned_datetime_epoch_ms(value) {
        return Some(ms);
    }
    if let Some(ms) = parse_local_datetime_epoch_ms(value) {
        return Some(ms);
    }
    if let Some(date) = parse_iso_date(value) {
        return date
            .and_hms_opt(0, 0, 0)
            .map(|dt| Utc.from_utc_datetime(&dt).timestamp_millis());
    }
    let m = EMBEDDED_ISO_DATE_REGEX.find(value)?;
    let date = parse_iso_date(m.as_str())?;
    date.and_hms_opt(0, 0, 0)
        .map(|dt| Utc.from_utc_datetime(&dt).timestamp_millis())
}

fn parse_zoned_datetime_epoch_ms(value: &str) -> Option<i64> {
    let caps = ZONED_ISO_DT_REGEX.captures(value)?;
    let dt = build_naive_datetime(&caps)?;
    let zone = caps.get(8)?.as_str();
    let offset = if zone == "Z" {
        FixedOffset::east_opt(0)?
    } else {
        let sign = match zone.as_bytes().first()? {
            b'+' => 1i32,
            b'-' => -1i32,
            _ => return None,
        };
        let digits: String = zone[1..].chars().filter(|c| *c != ':').collect();
        if digits.len() != 4 {
            return None;
        }
        let hours: i32 = digits[0..2].parse().ok()?;
        let mins: i32 = digits[2..4].parse().ok()?;
        if hours > 23 || mins > 59 {
            return None;
        }
        FixedOffset::east_opt(sign * (hours * 3600 + mins * 60))?
    };
    offset
        .from_local_datetime(&dt)
        .single()
        .map(|d| d.timestamp_millis())
}

fn parse_local_datetime_epoch_ms(value: &str) -> Option<i64> {
    let caps = LOCAL_ISO_DT_REGEX.captures(value)?;
    let dt = build_naive_datetime(&caps)?;
    Local
        .from_local_datetime(&dt)
        .earliest()
        .or_else(|| Local.from_local_datetime(&dt).latest())
        .map(|d| d.timestamp_millis())
}

fn build_naive_datetime(caps: &regex::Captures<'_>) -> Option<NaiveDateTime> {
    let year: i32 = caps.get(1)?.as_str().parse().ok()?;
    let month: u32 = caps.get(2)?.as_str().parse().ok()?;
    let day: u32 = caps.get(3)?.as_str().parse().ok()?;
    let hour: u32 = caps.get(4)?.as_str().parse().ok()?;
    let min: u32 = caps.get(5)?.as_str().parse().ok()?;
    let sec: u32 = caps.get(6)?.as_str().parse().ok()?;
    let ms: u32 = caps
        .get(7)
        .map(|m| {
            let mut s = m.as_str().to_owned();
            while s.len() < 3 {
                s.push('0');
            }
            s[..3].parse().unwrap_or(0)
        })
        .unwrap_or(0);
    let date = NaiveDate::from_ymd_opt(year, month, day)?;
    date.and_hms_milli_opt(hour, min, sec, ms)
}

pub fn is_episode_release_aired(raw: &str, now_ms: i64) -> Option<bool> {
    parse_episode_release_epoch_ms(raw).map(|ts| ts <= now_ms)
}

/// True when `released_date` is on or before `today` (plain date compared directly to avoid TZ shift).
pub fn is_released_by(today: NaiveDate, released_date: &str) -> bool {
    let trimmed = released_date.trim();
    if trimmed.is_empty() {
        return true;
    }
    if let Some(date) = parse_iso_date(trimmed) {
        return date <= today;
    }
    if let Some(m) = EMBEDDED_ISO_DATE_REGEX.find(trimmed) {
        if let Some(date) = parse_iso_date(m.as_str()) {
            return date <= today;
        }
    }
    true
}

/// Exact port of `ReleaseInfoUtils.kt`: checks `raw_release_date`, then `release_info` full date,
/// then `\b(19|20)\d{2}\b > today.year()`.
pub fn is_preview_unreleased(item: &MetaPreview, today: NaiveDate, now_ms: i64) -> bool {
    if let Some(raw) = item
        .raw_release_date
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(has_aired) = is_episode_release_aired(raw, now_ms) {
            return !has_aired;
        }
    }
    let Some(info) = item.release_info.as_deref().map(str::trim) else {
        return false;
    };
    if let Some(has_aired) = is_episode_release_aired(info, now_ms) {
        return !has_aired;
    }
    let Some(m) = YEAR_REGEX.find(info) else {
        return false;
    };
    let Ok(release_year) = m.as_str().parse::<i32>() else {
        return false;
    };
    release_year > today.year()
}

pub fn filter_released_items(
    items: Vec<MetaPreview>,
    today: NaiveDate,
    now_ms: i64,
) -> Vec<MetaPreview> {
    items
        .into_iter()
        .filter(|item| !is_preview_unreleased(item, today, now_ms))
        .collect()
}

/// Helper converting `NaiveDate` to UTC midnight epoch milliseconds.
pub fn date_utc_midnight_ms(date: NaiveDate) -> i64 {
    date.and_hms_opt(0, 0, 0)
        .map(|dt| Utc.from_utc_datetime(&dt).timestamp_millis())
        .unwrap_or(0)
}
