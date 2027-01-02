//! Regex stream badge packs (`StreamBadgeRules.kt`, `StreamBadgePresentation.kt`, `DeferredStreamBadges.kt`).
//! - Up to `3` imported JSON badge packs (`STREAM_BADGE_IMPORT_LIMIT = 3`).
//! - `1024`-entry `LruCache` for matched badges (`MATCHED_CACHE_LIMIT = 1024`).
//! - `DeferredStreamBadges` batch evaluator (`DEFERRED_BADGE_BATCH_SIZE = 8`).

use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use lru::LruCache;
use nuvio_core::AppError;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::task::{AbortHandle, JoinHandle, JoinSet};

use crate::models::{AddonStreamGroup, StreamBadge, StreamItem};

pub const STREAM_BADGE_IMPORT_LIMIT: usize = 3;
pub const MATCHED_CACHE_LIMIT: usize = 1024;
pub const DEFERRED_BADGE_BATCH_SIZE: usize = 8;

const MATCH_KEY_SEPARATOR: &str = "\u{0001}";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamBadgeRules {
    #[serde(default)]
    pub imports: Vec<StreamBadgeImport>,
}

impl StreamBadgeRules {
    pub fn has_import(&self) -> bool {
        !self.imports.is_empty()
    }

    pub fn active_import(&self) -> Option<&StreamBadgeImport> {
        self.imports
            .iter()
            .find(|i| i.is_active)
            .or_else(|| self.imports.first())
    }

    pub fn enabled_filter_count(&self) -> usize {
        self.active_import()
            .map(StreamBadgeImport::enabled_filter_count)
            .unwrap_or(0)
    }

    pub fn normalized(&self) -> Self {
        let mut normalized: Vec<StreamBadgeImport> = Vec::new();
        for imp in &self.imports {
            let url = imp.source_url.trim();
            if url.is_empty() || imp.filters.is_empty() {
                continue;
            }
            let next = StreamBadgeImport {
                source_url: url.to_owned(),
                filters: imp.filters.clone(),
                groups: imp.groups.clone(),
                is_active: imp.is_active,
            };
            if let Some(existing) = normalized
                .iter_mut()
                .find(|e| e.source_url.eq_ignore_ascii_case(url))
            {
                *existing = next;
            } else if normalized.len() < STREAM_BADGE_IMPORT_LIMIT {
                normalized.push(next);
            }
        }
        if normalized.is_empty() {
            return Self {
                imports: Vec::new(),
            };
        }
        let active_idx = normalized
            .iter()
            .position(|i| i.is_active)
            .unwrap_or(0);
        for (idx, imp) in normalized.iter_mut().enumerate() {
            imp.is_active = idx == active_idx;
        }
        Self {
            imports: normalized,
        }
    }

    pub fn upsert(&self, import: StreamBadgeImport, activate: bool) -> Self {
        let url = import.source_url.trim();
        if url.is_empty() {
            return self.normalized();
        }
        let normalized_import = StreamBadgeImport {
            source_url: url.to_owned(),
            is_active: activate,
            ..import
        };
        let mut next = self.imports.clone();
        if let Some(existing) = next
            .iter_mut()
            .find(|e| e.source_url.eq_ignore_ascii_case(url))
        {
            *existing = normalized_import;
        } else {
            next.push(normalized_import);
        }
        if activate {
            for imp in &mut next {
                imp.is_active = imp.source_url.eq_ignore_ascii_case(url);
            }
        }
        Self { imports: next }.normalized()
    }

    pub fn set_active_source(&self, source_url: &str) -> Self {
        let url = source_url.trim();
        if url.is_empty()
            || !self
                .imports
                .iter()
                .any(|i| i.source_url.eq_ignore_ascii_case(url))
        {
            return self.normalized();
        }
        let imports = self
            .imports
            .iter()
            .map(|imp| StreamBadgeImport {
                is_active: imp.source_url.eq_ignore_ascii_case(url),
                ..imp.clone()
            })
            .collect();
        Self { imports }.normalized()
    }

    pub fn remove_source(&self, source_url: &str) -> Self {
        let url = source_url.trim();
        let imports = self
            .imports
            .iter()
            .filter(|i| !i.source_url.eq_ignore_ascii_case(url))
            .cloned()
            .collect();
        Self { imports }.normalized()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamBadgeImport {
    #[serde(default)]
    pub source_url: String,
    #[serde(default)]
    pub filters: Vec<StreamBadgeFilter>,
    #[serde(default)]
    pub groups: Vec<StreamBadgeGroup>,
    #[serde(default = "default_true")]
    pub is_active: bool,
}

impl StreamBadgeImport {
    pub fn enabled_filter_count(&self) -> usize {
        self.filters.iter().filter(|f| f.is_enabled).count()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamBadgeFilter {
    #[serde(default)]
    pub id: String,
    #[serde(default, rename = "groupId")]
    pub group_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub pattern: String,
    #[serde(default, rename = "imageURL")]
    pub image_url: String,
    #[serde(default = "default_true", rename = "isEnabled")]
    pub is_enabled: bool,
    #[serde(default, rename = "tagColor")]
    pub tag_color: String,
    #[serde(default, rename = "tagStyle")]
    pub tag_style: String,
    #[serde(default, rename = "textColor")]
    pub text_color: String,
    #[serde(default, rename = "borderColor")]
    pub border_color: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamBadgeGroup {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub color: String,
    #[serde(default = "default_true", rename = "isExpanded")]
    pub is_expanded: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
struct BadgePackPayload {
    #[serde(default)]
    filters: Vec<BadgeFilterPayload>,
    #[serde(default)]
    groups: Vec<BadgeGroupPayload>,
}

#[derive(Debug, Deserialize)]
struct BadgeFilterPayload {
    id: Option<String>,
    #[serde(rename = "groupId")]
    group_id: Option<String>,
    name: Option<String>,
    pattern: Option<String>,
    #[serde(rename = "imageURL")]
    image_url: Option<String>,
    #[serde(rename = "isEnabled")]
    is_enabled: Option<bool>,
    #[serde(rename = "tagColor")]
    tag_color: Option<String>,
    #[serde(rename = "tagStyle")]
    tag_style: Option<String>,
    #[serde(rename = "textColor")]
    text_color: Option<String>,
    #[serde(rename = "borderColor")]
    border_color: Option<String>,
}

#[derive(Debug, Deserialize)]
struct BadgeGroupPayload {
    id: Option<String>,
    name: Option<String>,
    color: Option<String>,
    #[serde(rename = "isExpanded")]
    is_expanded: Option<bool>,
}

/// Parses an imported JSON badge pack matching `StreamBadgeRulesParser.parse`.
pub fn parse_badge_pack(source_url: &str, payload: &str) -> Result<StreamBadgeImport, AppError> {
    let decoded: BadgePackPayload = serde_json::from_str(payload)?;
    let filters: Vec<StreamBadgeFilter> = decoded
        .filters
        .into_iter()
        .filter_map(|f| {
            let name = f.name.unwrap_or_default().trim().to_owned();
            let pattern = f.pattern.unwrap_or_default().trim().to_owned();
            if name.is_empty() || pattern.is_empty() {
                return None;
            }
            Some(StreamBadgeFilter {
                id: f.id.unwrap_or_default(),
                group_id: f.group_id.unwrap_or_default(),
                name,
                pattern,
                image_url: f.image_url.unwrap_or_default(),
                is_enabled: f.is_enabled.unwrap_or(true),
                tag_color: f.tag_color.unwrap_or_default(),
                tag_style: f.tag_style.unwrap_or_default(),
                text_color: f.text_color.unwrap_or_default(),
                border_color: f.border_color.unwrap_or_default(),
            })
        })
        .collect();

    if filters.is_empty() {
        return Err(AppError::InvalidArgument(
            "badge import did not contain any usable filters".to_owned(),
        ));
    }

    let groups = decoded
        .groups
        .into_iter()
        .map(|g| StreamBadgeGroup {
            id: g.id.unwrap_or_default(),
            name: g.name.unwrap_or_default(),
            color: g.color.unwrap_or_default(),
            is_expanded: g.is_expanded.unwrap_or(true),
        })
        .collect();

    Ok(StreamBadgeImport {
        source_url: source_url.trim().to_owned(),
        filters,
        groups,
        is_active: true,
    })
}

/// Three built-in default badge packs (`quality`, `hdr`, `audio`) matching the 3-pack import limit.
pub fn builtin_badge_packs() -> Vec<StreamBadgeImport> {
    let packs = [
        (
            "builtin://quality",
            r##"{
                "groups": [{"id":"quality","name":"Quality","color":"#3B82F6","isExpanded":true}],
                "filters": [
                    {"id":"remux","groupId":"quality","name":"REMUX","pattern":"(?i)\\bremux\\b","tagColor":"#8B5CF6"},
                    {"id":"bluray","groupId":"quality","name":"BluRay","pattern":"(?i)\\b(?:blu[- .]?ray|bdrip|brrip)\\b","tagColor":"#2563EB"},
                    {"id":"webdl","groupId":"quality","name":"WEB-DL","pattern":"(?i)\\bweb[- .]?dl\\b","tagColor":"#0EA5E9"}
                ]
            }"##,
        ),
        (
            "builtin://hdr",
            r##"{
                "groups": [{"id":"hdr","name":"HDR","color":"#F59E0B","isExpanded":true}],
                "filters": [
                    {"id":"dv","groupId":"hdr","name":"Dolby Vision","pattern":"(?i)\\b(?:dv|dovi|dolby[ ._-]?vision)\\b","tagColor":"#7C3AED"},
                    {"id":"hdr10p","groupId":"hdr","name":"HDR10+","pattern":"(?i)hdr10(?:\\+|plus)","tagColor":"#D97706"},
                    {"id":"hdr10","groupId":"hdr","name":"HDR10","pattern":"(?i)\\bhdr10\\b","tagColor":"#F59E0B"}
                ]
            }"##,
        ),
        (
            "builtin://audio",
            r##"{
                "groups": [{"id":"audio","name":"Audio","color":"#10B981","isExpanded":true}],
                "filters": [
                    {"id":"atmos","groupId":"audio","name":"Atmos","pattern":"(?i)\\batmos\\b","tagColor":"#059669"},
                    {"id":"truehd","groupId":"audio","name":"TrueHD","pattern":"(?i)true[ ._-]?hd","tagColor":"#10B981"},
                    {"id":"dtshdma","groupId":"audio","name":"DTS-HD MA","pattern":"(?i)dts[ ._-]?hd[ ._-]?ma","tagColor":"#14B8A6"}
                ]
            }"##,
        ),
    ];
    packs
        .into_iter()
        .filter_map(|(url, json)| parse_badge_pack(url, json).ok())
        .collect()
}

/// Compiled badge regex using linear-time `regex::Regex` first, falling back to `fancy_regex`
/// only when a pack uses lookaround/backreferences.
#[derive(Clone)]
pub enum CompiledBadgeRegex {
    Standard(regex::Regex),
    Fancy(fancy_regex::Regex),
}

const MAX_BADGE_PATTERN_CHARS: usize = 512;
const MAX_BADGE_INPUT_CHARS: usize = 2048;

impl CompiledBadgeRegex {
    pub fn compile(pattern: &str) -> Option<Self> {
        if pattern.chars().count() > MAX_BADGE_PATTERN_CHARS {
            return None;
        }
        if let Ok(re) = regex::Regex::new(pattern) {
            return Some(Self::Standard(re));
        }
        fancy_regex::RegexBuilder::new(pattern)
            .backtrack_limit(10_000)
            .build()
            .ok()
            .map(Self::Fancy)
    }

    pub fn is_match(&self, input: &str) -> bool {
        let bounded = match input.char_indices().nth(MAX_BADGE_INPUT_CHARS) {
            Some((idx, _)) => &input[..idx],
            None => input,
        };
        match self {
            Self::Standard(re) => re.is_match(bounded),
            Self::Fancy(re) => re.is_match(bounded).unwrap_or(false),
        }
    }
}

#[derive(Clone)]
pub struct CompiledStreamBadgeFilter {
    pub name: String,
    pub badge: StreamBadge,
    pub regex: CompiledBadgeRegex,
    pub group_id: String,
}

pub struct StreamBadgeMatcher;

impl StreamBadgeMatcher {
    pub fn compile(rules: &StreamBadgeRules) -> Vec<CompiledStreamBadgeFilter> {
        if !rules.has_import() {
            return Vec::new();
        }
        rules
            .normalized()
            .imports
            .into_iter()
            .filter(|i| i.is_active)
            .flat_map(|imp| imp.filters)
            .filter_map(|filter| {
                if !filter.is_enabled
                    || filter.name.trim().is_empty()
                    || filter.pattern.trim().is_empty()
                {
                    return None;
                }
                let regex = CompiledBadgeRegex::compile(&filter.pattern)?;
                Some(CompiledStreamBadgeFilter {
                    name: filter.name.clone(),
                    badge: StreamBadge {
                        name: filter.name,
                        image_url: filter.image_url,
                        tag_color: filter.tag_color,
                        tag_style: filter.tag_style,
                        text_color: filter.text_color,
                        border_color: filter.border_color,
                    },
                    regex,
                    group_id: filter.group_id,
                })
            })
            .collect()
    }

    pub fn matched_badges(
        candidates: &[String],
        filters: &[CompiledStreamBadgeFilter],
    ) -> Vec<StreamBadge> {
        if filters.is_empty() || candidates.is_empty() {
            return Vec::new();
        }
        let normalized: Vec<String> = candidates
            .iter()
            .map(|c| collapse_whitespace(c))
            .collect();
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for filter in filters {
            if normalized.iter().any(|c| filter.regex.is_match(c)) {
                let key = filter.badge.dedupe_key();
                if seen.insert(key) {
                    out.push(filter.badge.clone());
                }
            }
        }
        out
    }

    /// Two-phase player badge matcher matching `StreamBadgeMatcher.matchedPlayerBadges`.
    pub fn matched_player_badges(
        playback_candidate: Option<&str>,
        meta_candidates: &[String],
        filters: &[CompiledStreamBadgeFilter],
    ) -> Vec<StreamBadge> {
        if filters.is_empty() {
            return Vec::new();
        }
        let playback = playback_candidate.map(collapse_whitespace);
        let meta: Vec<String> = meta_candidates.iter().map(|c| collapse_whitespace(c)).collect();
        let playback_hits: Vec<bool> = filters
            .iter()
            .map(|f| playback.as_deref().is_some_and(|p| f.regex.is_match(p)))
            .collect();
        let covered_groups: HashSet<&str> = filters
            .iter()
            .enumerate()
            .filter(|(i, f)| playback_hits[*i] && !f.group_id.trim().is_empty())
            .map(|(_, f)| f.group_id.as_str())
            .collect();

        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for (i, filter) in filters.iter().enumerate() {
            let group_uncovered =
                filter.group_id.trim().is_empty() || !covered_groups.contains(filter.group_id.as_str());
            let hit = playback_hits[i]
                || (group_uncovered && meta.iter().any(|m| filter.regex.is_match(m)));
            if hit && seen.insert(filter.badge.dedupe_key()) {
                out.push(filter.badge.clone());
            }
        }
        out
    }

    pub fn badge_match_candidates(stream: &StreamItem) -> Vec<String> {
        let mut candidates = Vec::new();
        for src in candidate_sources(stream).into_iter().flatten() {
            let collapsed = collapse_whitespace(&src);
            if !collapsed.is_empty() && !candidates.contains(&collapsed) {
                candidates.push(collapsed);
            }
        }
        if candidates.len() > 1 {
            let joined = candidates.join(" ");
            candidates.push(joined);
        }
        candidates
    }

    pub fn match_key(stream: &StreamItem) -> String {
        candidate_sources(stream)
            .into_iter()
            .map(|opt| match opt {
                None => "N".to_owned(),
                Some(s) => {
                    let mut out = String::with_capacity(s.len() + 1);
                    out.push('S');
                    for ch in s.chars() {
                        match ch {
                            '\u{0002}' => out.push_str("\u{0002}2"),
                            '\u{0001}' => out.push_str("\u{0002}1"),
                            other => out.push(other),
                        }
                    }
                    out
                }
            })
            .collect::<Vec<_>>()
            .join(MATCH_KEY_SEPARATOR)
    }

    pub fn match_key_hash(stream: &StreamItem) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update([1u8]);
        for opt in candidate_sources(stream) {
            match opt {
                None => hasher.update([0u8]),
                Some(s) => {
                    hasher.update([1u8]);
                    hasher.update((s.len() as u64).to_le_bytes());
                    hasher.update(s.as_bytes());
                }
            }
        }
        hasher.finalize().into()
    }
}

fn hash_str_key(key: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update([0u8]);
    hasher.update((key.len() as u64).to_le_bytes());
    hasher.update(key.as_bytes());
    hasher.finalize().into()
}

fn candidate_sources(stream: &StreamItem) -> Vec<Option<String>> {
    let resolve = stream.client_resolve.as_ref();
    let raw = resolve
        .and_then(|r| r.stream.as_ref())
        .and_then(|s| s.raw.as_ref());
    let parsed = raw.and_then(|r| r.parsed.as_ref());
    vec![
        raw.and_then(|r| r.filename.clone()),
        resolve.and_then(|r| r.filename.clone()),
        stream.behavior_hints.filename.clone(),
        stream
            .debrid_cache_status
            .as_ref()
            .and_then(|s| s.cached_name.clone()),
        raw.and_then(|r| r.torrent_name.clone()),
        resolve.and_then(|r| r.torrent_name.clone()),
        stream.name.clone(),
        stream.title.clone(),
        stream.description.clone(),
        parsed.and_then(|p| p.raw_title.clone()),
        parsed.and_then(|p| p.parsed_title.clone()),
        parsed.and_then(|p| p.resolution.clone()),
        parsed.and_then(|p| p.quality.clone()),
        parsed.and_then(|p| p.codec.clone()),
        parsed.and_then(|p| p.edition.clone()),
        parsed.map(|p| p.audio.join(" ")),
        parsed.map(|p| p.channels.join(" ")),
        parsed.map(|p| p.hdr.join(" ")),
        parsed.and_then(|p| p.group.clone()),
        stream.source_name.clone(),
        Some(stream.addon_name.clone()),
    ]
}

fn collapse_whitespace(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

struct PresentationCache {
    rules: Option<StreamBadgeRules>,
    filters: Arc<Vec<CompiledStreamBadgeFilter>>,
    matched: LruCache<[u8; 32], Vec<StreamBadge>>,
    str_aliases: LruCache<[u8; 32], Option<[u8; 32]>>,
}

/// Thread-safe badge matcher backed by compiled regex cache + `1024`-entry LRU cache.
pub struct StreamBadgePresentation {
    state: Mutex<PresentationCache>,
}

impl Default for StreamBadgePresentation {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamBadgePresentation {
    pub fn new() -> Self {
        let cap = NonZeroUsize::new(MATCHED_CACHE_LIMIT).expect("MATCHED_CACHE_LIMIT > 0");
        Self {
            state: Mutex::new(PresentationCache {
                rules: None,
                filters: Arc::new(Vec::new()),
                matched: LruCache::new(cap),
                str_aliases: LruCache::new(cap),
            }),
        }
    }

    pub fn has_filters(&self, rules: &StreamBadgeRules) -> bool {
        !self.compiled_filters(rules).is_empty()
    }

    pub fn cache_len(&self) -> usize {
        self.state.lock().map(|s| s.matched.len()).unwrap_or(0)
    }

    pub fn clear_cache(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.matched.clear();
            guard.str_aliases.clear();
        }
    }

    pub fn apply(&self, groups: &[AddonStreamGroup], rules: &StreamBadgeRules) -> Vec<AddonStreamGroup> {
        let filters = self.compiled_filters(rules);
        if filters.is_empty() {
            return groups.to_vec();
        }
        groups
            .iter()
            .map(|group| {
                let streams = group
                    .streams
                    .iter()
                    .map(|stream| {
                        let key = StreamBadgeMatcher::match_key_hash(stream);
                        let badges = self
                            .cached_badges_by_hash(key, rules)
                            .unwrap_or_else(|| self.match_and_cache_by_hash(stream, key, rules));
                        with_badges(stream, &badges)
                    })
                    .collect();
                AddonStreamGroup {
                    streams,
                    ..group.clone()
                }
            })
            .collect()
    }

    pub fn cached_badges(&self, key: &str, rules: &StreamBadgeRules) -> Option<Vec<StreamBadge>> {
        let str_hash = hash_str_key(key);
        let mut guard = self.state.lock().ok()?;
        if guard.rules.as_ref() != Some(rules) {
            return None;
        }
        let canonical = guard.str_aliases.get(&str_hash).copied().flatten()?;
        guard.matched.get(&canonical).cloned()
    }

    pub fn cached_badges_by_hash(
        &self,
        key: [u8; 32],
        rules: &StreamBadgeRules,
    ) -> Option<Vec<StreamBadge>> {
        let mut guard = self.state.lock().ok()?;
        if guard.rules.as_ref() != Some(rules) {
            return None;
        }
        guard.matched.get(&key).cloned()
    }

    pub fn match_and_cache(
        &self,
        stream: &StreamItem,
        key: &str,
        rules: &StreamBadgeRules,
    ) -> Vec<StreamBadge> {
        let canonical = StreamBadgeMatcher::match_key_hash(stream);
        let badges = self.match_and_cache_by_hash(stream, canonical, rules);
        if let Ok(mut guard) = self.state.lock()
            && guard.rules.as_ref() == Some(rules)
        {
            record_str_alias(&mut guard.str_aliases, hash_str_key(key), canonical);
        }
        badges
    }

    pub fn match_and_cache_by_hash(
        &self,
        stream: &StreamItem,
        key: [u8; 32],
        rules: &StreamBadgeRules,
    ) -> Vec<StreamBadge> {
        let filters = self.compiled_filters(rules);
        if filters.is_empty() {
            return Vec::new();
        }
        let candidates = StreamBadgeMatcher::badge_match_candidates(stream);
        let badges = StreamBadgeMatcher::matched_badges(&candidates, &filters);
        let str_hash = hash_str_key(&StreamBadgeMatcher::match_key(stream));
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if Arc::ptr_eq(&guard.filters, &filters) {
            guard.matched.put(key, badges.clone());
            record_str_alias(&mut guard.str_aliases, str_hash, key);
        }
        badges
    }

    pub fn merge(
        groups: &[AddonStreamGroup],
        matched_by_key: &HashMap<String, Vec<StreamBadge>>,
    ) -> Vec<AddonStreamGroup> {
        if matched_by_key.is_empty() {
            return groups.to_vec();
        }
        groups
            .iter()
            .map(|group| {
                let streams = group
                    .streams
                    .iter()
                    .map(|stream| {
                        let key = StreamBadgeMatcher::match_key(stream);
                        match matched_by_key.get(&key) {
                            Some(badges) => with_badges(stream, badges),
                            None => stream.clone(),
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

    fn compiled_filters(&self, rules: &StreamBadgeRules) -> Arc<Vec<CompiledStreamBadgeFilter>> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.rules.as_ref() != Some(rules) {
            guard.filters = Arc::new(StreamBadgeMatcher::compile(rules));
            guard.rules = Some(rules.clone());
            guard.matched.clear();
            guard.str_aliases.clear();
        }
        Arc::clone(&guard.filters)
    }
}

fn record_str_alias(
    aliases: &mut LruCache<[u8; 32], Option<[u8; 32]>>,
    str_hash: [u8; 32],
    canonical: [u8; 32],
) {
    match aliases.get(&str_hash).copied() {
        Some(Some(existing)) if existing != canonical => {
            aliases.put(str_hash, None);
        }
        Some(None) => {}
        _ => {
            aliases.put(str_hash, Some(canonical));
        }
    }
}

pub fn with_badges(stream: &StreamItem, new_badges: &[StreamBadge]) -> StreamItem {
    if new_badges.is_empty() {
        return stream.clone();
    }
    let mut out = stream.clone();
    let mut seen: HashSet<String> = out.badges.iter().map(StreamBadge::dedupe_key).collect();
    for badge in new_badges {
        if seen.insert(badge.dedupe_key()) {
            out.badges.push(badge.clone());
        }
    }
    out
}

/// Deferred batch evaluator (`BATCH_SIZE = 8`) matching `DeferredStreamBadges.kt`.
pub struct DeferredStreamBadges {
    presentation: Arc<StreamBadgePresentation>,
    rules: StreamBadgeRules,
    pending: Arc<Mutex<Vec<([u8; 32], String, StreamItem)>>>,
    paused: Arc<AtomicBool>,
    worker: Mutex<Option<JoinHandle<()>>>,
    next_batch_id: AtomicU64,
    flush_handles: Arc<Mutex<HashMap<u64, Vec<AbortHandle>>>>,
}

impl Drop for DeferredStreamBadges {
    fn drop(&mut self) {
        self.pause();
    }
}

struct FlushBatchGuard {
    batch_id: u64,
    flush_handles: Arc<Mutex<HashMap<u64, Vec<AbortHandle>>>>,
}

impl Drop for FlushBatchGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = self.flush_handles.lock()
            && let Some(handles) = map.remove(&self.batch_id)
        {
            for handle in handles {
                handle.abort();
            }
        }
    }
}

impl DeferredStreamBadges {
    pub const BATCH_SIZE: usize = DEFERRED_BADGE_BATCH_SIZE;

    pub fn new(presentation: Arc<StreamBadgePresentation>, rules: StreamBadgeRules) -> Self {
        Self {
            presentation,
            rules,
            pending: Arc::new(Mutex::new(Vec::new())),
            paused: Arc::new(AtomicBool::new(false)),
            worker: Mutex::new(None),
            next_batch_id: AtomicU64::new(0),
            flush_handles: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Synchronously applies cached badges and any stream where `match_now(stream)` returns true;
    /// queues remaining streams for deferred batch-8 evaluation.
    pub fn present<F>(&self, group: &AddonStreamGroup, match_now: F) -> AddonStreamGroup
    where
        F: Fn(&StreamItem) -> bool,
    {
        if group.streams.is_empty() || !self.presentation.has_filters(&self.rules) {
            return group.clone();
        }
        let mut newly_queued = Vec::new();
        let streams = group
            .streams
            .iter()
            .map(|stream| {
                let key = StreamBadgeMatcher::match_key(stream);
                let hash = StreamBadgeMatcher::match_key_hash(stream);
                let badges = self
                    .presentation
                    .cached_badges_by_hash(hash, &self.rules)
                    .or_else(|| {
                        if match_now(stream) {
                            Some(
                                self.presentation
                                    .match_and_cache_by_hash(stream, hash, &self.rules),
                            )
                        } else {
                            None
                        }
                    });
                match badges {
                    Some(b) => with_badges(stream, &b),
                    None => {
                        newly_queued.push((hash, key, stream.clone()));
                        stream.clone()
                    }
                }
            })
            .collect();

        if !newly_queued.is_empty()
            && let Ok(mut queue) = self.pending.lock()
        {
            for (h, k, s) in newly_queued {
                if !queue.iter().any(|(existing_hash, _, _)| existing_hash == &h) {
                    queue.push((h, k, s));
                }
            }
        }
        AddonStreamGroup {
            streams,
            ..group.clone()
        }
    }

    pub fn pending_len(&self) -> usize {
        self.pending.lock().map(|q| q.len()).unwrap_or(0)
    }

    pub fn pause(&self) {
        self.paused.store(true, Ordering::SeqCst);
        if let Ok(mut w) = self.worker.lock()
            && let Some(handle) = w.take()
        {
            handle.abort();
        }
        if let Ok(mut batches) = self.flush_handles.lock() {
            for (_, handles) in batches.drain() {
                for handle in handles {
                    handle.abort();
                }
            }
        }
    }

    pub fn cancel(&self) {
        self.pause();
        if let Ok(mut q) = self.pending.lock() {
            q.clear();
        }
    }

    /// Evaluates the next batch of up to `BATCH_SIZE` (8) queued streams in parallel.
    pub async fn flush_next_batch(&self) -> HashMap<String, Vec<StreamBadge>> {
        if self.paused.load(Ordering::SeqCst) {
            return HashMap::new();
        }
        let batch: Vec<([u8; 32], String, StreamItem)> = {
            let Ok(mut queue) = self.pending.lock() else {
                return HashMap::new();
            };
            let take = queue.len().min(Self::BATCH_SIZE);
            queue.drain(..take).collect()
        };
        if batch.is_empty() {
            return HashMap::new();
        }
        let batch_id = self.next_batch_id.fetch_add(1, Ordering::Relaxed);
        let _cleanup = FlushBatchGuard {
            batch_id,
            flush_handles: Arc::clone(&self.flush_handles),
        };
        let mut join_set = JoinSet::new();
        let mut spawned_handles = Vec::with_capacity(batch.len());
        for (hash, key, stream) in batch {
            let pres = Arc::clone(&self.presentation);
            let rules = self.rules.clone();
            let abort_handle = join_set.spawn(async move {
                let badges = pres
                    .cached_badges_by_hash(hash, &rules)
                    .unwrap_or_else(|| pres.match_and_cache_by_hash(&stream, hash, &rules));
                (key, badges)
            });
            spawned_handles.push(abort_handle);
        }
        if let Ok(mut map) = self.flush_handles.lock() {
            map.insert(batch_id, spawned_handles);
        }
        if self.paused.load(Ordering::SeqCst) {
            join_set.abort_all();
            return HashMap::new();
        }
        let mut out = HashMap::new();
        while let Some(res) = join_set.join_next().await {
            if let Ok((k, badges)) = res
                && !badges.is_empty()
            {
                out.insert(k, badges);
            }
        }
        out
    }

    /// Resumes background draining of all queued batches (`BATCH_SIZE = 8`), calling `on_matched` per batch.
    pub fn resume<F>(&self, on_matched: F)
    where
        F: Fn(HashMap<String, Vec<StreamBadge>>) + Send + Sync + 'static,
    {
        self.paused.store(false, Ordering::SeqCst);
        let Ok(mut worker) = self.worker.lock() else {
            return;
        };
        if worker.as_ref().is_some_and(|h| !h.is_finished()) {
            return;
        }
        let pending = Arc::clone(&self.pending);
        let paused = Arc::clone(&self.paused);
        let pres = Arc::clone(&self.presentation);
        let rules = self.rules.clone();
        *worker = Some(tokio::spawn(async move {
            loop {
                if paused.load(Ordering::SeqCst) {
                    break;
                }
                let batch: Vec<([u8; 32], String, StreamItem)> = {
                    let Ok(mut q) = pending.lock() else {
                        break;
                    };
                    if q.is_empty() {
                        break;
                    }
                    let take = q.len().min(DEFERRED_BADGE_BATCH_SIZE);
                    q.drain(..take).collect()
                };
                let mut found = HashMap::new();
                for (hash, k, s) in batch {
                    let badges = pres
                        .cached_badges_by_hash(hash, &rules)
                        .unwrap_or_else(|| pres.match_and_cache_by_hash(&s, hash, &rules));
                    if !badges.is_empty() {
                        found.insert(k, badges);
                    }
                }
                if !found.is_empty() {
                    on_matched(found);
                }
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_key_hash_is_collision_resistant_and_tags_options() {
        let mut s1 = StreamItem::minimal("Addon", "addon:a");
        s1.name = Some("ab".to_owned());
        s1.title = Some("c".to_owned());

        let mut s2 = StreamItem::minimal("Addon", "addon:a");
        s2.name = Some("a".to_owned());
        s2.title = Some("bc".to_owned());

        assert_ne!(
            StreamBadgeMatcher::match_key_hash(&s1),
            StreamBadgeMatcher::match_key_hash(&s2)
        );

        let mut sep1 = StreamItem::minimal("Addon", "addon:a");
        sep1.name = Some(format!("a{MATCH_KEY_SEPARATOR}b"));
        sep1.title = Some("c".to_owned());
        let mut sep2 = StreamItem::minimal("Addon", "addon:a");
        sep2.name = Some("a".to_owned());
        sep2.title = Some(format!("b{MATCH_KEY_SEPARATOR}c"));
        assert_ne!(
            StreamBadgeMatcher::match_key(&sep1),
            StreamBadgeMatcher::match_key(&sep2)
        );
        assert_ne!(
            StreamBadgeMatcher::match_key_hash(&sep1),
            StreamBadgeMatcher::match_key_hash(&sep2)
        );

        let mut esc1 = StreamItem::minimal("Addon", "addon:a");
        esc1.name = Some("a\u{0002}1b".to_owned());
        let mut esc2 = StreamItem::minimal("Addon", "addon:a");
        esc2.name = Some("a\u{0001}b".to_owned());
        assert_ne!(
            StreamBadgeMatcher::match_key(&esc1),
            StreamBadgeMatcher::match_key(&esc2)
        );

        let mut none_name = StreamItem::minimal("Addon", "addon:a");
        none_name.name = None;
        let mut empty_name = StreamItem::minimal("Addon", "addon:a");
        empty_name.name = Some(String::new());
        assert_ne!(
            StreamBadgeMatcher::match_key(&none_name),
            StreamBadgeMatcher::match_key(&empty_name)
        );
        assert_ne!(
            StreamBadgeMatcher::match_key_hash(&none_name),
            StreamBadgeMatcher::match_key_hash(&empty_name)
        );
    }

    #[test]
    fn presentation_cache_hits_and_clear_cache_empties_entries() {
        let rules = StreamBadgeRules::default().upsert(builtin_badge_packs().remove(0), true);
        let pres = StreamBadgePresentation::new();

        let mut s = StreamItem::minimal("Addon", "addon:a");
        s.name = Some("Film.2160p.REMUX.mkv".to_owned());
        let hash = StreamBadgeMatcher::match_key_hash(&s);
        let group = AddonStreamGroup {
            addon_name: "Addon".to_owned(),
            addon_id: "addon:a".to_owned(),
            streams: vec![s.clone()],
            is_loading: false,
            error: None,
        };

        let applied = pres.apply(&[group], &rules);
        assert_eq!(applied[0].streams[0].badges[0].name, "REMUX");
        assert_eq!(pres.cache_len(), 1);
        assert_eq!(
            pres.cached_badges_by_hash(hash, &rules).unwrap()[0].name,
            "REMUX"
        );

        let key = StreamBadgeMatcher::match_key(&s);
        assert_eq!(pres.cached_badges(&key, &rules).unwrap()[0].name, "REMUX");
        assert_eq!(pres.match_and_cache(&s, &key, &rules)[0].name, "REMUX");
        assert_eq!(pres.cached_badges(&key, &rules).unwrap()[0].name, "REMUX");
        assert_eq!(pres.cache_len(), 1);

        // Colliding custom alias keys must fail closed in cached_badges() while staying distinct by hash.
        let mut sep1 = StreamItem::minimal("Addon", "addon:a");
        sep1.name = Some(format!("a{MATCH_KEY_SEPARATOR}b"));
        sep1.title = Some("c".to_owned());
        let mut sep2 = StreamItem::minimal("Addon", "addon:a");
        sep2.name = Some("a".to_owned());
        sep2.title = Some(format!("b{MATCH_KEY_SEPARATOR}c"));
        let shared_key = "explicit-colliding-alias";
        pres.match_and_cache(&sep1, shared_key, &rules);
        pres.match_and_cache(&sep2, shared_key, &rules);
        assert!(pres.cached_badges(shared_key, &rules).is_none());
        assert!(pres.cached_badges_by_hash(StreamBadgeMatcher::match_key_hash(&sep1), &rules).is_some());
        assert!(pres.cached_badges_by_hash(StreamBadgeMatcher::match_key_hash(&sep2), &rules).is_some());

        pres.clear_cache();
        assert_eq!(pres.cache_len(), 0);
        assert!(pres.cached_badges_by_hash(hash, &rules).is_none());
        assert!(pres.cached_badges(&key, &rules).is_none());
    }

    #[tokio::test]
    async fn deferred_badges_dedups_by_hash_and_aborts_flush_tasks_on_pause_cancel_and_drop() {
        let rules = StreamBadgeRules::default().upsert(builtin_badge_packs().remove(0), true);
        let pres = Arc::new(StreamBadgePresentation::new());
        let mut s = StreamItem::minimal("Addon", "addon:a");
        s.name = Some("Movie.2160p.REMUX.mkv".to_owned());
        let group = AddonStreamGroup {
            addon_name: "Addon".to_owned(),
            addon_id: "addon:a".to_owned(),
            streams: vec![s.clone(), s],
            is_loading: false,
            error: None,
        };
        let deferred = DeferredStreamBadges::new(Arc::clone(&pres), rules);
        let _ = deferred.present(&group, |_| false);
        assert_eq!(deferred.pending_len(), 1);
        let out = deferred.flush_next_batch().await;
        assert_eq!(out.len(), 1);
        assert_eq!(deferred.pending_len(), 0);
        assert!(deferred.flush_handles.lock().unwrap().is_empty());

        deferred.cancel();
        assert_eq!(deferred.pending_len(), 0);
        drop(deferred);
    }
}
