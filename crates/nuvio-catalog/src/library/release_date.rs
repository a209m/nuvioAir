//! Timezone-safe `EpisodeReleaseDateParser` matching `core/time/EpisodeReleaseDateParser.kt`.
//!
//! Rules:
//! - Plain ISO dates (`YYYY-MM-DD`) carry NO timezone info and NEVER shift calendar day across
//!   any UTC or DST offset (epoch instant = UTC midnight).
//! - Zoned ISO-8601 timestamps (`...Z`, `...+02:00`, `...-0500`) represent exact UTC instants and
//!   convert accurately to the viewer's local timezone before extracting the civil date.
//! - Naive ISO datetimes (`YYYY-MM-DDTHH:MM:SS[.frac]`) validate cleanly without panicking; their
//!   local civil date is the supplied date and their epoch instant is interpreted in the viewer's offset.

use std::sync::OnceLock;

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, TimeZone};
use regex::Regex;

const MILLIS_PER_SECOND: i64 = 1_000;
const MILLIS_PER_MINUTE: i64 = 60 * MILLIS_PER_SECOND;
const MILLIS_PER_HOUR: i64 = 60 * MILLIS_PER_MINUTE;
pub const MILLIS_PER_DAY: i64 = 24 * MILLIS_PER_HOUR;

fn iso_date_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\d{4}-\d{2}-\d{2}$").expect("valid ISO date regex"))
}

fn zoned_iso_datetime_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.(\d{1,9}))?(Z|[+-]\d{2}:?\d{2})$",
        )
        .expect("valid zoned ISO datetime regex")
    })
}

fn local_iso_datetime_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.(\d{1,9}))?$")
            .expect("valid local ISO datetime regex")
    })
}

/// Validates and returns a plain `YYYY-MM-DD` Gregorian calendar date.
pub fn parse_iso_calendar_date(raw: Option<&str>) -> Option<String> {
    let date = raw?.trim();
    if !iso_date_regex().is_match(date) {
        return None;
    }
    let year: i32 = date.get(0..4)?.parse().ok()?;
    let month: u32 = date.get(5..7)?.parse().ok()?;
    let day: u32 = date.get(8..10)?.parse().ok()?;
    NaiveDate::from_ymd_opt(year, month, day)?;
    Some(date.to_owned())
}

/// Converts a plain `YYYY-MM-DD` date string to Unix epoch days (Howard Hinnant's algorithm).
pub fn iso_epoch_day(date: &str) -> Option<i64> {
    let validated = parse_iso_calendar_date(Some(date))?;
    let year: i32 = validated.get(0..4)?.parse().ok()?;
    let month: u32 = validated.get(5..7)?.parse().ok()?;
    let day: u32 = validated.get(8..10)?.parse().ok()?;
    Some(ymd_to_epoch_day(year, month, day))
}

/// Converts Unix epoch day back to `YYYY-MM-DD` (exact inverse of `iso_epoch_day`).
pub fn iso_date_from_epoch_day(epoch_day: i64) -> String {
    let z = epoch_day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = y + i64::from(m <= 2);
    format!("{year:04}-{m:02}-{d:02}")
}

/// Parses a zoned ISO-8601 timestamp (`Z` or `±HH:MM` / `±HHMM`) into exact UTC epoch milliseconds.
pub fn parse_zoned_iso_datetime_to_epoch_ms(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    let caps = zoned_iso_datetime_regex().captures(trimmed)?;
    let (year, month, day, hour, minute, second, millis) = parse_components(&caps)?;
    let offset_ms = parse_offset_ms(caps.get(8)?.as_str())?;
    let utc_ms = ymd_hms_to_utc_ms(year, month, day, hour, minute, second, millis)?;
    utc_ms.checked_sub(offset_ms)
}

/// Converts a release date string to the viewer's local calendar date using a `FixedOffset`.
/// Plain `YYYY-MM-DD` values NEVER shift day regardless of `tz`.
pub fn parse_episode_release_local_date(raw: Option<&str>, tz: &FixedOffset) -> Option<String> {
    parse_episode_release_local_date_with_fn(raw, |epoch_ms| {
        DateTime::from_timestamp_millis(epoch_ms)
            .map(|dt| dt.with_timezone(tz).format("%Y-%m-%d").to_string())
    })
}

/// Same as `parse_episode_release_local_date`, accepting a custom instant -> local ISO date
/// converter for DST-aware IANA timezone rules.
pub fn parse_episode_release_local_date_with_fn<F>(
    raw: Option<&str>,
    local_date_at_epoch_ms: F,
) -> Option<String>
where
    F: Fn(i64) -> Option<String>,
{
    let value = raw?.trim();
    if value.is_empty() {
        return None;
    }
    // 1. Plain ISO date: never shifts across timezones.
    if let Some(plain) = parse_iso_calendar_date(Some(value)) {
        return Some(plain);
    }
    // 2. Zoned ISO-8601 datetime: convert UTC instant to viewer's local civil date.
    if let Some(epoch_ms) = parse_zoned_iso_datetime_to_epoch_ms(value) {
        return local_date_at_epoch_ms(epoch_ms);
    }
    // 3. Naive local ISO datetime: validate components and keep civil date without shifting.
    if let Some(caps) = local_iso_datetime_regex().captures(value)
        && parse_components(&caps).is_some()
    {
        return parse_iso_calendar_date(value.get(..10));
    }
    // 4. Reject malformed ISO-8601 datetime strings instead of masking invalid times via fallback.
    if is_malformed_iso_datetime(value) {
        return None;
    }
    // 5. Embedded ISO date fallback (`(?<!\d)\d{4}-\d{2}-\d{2}(?!\d)`).
    find_embedded_iso_date(value)
}

/// Converts a release date string to UTC epoch milliseconds:
/// - Zoned timestamps use their exact UTC instant.
/// - Naive datetimes are interpreted in `tz`.
/// - Plain or embedded `YYYY-MM-DD` values use UTC midnight.
pub fn parse_episode_release_epoch_ms(raw: Option<&str>, tz: &FixedOffset) -> Option<i64> {
    let value = raw?.trim();
    if value.is_empty() {
        return None;
    }
    if let Some(ms) = parse_zoned_iso_datetime_to_epoch_ms(value) {
        return Some(ms);
    }
    if let Some(caps) = local_iso_datetime_regex().captures(value) {
        let (year, month, day, hour, minute, second, millis) = parse_components(&caps)?;
        let date = NaiveDate::from_ymd_opt(year, month, day)?;
        let time = chrono::NaiveTime::from_hms_milli_opt(hour, minute, second, millis)?;
        let naive = NaiveDateTime::new(date, time);
        return tz.from_local_datetime(&naive).earliest().map(|dt| dt.timestamp_millis());
    }
    if let Some(plain) = parse_iso_calendar_date(Some(value)) {
        return iso_epoch_day(&plain).map(|d| d * MILLIS_PER_DAY);
    }
    if is_malformed_iso_datetime(value) {
        return None;
    }
    find_embedded_iso_date(value)
        .and_then(|d| iso_epoch_day(&d))
        .map(|d| d * MILLIS_PER_DAY)
}

fn is_malformed_iso_datetime(value: &str) -> bool {
    value.as_bytes().get(10) == Some(&b'T') && parse_iso_calendar_date(value.get(..10)).is_some()
}

pub fn is_episode_release_aired(
    raw: Option<&str>,
    now_epoch_ms: i64,
    tz: &FixedOffset,
) -> Option<bool> {
    parse_episode_release_epoch_ms(raw, tz).map(|release_ms| release_ms <= now_epoch_ms)
}

pub fn days_until_episode_release(
    today_iso_date: &str,
    released_date: &str,
    tz: &FixedOffset,
) -> Option<i32> {
    let start_day = iso_epoch_day(today_iso_date.trim())?;
    let target_date = parse_episode_release_local_date(Some(released_date), tz)?;
    let target_day = iso_epoch_day(&target_date)?;
    i32::try_from(target_day - start_day).ok()
}

/// Checks whether an episode is released on or before `today_iso_date`.
/// Returns `false` if `available == false`; returns `true` when `released_date` is absent/unparseable.
pub fn is_released_by(
    today_iso_date: &str,
    released_date: Option<&str>,
    available: bool,
    tz: &FixedOffset,
) -> bool {
    if !available {
        return false;
    }
    let Some(raw) = released_date.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    let (Some(today_day), Some(target_date)) = (
        iso_epoch_day(today_iso_date.trim()),
        parse_episode_release_local_date(Some(raw), tz),
    ) else {
        return true;
    };
    iso_epoch_day(&target_date).is_none_or(|target_day| target_day <= today_day)
}

fn parse_components(caps: &regex::Captures<'_>) -> Option<(i32, u32, u32, u32, u32, u32, u32)> {
    let year: i32 = caps.get(1)?.as_str().parse().ok()?;
    let month: u32 = caps.get(2)?.as_str().parse().ok()?;
    let day: u32 = caps.get(3)?.as_str().parse().ok()?;
    let hour: u32 = caps.get(4)?.as_str().parse().ok()?;
    let minute: u32 = caps.get(5)?.as_str().parse().ok()?;
    let second: u32 = caps.get(6)?.as_str().parse().ok()?;
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    NaiveDate::from_ymd_opt(year, month, day)?;
    let millis = match caps.get(7) {
        Some(frac) => {
            let s = frac.as_str();
            let mut padded = [b'0'; 3];
            for (i, b) in s.bytes().take(3).enumerate() {
                padded[i] = b;
            }
            std::str::from_utf8(&padded).ok()?.parse::<u32>().ok()?
        }
        None => 0,
    };
    Some((year, month, day, hour, minute, second, millis))
}

fn parse_offset_ms(raw: &str) -> Option<i64> {
    if raw == "Z" {
        return Some(0);
    }
    let bytes = raw.as_bytes();
    let sign = match bytes.first()? {
        b'+' => 1_i64,
        b'-' => -1_i64,
        _ => return None,
    };
    let rest = raw.get(1..)?;
    let digits: String = rest.chars().filter(|&c| c != ':').collect();
    if digits.len() != 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let hours: i64 = digits[0..2].parse().ok()?;
    let minutes: i64 = digits[2..4].parse().ok()?;
    if hours > 23 || minutes > 59 {
        return None;
    }
    Some(sign * (hours * MILLIS_PER_HOUR + minutes * MILLIS_PER_MINUTE))
}

fn ymd_to_epoch_day(year: i32, month: u32, day: u32) -> i64 {
    let y = i64::from(year) - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let d = i64::from(day);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn ymd_hms_to_utc_ms(
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
    millis: u32,
) -> Option<i64> {
    let epoch_day = ymd_to_epoch_day(year, month, day);
    epoch_day
        .checked_mul(MILLIS_PER_DAY)?
        .checked_add(i64::from(hour) * MILLIS_PER_HOUR)?
        .checked_add(i64::from(minute) * MILLIS_PER_MINUTE)?
        .checked_add(i64::from(second) * MILLIS_PER_SECOND)?
        .checked_add(i64::from(millis))
}

/// Scans for `(?<!\d)\d{4}-\d{2}-\d{2}(?!\d)` safely across arbitrary UTF-8 without lookbehind.
fn find_embedded_iso_date(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    if bytes.len() < 10 {
        return None;
    }
    for i in 0..=bytes.len() - 10 {
        let prev_is_digit = i > 0 && bytes[i - 1].is_ascii_digit();
        let next_is_digit = i + 10 < bytes.len() && bytes[i + 10].is_ascii_digit();
        if prev_is_digit || next_is_digit {
            continue;
        }
        let slice = &bytes[i..i + 10];
        let is_pattern = slice[4] == b'-'
            && slice[7] == b'-'
            && slice[0..4].iter().all(u8::is_ascii_digit)
            && slice[5..7].iter().all(u8::is_ascii_digit)
            && slice[8..10].iter().all(u8::is_ascii_digit);
        if is_pattern
            && let Ok(text) = std::str::from_utf8(slice)
            && let Some(valid) = parse_iso_calendar_date(Some(text))
        {
            return Some(valid);
        }
    }
    None
}
