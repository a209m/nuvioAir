use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use lru::LruCache;
use nuvio_core::{API_RESPONSE_MAX_BYTES, AppError, build_http_client, read_bounded_text, redact_sensitive};
use regex::Regex;
use reqwest::header::ACCEPT;
use serde::{Deserialize, Serialize};

pub const DEFAULT_PARENTAL_GUIDE_BASE_URL: &str = "https://api.tiffara.com";
pub const PARENTAL_GUIDE_TIMEOUT: Duration = Duration::from_secs(10);
const CACHE_CAPACITY: usize = 256;

static IMDB_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"tt\d+").expect("valid imdb regex"));

/// 5-category parental guide ratings from `api.tiffara.com` matching `ParentalGuideRepository.kt`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParentalGuideResult {
    pub nudity: Option<String>,
    pub violence: Option<String>,
    pub profanity: Option<String>,
    pub alcohol: Option<String>,
    pub frightening: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParentalWarning {
    pub label: String,
    pub severity: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParentalGuideLabels {
    pub nudity: String,
    pub violence: String,
    pub profanity: String,
    pub alcohol: String,
    pub frightening: String,
    pub severe: String,
    pub moderate: String,
    pub mild: String,
}

impl Default for ParentalGuideLabels {
    fn default() -> Self {
        Self {
            nudity: "Nudity".to_owned(),
            violence: "Violence".to_owned(),
            profanity: "Profanity".to_owned(),
            alcohol: "Alcohol & Drugs".to_owned(),
            frightening: "Frightening".to_owned(),
            severe: "Severe".to_owned(),
            moderate: "Moderate".to_owned(),
            mild: "Mild".to_owned(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
struct ParentsGuideResponse {
    #[serde(rename = "parentsGuide", default)]
    parents_guide: Vec<ParentsGuideCategory>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct ParentsGuideCategory {
    #[serde(default)]
    category: String,
    #[serde(rename = "severityBreakdowns")]
    severity_breakdowns: Option<Vec<SeverityBreakdown>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct SeverityBreakdown {
    #[serde(rename = "severityLevel", default)]
    severity_level: String,
    #[serde(rename = "voteCount", default)]
    vote_count: i32,
}

pub struct ParentalGuideClient {
    http: reqwest::Client,
    base_url: String,
    cache: Mutex<LruCache<String, Option<ParentalGuideResult>>>,
}

impl ParentalGuideClient {
    pub fn new() -> Result<Self, AppError> {
        let http = build_http_client(true, PARENTAL_GUIDE_TIMEOUT)?;
        Ok(Self::with_http_client(http, DEFAULT_PARENTAL_GUIDE_BASE_URL))
    }

    pub fn with_http_client(http: reqwest::Client, base_url: impl Into<String>) -> Self {
        let cap = NonZeroUsize::new(CACHE_CAPACITY).expect("non-zero cache capacity");
        Self {
            http,
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            cache: Mutex::new(LruCache::new(cap)),
        }
    }

    pub async fn get_parental_guide(
        &self,
        imdb_id: &str,
    ) -> Result<Option<ParentalGuideResult>, AppError> {
        let Some(normalized) = extract_parental_guide_imdb_id(imdb_id) else {
            return Ok(None);
        };
        if let Some(cached) = self
            .cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&normalized)
            .cloned()
        {
            return Ok(cached);
        }

        let url = format!("{}/titles/{normalized}/parentsGuide", self.base_url);
        let resp = self
            .http
            .get(&url)
            .timeout(PARENTAL_GUIDE_TIMEOUT)
            .header(ACCEPT, "application/json")
            .send()
            .await
            .map_err(|e| {
                AppError::Network(format!(
                    "parental guide request failed: {}",
                    redact_sensitive(&e.to_string())
                ))
            })?;

        let result = if !resp.status().is_success() {
            None
        } else {
            let body = read_bounded_text(resp, API_RESPONSE_MAX_BYTES).await?;
            if body.trim().is_empty() {
                None
            } else {
                let parsed: ParentsGuideResponse = serde_json::from_str(&body)?;
                if parsed.parents_guide.is_empty() {
                    None
                } else {
                    Some(map_categories(&parsed.parents_guide))
                }
            }
        };

        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .put(normalized, result.clone());
        Ok(result)
    }

    pub fn clear_cache(&self) {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}

pub fn extract_parental_guide_imdb_id(value: &str) -> Option<String> {
    IMDB_ID_RE
        .find(value)
        .map(|m| m.as_str().to_owned())
        .filter(|id| id.starts_with("tt"))
}

pub fn build_parental_warnings(
    guide: &ParentalGuideResult,
    labels: &ParentalGuideLabels,
) -> Vec<ParentalWarning> {
    let entries = [
        ("nudity", guide.nudity.as_deref()),
        ("violence", guide.violence.as_deref()),
        ("profanity", guide.profanity.as_deref()),
        ("alcohol", guide.alcohol.as_deref()),
        ("frightening", guide.frightening.as_deref()),
    ];
    let mut warnings: Vec<(&str, &str)> = entries
        .into_iter()
        .filter_map(|(cat, sev)| sev.map(|s| (cat, s)))
        .collect();
    warnings.sort_by_key(|(_, sev)| severity_rank(sev));
    warnings
        .into_iter()
        .take(5)
        .map(|(cat, sev)| ParentalWarning {
            label: match cat {
                "nudity" => &labels.nudity,
                "violence" => &labels.violence,
                "profanity" => &labels.profanity,
                "alcohol" => &labels.alcohol,
                "frightening" => &labels.frightening,
                _ => cat,
            }
            .to_owned(),
            severity: match sev.to_ascii_lowercase().as_str() {
                "severe" => &labels.severe,
                "moderate" => &labels.moderate,
                "mild" => &labels.mild,
                _ => sev,
            }
            .to_owned(),
        })
        .collect()
}

fn severity_rank(severity: &str) -> u8 {
    match severity.to_ascii_lowercase().as_str() {
        "severe" => 0,
        "moderate" => 1,
        "mild" => 2,
        _ => 3,
    }
}

fn map_categories(categories: &[ParentsGuideCategory]) -> ParentalGuideResult {
    let map: HashMap<String, &ParentsGuideCategory> = categories
        .iter()
        .map(|c| (c.category.to_ascii_uppercase(), c))
        .collect();
    ParentalGuideResult {
        nudity: resolve_severity(map.get("SEXUAL_CONTENT").copied()),
        violence: resolve_severity(map.get("VIOLENCE").copied()),
        profanity: resolve_severity(map.get("PROFANITY").copied()),
        alcohol: resolve_severity(map.get("ALCOHOL_DRUGS").copied()),
        frightening: resolve_severity(map.get("FRIGHTENING_INTENSE_SCENES").copied()),
    }
}

fn resolve_severity(category: Option<&ParentsGuideCategory>) -> Option<String> {
    let breakdowns = category?.severity_breakdowns.as_deref()?;
    let none_votes = breakdowns
        .iter()
        .find(|b| b.severity_level.eq_ignore_ascii_case("none"))
        .map_or(0, |b| b.vote_count);
    let dominant = breakdowns
        .iter()
        .filter(|b| !b.severity_level.eq_ignore_ascii_case("none"))
        .max_by_key(|b| b.vote_count)?;
    (dominant.vote_count > none_votes).then(|| dominant.severity_level.to_ascii_lowercase())
}
