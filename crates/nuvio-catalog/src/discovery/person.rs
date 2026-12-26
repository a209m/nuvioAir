//! Person Detail view model fixing `P1-03` (uses live `today_iso_date()` instead of hardcoded `2026-04-03`).

use std::collections::HashSet;

use chrono::{Datelike, NaiveDate};
use nuvio_core::AppError;
use serde::{Deserialize, Serialize};

use crate::discovery::port::stable_meta_key;
use crate::discovery::release::{parse_iso_date, today_iso_date};
use crate::models::{MetaPreview, PersonDetail};
use crate::tmdb::TmdbClient;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersonDetailView {
    pub detail: PersonDetail,
    pub age: Option<i32>,
    pub credit_summary: String,
    pub popular_credits: Vec<MetaPreview>,
    pub latest_credits: Vec<MetaPreview>,
    pub upcoming_credits: Vec<MetaPreview>,
}

/// Calculates accurate age using the live local date (never hardcoded `2026-04-03`).
pub fn calculate_age(birthday: &str, deathday: Option<&str>) -> Option<i32> {
    calculate_age_on(birthday, deathday, today_iso_date())
}

/// Pure deterministic age calculation relative to `today` (or `deathday` if deceased).
/// Handles leap-day birthdays (`Feb 29`): in non-leap years, age increments on `Mar 1`
/// (matching `(end_month, end_day) < (birth_month, birth_day)`).
pub fn calculate_age_on(birthday: &str, deathday: Option<&str>, today: NaiveDate) -> Option<i32> {
    let birth = parse_iso_date(birthday)?;
    let end = deathday
        .and_then(parse_iso_date)
        .unwrap_or(today);
    let mut age = end.year() - birth.year();
    if (end.month(), end.day()) < (birth.month(), birth.day()) {
        age -= 1;
    }
    (age >= 0).then_some(age)
}

/// Builds deduplicated and sorted person credit rails (`Popular`, `Latest`, `Upcoming`) using live date.
pub fn build_person_detail_view(detail: PersonDetail) -> PersonDetailView {
    build_person_detail_view_on(detail, today_iso_date())
}

/// Pure deterministic builder accepting injectable `today` for golden tests.
pub fn build_person_detail_view_on(detail: PersonDetail, today: NaiveDate) -> PersonDetailView {
    let age = detail
        .birthday
        .as_deref()
        .and_then(|b| calculate_age_on(b, detail.deathday.as_deref(), today));

    let mut seen = HashSet::new();
    let all_credits: Vec<MetaPreview> = detail
        .movie_credits
        .iter()
        .chain(detail.tv_credits.iter())
        .filter(|c| seen.insert(stable_meta_key(&c.content_type, &c.id)))
        .cloned()
        .collect();

    let credit_summary = build_credit_summary(&all_credits);
    let today_str = today.format("%Y-%m-%d").to_string();

    let mut popular_credits = all_credits.clone();
    popular_credits.sort_by(|a, b| {
        b.popularity
            .unwrap_or(0.0)
            .total_cmp(&a.popularity.unwrap_or(0.0))
    });

    let mut latest_credits: Vec<MetaPreview> = all_credits
        .iter()
        .filter(|c| {
            c.raw_release_date
                .as_deref()
                .is_some_and(|d| d <= today_str.as_str())
        })
        .cloned()
        .collect();
    latest_credits.sort_by(|a, b| {
        b.raw_release_date
            .as_deref()
            .unwrap_or("")
            .cmp(a.raw_release_date.as_deref().unwrap_or(""))
    });

    let mut upcoming_credits: Vec<MetaPreview> = all_credits
        .into_iter()
        .filter(|c| {
            c.raw_release_date
                .as_deref()
                .is_some_and(|d| d > today_str.as_str())
        })
        .collect();
    upcoming_credits.sort_by(|a, b| {
        a.raw_release_date
            .as_deref()
            .unwrap_or("")
            .cmp(b.raw_release_date.as_deref().unwrap_or(""))
    });

    PersonDetailView {
        detail,
        age,
        credit_summary,
        popular_credits,
        latest_credits,
        upcoming_credits,
    }
}

fn build_credit_summary(credits: &[MetaPreview]) -> String {
    if credits.is_empty() {
        return String::new();
    }
    let first_year = credits
        .iter()
        .filter_map(|c| {
            c.raw_release_date
                .as_deref()
                .and_then(|d| d.get(..4))
                .and_then(|y| y.parse::<i32>().ok())
        })
        .min();
    let noun = if credits.len() == 1 { "title" } else { "titles" };
    match first_year {
        Some(year) => format!("{} {noun} · since {year}", credits.len()),
        None => format!("{} {noun}", credits.len()),
    }
}

pub async fn load_person_detail(
    tmdb: &TmdbClient,
    person_id: i64,
    prefer_crew_credits: Option<bool>,
) -> Result<Option<PersonDetailView>, AppError> {
    Ok(tmdb
        .fetch_person_detail(person_id, prefer_crew_credits)
        .await?
        .map(build_person_detail_view))
}
