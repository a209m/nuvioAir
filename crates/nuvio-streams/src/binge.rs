//! Binge-group cache (`BingeGroupCacheRepository.kt`) and filename episode matcher
//! (`FilenameEpisodeMatcher.kt`).

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::LazyLock;

use fancy_regex::Regex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BingeGroupEntry {
    pub binge_group: String,
    pub filename: Option<String>,
    pub info_hash: Option<String>,
}

pub const MAX_BINGE_GROUP_ENTRIES: usize = 128;

#[derive(Debug, Default)]
struct BingeGroupCacheInner {
    seq: u64,
    map: HashMap<String, (BingeGroupEntry, u64)>,
}

/// In-memory binge-group cache keyed by content ID, storing group, filename, and infoHash.
#[derive(Debug, Default)]
pub struct BingeGroupCache {
    entries: Mutex<BingeGroupCacheInner>,
}

impl BingeGroupCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn save(
        &self,
        content_id: &str,
        binge_group: &str,
        filename: Option<&str>,
        info_hash: Option<&str>,
    ) {
        if let Ok(mut inner) = self.entries.lock() {
            let key = hashed_key("binge_group_", content_id);
            if !inner.map.contains_key(&key)
                && inner.map.len() >= MAX_BINGE_GROUP_ENTRIES
                && let Some(lru_key) = inner
                    .map
                    .iter()
                    .min_by_key(|(_, (_, seq))| *seq)
                    .map(|(k, _)| k.clone())
            {
                inner.map.remove(&lru_key);
            }
            inner.seq = inner.seq.wrapping_add(1);
            let seq = inner.seq;
            inner.map.insert(
                key,
                (
                    BingeGroupEntry {
                        binge_group: binge_group.to_owned(),
                        filename: filename.filter(|s| !s.trim().is_empty()).map(str::to_owned),
                        info_hash: info_hash.filter(|s| !s.trim().is_empty()).map(str::to_owned),
                    },
                    seq,
                ),
            );
        }
    }

    pub fn get_entry(&self, content_id: &str) -> Option<BingeGroupEntry> {
        let mut inner = self.entries.lock().ok()?;
        let key = hashed_key("binge_group_", content_id);
        let next_seq = inner.seq.wrapping_add(1);
        let cloned = {
            let (entry, seq) = inner.map.get_mut(&key)?;
            *seq = next_seq;
            entry.clone()
        };
        inner.seq = next_seq;
        Some(cloned)
    }

    pub fn get(&self, content_id: &str) -> Option<String> {
        self.get_entry(content_id).map(|e| e.binge_group)
    }

    pub fn get_filename(&self, content_id: &str) -> Option<String> {
        self.get_entry(content_id).and_then(|e| e.filename)
    }

    pub fn get_info_hash(&self, content_id: &str) -> Option<String> {
        self.get_entry(content_id).and_then(|e| e.info_hash)
    }

    pub fn remove(&self, content_id: &str) {
        if let Ok(mut inner) = self.entries.lock() {
            inner.map.remove(&hashed_key("binge_group_", content_id));
        }
    }
}

/// Java-compatible polynomial hash key matching `BingeGroupCacheRepository.kt`.
fn hashed_key(prefix: &str, content_id: &str) -> String {
    let mut hash: u64 = 0;
    for ch in content_id.encode_utf16() {
        hash = hash.wrapping_mul(31).wrapping_add(ch as u64);
    }
    format!("{prefix}{hash}")
}

static S_E_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(S)\s*(\d{1,3})\s*(E)\s*(\d{1,4})").unwrap());
static S_X_E_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?<!\d)(\d{1,2})([xX])(\d{1,4})").unwrap());
static EP_ONLY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(E[Pp]?)([.\s]?)(\d{1,4})\b").unwrap());
static ANIME_DASH_EP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"( - )(\d{2,4})(?:v\d+)?(?=\s|\[|\.|$)").unwrap());

/// Rewrites episode/season numbering inside release filenames (`S01E02`, `1x02`, `Ep02`, anime ` - 02`).
pub struct FilenameEpisodeMatcher;

impl FilenameEpisodeMatcher {
    pub fn build_next_filename(
        filename: &str,
        current_season: Option<i32>,
        current_episode: i32,
        next_season: Option<i32>,
        next_episode: i32,
    ) -> Option<String> {
        if filename.trim().is_empty() {
            return None;
        }
        if let Some(res) = replace_s_e(filename, current_season, current_episode, next_season, next_episode) {
            return Some(res);
        }
        if let Some(res) = replace_s_x_e(filename, current_season, current_episode, next_season, next_episode) {
            return Some(res);
        }
        if let Some(res) = replace_ep_only(filename, current_episode, next_episode) {
            return Some(res);
        }
        replace_anime_dash_ep(filename, current_episode, next_episode)
    }

    pub fn matches(candidate_filename: Option<&str>, expected_filename: Option<&str>) -> bool {
        match (candidate_filename, expected_filename) {
            (Some(c), Some(e)) if !c.trim().is_empty() && !e.trim().is_empty() => {
                c.eq_ignore_ascii_case(e)
            }
            _ => false,
        }
    }

    pub fn extract_season_episode(filename: &str) -> Option<(Option<i32>, i32)> {
        if filename.trim().is_empty() {
            return None;
        }
        if let Ok(Some(caps)) = S_E_RE.captures(filename) {
            let s = caps.get(2)?.as_str().parse::<i32>().ok()?;
            let e = caps.get(4)?.as_str().parse::<i32>().ok()?;
            return Some((Some(s), e));
        }
        if let Ok(Some(caps)) = S_X_E_RE.captures(filename) {
            let s = caps.get(1)?.as_str().parse::<i32>().ok()?;
            let e = caps.get(3)?.as_str().parse::<i32>().ok()?;
            return Some((Some(s), e));
        }
        if let Ok(Some(caps)) = EP_ONLY_RE.captures(filename) {
            let e = caps.get(3)?.as_str().parse::<i32>().ok()?;
            return Some((None, e));
        }
        if let Ok(Some(caps)) = ANIME_DASH_EP_RE.captures(filename) {
            let e = caps.get(2)?.as_str().parse::<i32>().ok()?;
            return Some((None, e));
        }
        None
    }
}

fn replace_s_e(
    filename: &str,
    current_season: Option<i32>,
    current_episode: i32,
    next_season: Option<i32>,
    next_episode: i32,
) -> Option<String> {
    let cur_s = current_season?;
    let caps = S_E_RE.captures(filename).ok()??;
    let m = caps.get(0)?;
    let s_str = caps.get(2)?.as_str();
    let e_str = caps.get(4)?.as_str();
    if s_str.parse::<i32>().ok() != Some(cur_s) || e_str.parse::<i32>().ok() != Some(current_episode) {
        return None;
    }
    let s_prefix = caps.get(1)?.as_str();
    let e_prefix = caps.get(3)?.as_str();
    let repl = format!(
        "{s_prefix}{:0s_width$}{e_prefix}{:0e_width$}",
        next_season.unwrap_or(cur_s),
        next_episode,
        s_width = s_str.len(),
        e_width = e_str.len(),
    );
    Some(format!("{}{repl}{}", &filename[..m.start()], &filename[m.end()..]))
}

fn replace_s_x_e(
    filename: &str,
    current_season: Option<i32>,
    current_episode: i32,
    next_season: Option<i32>,
    next_episode: i32,
) -> Option<String> {
    let cur_s = current_season?;
    let caps = S_X_E_RE.captures(filename).ok()??;
    let m = caps.get(0)?;
    let s_str = caps.get(1)?.as_str();
    let sep = caps.get(2)?.as_str();
    let e_str = caps.get(3)?.as_str();
    if s_str.parse::<i32>().ok() != Some(cur_s) || e_str.parse::<i32>().ok() != Some(current_episode) {
        return None;
    }
    let repl = format!(
        "{:0s_width$}{sep}{:0e_width$}",
        next_season.unwrap_or(cur_s),
        next_episode,
        s_width = s_str.len(),
        e_width = e_str.len(),
    );
    Some(format!("{}{repl}{}", &filename[..m.start()], &filename[m.end()..]))
}

fn replace_ep_only(filename: &str, current_episode: i32, next_episode: i32) -> Option<String> {
    let caps = EP_ONLY_RE.captures(filename).ok()??;
    let m = caps.get(0)?;
    let prefix = caps.get(1)?.as_str();
    let sep = caps.get(2)?.as_str();
    let e_str = caps.get(3)?.as_str();
    if e_str.parse::<i32>().ok() != Some(current_episode) {
        return None;
    }
    let repl = format!("{prefix}{sep}{:0e_width$}", next_episode, e_width = e_str.len());
    Some(format!("{}{repl}{}", &filename[..m.start()], &filename[m.end()..]))
}

fn replace_anime_dash_ep(filename: &str, current_episode: i32, next_episode: i32) -> Option<String> {
    let caps = ANIME_DASH_EP_RE.captures(filename).ok()??;
    let m = caps.get(0)?;
    let sep = caps.get(1)?.as_str();
    let e_str = caps.get(2)?.as_str();
    if e_str.parse::<i32>().ok() != Some(current_episode) {
        return None;
    }
    let version_suffix = &m.as_str()[sep.len() + e_str.len()..];
    let repl = format!("{sep}{:0e_width$}{version_suffix}", next_episode, e_width = e_str.len());
    Some(format!("{}{repl}{}", &filename[..m.start()], &filename[m.end()..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binge_group_cache_lru_keeps_hit_alive_past_cap() {
        let cache = BingeGroupCache::new();
        for i in 0..MAX_BINGE_GROUP_ENTRIES {
            cache.save(&format!("id-{i}"), &format!("grp-{i}"), None, None);
        }
        assert_eq!(cache.get("id-0").as_deref(), Some("grp-0"));
        cache.save("id-new", "grp-new", None, None);

        assert_eq!(
            cache.entries.lock().unwrap().map.len(),
            MAX_BINGE_GROUP_ENTRIES
        );
        assert_eq!(cache.get("id-0").as_deref(), Some("grp-0"));
        assert!(cache.get_entry("id-1").is_none());
        assert_eq!(cache.get("id-new").as_deref(), Some("grp-new"));
    }
}
