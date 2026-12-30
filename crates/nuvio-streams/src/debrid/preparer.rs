//! `DirectDebridStreamPreparer` with sliding-window rate budget (`6/min`, `30/hr`)
//! and candidate prioritization matching `DirectDebridStreamPreparer.kt`.

use std::collections::{HashSet, VecDeque};
use std::sync::Mutex;

use crate::autoplay::{AutoPlayRequest, StreamAutoPlayMode, StreamAutoPlaySelector};
use crate::models::{AddonStreamGroup, StreamItem, now_unix_ms};

pub const MAX_BACKGROUND_PREPARES_PER_MINUTE: usize = 6;
pub const MAX_BACKGROUND_PREPARES_PER_HOUR: usize = 30;
pub const BACKGROUND_PREPARES_PER_MINUTE_WINDOW_MS: i64 = 60 * 1_000;
pub const BACKGROUND_PREPARES_PER_HOUR_WINDOW_MS: i64 = 60 * 60 * 1_000;

/// Sliding-window rate budget (`6/min`, `30/hr`) for background debrid link preparation.
#[derive(Debug, Default)]
pub struct PrepareBudget {
    windows: Mutex<(VecDeque<i64>, VecDeque<i64>)>,
}

impl PrepareBudget {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn try_consume(&self) -> bool {
        self.try_consume_at(now_unix_ms())
    }

    pub fn try_consume_at(&self, now_ms: i64) -> bool {
        let Ok(mut guard) = self.windows.lock() else {
            return false;
        };
        let (minute, hour) = &mut *guard;
        prune_older_than(minute, now_ms.saturating_sub(BACKGROUND_PREPARES_PER_MINUTE_WINDOW_MS));
        prune_older_than(hour, now_ms.saturating_sub(BACKGROUND_PREPARES_PER_HOUR_WINDOW_MS));
        if minute.len() >= MAX_BACKGROUND_PREPARES_PER_MINUTE
            || hour.len() >= MAX_BACKGROUND_PREPARES_PER_HOUR
        {
            return false;
        }
        minute.push_back(now_ms);
        hour.push_back(now_ms);
        true
    }
}

fn prune_older_than(queue: &mut VecDeque<i64>, cutoff_ms: i64) {
    while let Some(&front) = queue.front() {
        if front < cutoff_ms {
            queue.pop_front();
        } else {
            break;
        }
    }
}

pub struct DirectDebridStreamPreparer {
    budget: PrepareBudget,
}

impl Default for DirectDebridStreamPreparer {
    fn default() -> Self {
        Self::new()
    }
}

impl DirectDebridStreamPreparer {
    pub fn new() -> Self {
        Self {
            budget: PrepareBudget::new(),
        }
    }

    pub fn budget(&self) -> &PrepareBudget {
        &self.budget
    }

    pub fn try_consume_budget_at(&self, now_ms: i64) -> bool {
        self.budget.try_consume_at(now_ms)
    }

    /// Prioritizes up to `limit` un-resolved debrid candidates:
    /// (1) auto-play winner, (2) regex-matching streams, (3) remaining candidates.
    pub fn prioritize_candidates(
        streams: &[StreamItem],
        limit: usize,
        req: &AutoPlayRequest<'_>,
    ) -> Vec<StreamItem> {
        if limit == 0 {
            return Vec::new();
        }
        let mut seen = HashSet::new();
        let candidates: Vec<StreamItem> = streams
            .iter()
            .filter(|s| {
                s.playable_direct_url().is_none()
                    && s.is_addon_debrid_candidate()
                    && (s.is_direct_debrid_stream() || s.is_cached_debrid_torrent_stream())
            })
            .filter(|s| seen.insert(preparation_key(s)))
            .cloned()
            .collect();
        if candidates.is_empty() {
            return Vec::new();
        }

        let mut prioritized = Vec::new();
        let mut chosen_keys = HashSet::new();

        if let Some(winner) = StreamAutoPlaySelector::select(streams, req)
            && winner.is_addon_debrid_candidate()
            && (winner.is_direct_debrid_stream() || winner.is_cached_debrid_torrent_stream())
        {
            let key = preparation_key(&winner);
            if let Some(found) = candidates.iter().find(|c| preparation_key(c) == key) {
                chosen_keys.insert(key);
                prioritized.push(found.clone());
            }
        }

        let raw_pat = req.regex_pattern.trim();
        if req.mode == StreamAutoPlayMode::RegexMatch
            && !raw_pat.is_empty()
            && raw_pat.chars().count() <= 512
            && let Ok(re) = fancy_regex::RegexBuilder::new(&format!("(?i){raw_pat}"))
                .backtrack_limit(10_000)
                .build()
        {
            for c in &candidates {
                let key = preparation_key(c);
                if chosen_keys.contains(&key) {
                    continue;
                }
                let text = format!(
                    "{} {} {} {} {}",
                    c.addon_name,
                    c.name.as_deref().unwrap_or(""),
                    c.title.as_deref().unwrap_or(""),
                    c.description.as_deref().unwrap_or(""),
                    c.playable_direct_url().unwrap_or(""),
                );
                let bounded = match text.char_indices().nth(2048) {
                    Some((idx, _)) => &text[..idx],
                    None => &text,
                };
                if re.is_match(bounded).unwrap_or(false) {
                    chosen_keys.insert(key);
                    prioritized.push(c.clone());
                }
            }
        }

        for c in candidates {
            let key = preparation_key(&c);
            if chosen_keys.insert(key) {
                prioritized.push(c);
            }
        }
        prioritized.truncate(limit);
        prioritized
    }

    pub fn replace_prepared_stream(
        groups: &[AddonStreamGroup],
        original: &StreamItem,
        prepared: &StreamItem,
    ) -> Vec<AddonStreamGroup> {
        let target_key = preparation_key(original);
        groups
            .iter()
            .map(|group| {
                let streams = group
                    .streams
                    .iter()
                    .map(|stream| {
                        if preparation_key(stream) == target_key {
                            StreamItem {
                                addon_name: stream.addon_name.clone(),
                                addon_id: stream.addon_id.clone(),
                                source_name: stream.source_name.clone(),
                                ..prepared.clone()
                            }
                        } else {
                            stream.clone()
                        }
                    })
                    .collect();
                AddonStreamGroup {
                    streams,
                    ..group.clone()
                }
            })
            .collect()
    }
}

pub fn preparation_key(stream: &StreamItem) -> String {
    if let Some(resolve) = &stream.client_resolve {
        return [
            resolve.service.as_deref().unwrap_or("").to_ascii_lowercase(),
            resolve.info_hash.as_deref().unwrap_or("").to_ascii_lowercase(),
            resolve.file_idx.map(|i| i.to_string()).unwrap_or_default(),
            resolve.filename.as_deref().unwrap_or("").to_ascii_lowercase(),
            resolve.torrent_name.as_deref().unwrap_or("").to_ascii_lowercase(),
            resolve.magnet_uri.as_deref().unwrap_or("").to_ascii_lowercase(),
        ]
        .join("|");
    }
    [
        stream.addon_id.to_ascii_lowercase(),
        stream.info_hash.as_deref().unwrap_or("").to_ascii_lowercase(),
        stream.file_idx.map(|i| i.to_string()).unwrap_or_default(),
        stream
            .behavior_hints
            .filename
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase(),
        stream.playable_direct_url().unwrap_or("").to_ascii_lowercase(),
        stream.name.as_deref().unwrap_or("").to_ascii_lowercase(),
        stream.title.as_deref().unwrap_or("").to_ascii_lowercase(),
    ]
    .join("|")
}
