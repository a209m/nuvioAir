use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::time::Duration;

use crate::servers::models::{
    ExternalIds, ServerError, ServerFailure, ServerIndexEntry, ServerTitleQuery,
};

pub const SERVER_LOOKUP_TIMEOUT: Duration = Duration::from_secs(6);
pub const SERVER_INDEX_TIMEOUT: Duration = Duration::from_secs(12);
pub const SERVER_INDEX_PAGE_SIZE: usize = 500;
pub const SERVER_MATCH_CACHE_TTL_MS: i64 = 10 * 60_000;
pub const SERVER_LOOKUP_CACHE_LIMIT: usize = 300;
pub const MAX_AIR_DATE_DRIFT_DAYS: i64 = 2;

/// In-memory external ID index across a media server library (conflicts rejected).
#[derive(Debug, Clone)]
pub struct LibraryIndex {
    ids_by_item: BTreeMap<String, ExternalIds>,
    items_by_key: BTreeMap<String, BTreeSet<String>>,
}

impl LibraryIndex {
    pub fn build(entries: &[ServerIndexEntry]) -> Self {
        let mut ids_by_item = BTreeMap::new();
        let mut items_by_key: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for entry in entries {
            ids_by_item.insert(entry.item_id.clone(), entry.ids.clone());
            for key in entry.ids.keys() {
                items_by_key
                    .entry(key)
                    .or_default()
                    .insert(entry.item_id.clone());
            }
        }
        Self {
            ids_by_item,
            items_by_key,
        }
    }

    pub fn lookup(&self, ids: &ExternalIds) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        for key in ids.keys() {
            if let Some(items) = self.items_by_key.get(&key) {
                for item_id in items {
                    if !seen.insert(item_id.clone()) {
                        continue;
                    }
                    let conflicts = self
                        .ids_by_item
                        .get(item_id)
                        .is_some_and(|existing| existing.conflicts_with(ids));
                    if !conflicts {
                        out.push(item_id.clone());
                    }
                }
            }
        }
        out
    }
}

/// Validates title lookup candidates: exact IMDB match OR release year within `±1`.
pub fn verified_title_matches(
    entries: &[ServerIndexEntry],
    query: &ServerTitleQuery,
) -> Vec<String> {
    let by_item: BTreeMap<&str, &ServerIndexEntry> =
        entries.iter().map(|e| (e.item_id.as_str(), e)).collect();
    LibraryIndex::build(entries)
        .lookup(&query.ids)
        .into_iter()
        .filter(|item_id| {
            let Some(entry) = by_item.get(item_id.as_str()) else {
                return false;
            };
            let imdb_match = query
                .ids
                .imdb
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .zip(
                    entry
                        .ids
                        .imdb
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty()),
                )
                .is_some_and(|(q, e)| q.eq_ignore_ascii_case(e));
            imdb_match
                || query.year.is_none()
                || entry.year.is_none()
                || query
                    .year
                    .zip(entry.year)
                    .is_some_and(|(a, b)| a.abs_diff(b) <= 1)
        })
        .collect()
}

/// Returns `true` if `catalog_date` and `server_date` (ISO `YYYY-MM-DD...`) are within `±2` days
/// (or if either date is absent/unparseable).
pub fn dates_compatible(catalog_date: Option<&str>, server_date: Option<&str>) -> bool {
    let (Some(a), Some(b)) = (
        catalog_date.and_then(parse_iso_epoch_day),
        server_date.and_then(parse_iso_epoch_day),
    ) else {
        return true;
    };
    (a - b).abs() <= MAX_AIR_DATE_DRIFT_DAYS
}

fn parse_iso_epoch_day(raw: &str) -> Option<i64> {
    let prefix = raw.trim().get(..10)?;
    let date = chrono::NaiveDate::parse_from_str(prefix, "%Y-%m-%d").ok()?;
    let epoch = chrono::NaiveDate::from_ymd_opt(1970, 1, 1)?;
    Some((date - epoch).num_days())
}

/// Executes single-title lookup (`6s` timeout) falling back to batch library index (`12s` timeout).
#[derive(Debug, Clone, Copy)]
pub struct ServerMatcher {
    pub lookup_timeout: Duration,
    pub index_timeout: Duration,
}

impl Default for ServerMatcher {
    fn default() -> Self {
        Self {
            lookup_timeout: SERVER_LOOKUP_TIMEOUT,
            index_timeout: SERVER_INDEX_TIMEOUT,
        }
    }
}

impl ServerMatcher {
    pub const fn new(lookup_timeout: Duration, index_timeout: Duration) -> Self {
        Self {
            lookup_timeout,
            index_timeout,
        }
    }

    /// Runs `single_lookup` within `6s`; if `None` or empty, runs `batch_index` within `12s`.
    pub async fn match_title<FL, FLFut, FB, FBFut>(
        &self,
        query: &ServerTitleQuery,
        single_lookup: FL,
        batch_index: FB,
    ) -> Result<Vec<String>, ServerError>
    where
        FL: FnOnce() -> FLFut,
        FLFut: Future<Output = Result<Option<Vec<ServerIndexEntry>>, ServerError>>,
        FB: FnOnce() -> FBFut,
        FBFut: Future<Output = Result<Vec<ServerIndexEntry>, ServerError>>,
    {
        let lookup_res = tokio::time::timeout(self.lookup_timeout, single_lookup())
            .await
            .map_err(|_| {
                ServerError::new(
                    ServerFailure::Incomplete,
                    format!("title lookup timed out after {:?}", self.lookup_timeout),
                )
            })??;
        if let Some(entries) = lookup_res {
            let matched = verified_title_matches(&entries, query);
            if !matched.is_empty() {
                return Ok(matched);
            }
        }
        let entries = tokio::time::timeout(self.index_timeout, batch_index())
            .await
            .map_err(|_| {
                ServerError::new(
                    ServerFailure::Incomplete,
                    format!("batch library index timed out after {:?}", self.index_timeout),
                )
            })??;
        Ok(verified_title_matches(&entries, query))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn batch_index_fallback_runs_verified_title_matches() {
        let query = ServerTitleQuery {
            ids: ExternalIds {
                tmdb: Some(42),
                imdb: Some("  ".to_owned()),
                ..ExternalIds::default()
            },
            name: None,
            year: Some(2024),
            original_name: None,
        };
        let entries = vec![
            ServerIndexEntry {
                item_id: "wrong-year".to_owned(),
                ids: ExternalIds {
                    tmdb: Some(42),
                    imdb: Some("".to_owned()),
                    ..ExternalIds::default()
                },
                year: Some(1999),
            },
            ServerIndexEntry {
                item_id: "right-year".to_owned(),
                ids: ExternalIds {
                    tmdb: Some(42),
                    ..ExternalIds::default()
                },
                year: Some(2025),
            },
        ];
        let matcher = ServerMatcher::default();
        let matched = matcher
            .match_title(&query, || async { Ok(None) }, || async { Ok(entries) })
            .await
            .expect("match_title");
        assert_eq!(matched, vec!["right-year"]);
    }

    #[test]
    fn verified_title_matches_requires_ci_imdb_and_avoids_year_overflow() {
        let query_imdb = ServerTitleQuery {
            ids: ExternalIds {
                imdb: Some(" TT1234567 ".to_owned()),
                ..ExternalIds::default()
            },
            name: None,
            year: Some(i32::MIN),
            original_name: None,
        };
        let entries = vec![
            ServerIndexEntry {
                item_id: "imdb-hit".to_owned(),
                ids: ExternalIds {
                    imdb: Some("tt1234567".to_owned()),
                    ..ExternalIds::default()
                },
                year: Some(i32::MAX),
            },
            ServerIndexEntry {
                item_id: "imdb-miss".to_owned(),
                ids: ExternalIds {
                    imdb: Some("tt9999999".to_owned()),
                    ..ExternalIds::default()
                },
                year: Some(i32::MAX),
            },
        ];
        assert_eq!(verified_title_matches(&entries, &query_imdb), vec!["imdb-hit"]);

        let query_tmdb = ServerTitleQuery {
            ids: ExternalIds {
                tmdb: Some(7),
                ..ExternalIds::default()
            },
            name: None,
            year: Some(i32::MIN),
            original_name: None,
        };
        let extreme = vec![ServerIndexEntry {
            item_id: "overflow-check".to_owned(),
            ids: ExternalIds {
                tmdb: Some(7),
                ..ExternalIds::default()
            },
            year: Some(i32::MAX),
        }];
        assert!(verified_title_matches(&extreme, &query_tmdb).is_empty());
    }
}
