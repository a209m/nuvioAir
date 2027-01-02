//! `StreamAutoPlaySelector` preserving the `fancy-regex` negative-lookahead alternation quirk
//! from `StreamAutoPlaySelector.kt:142-159`, plus `order_addon_streams` and timeout policy.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::Duration;

use fancy_regex::RegexBuilder as FancyRegexBuilder;
use regex::Regex;

use crate::models::{AddonStreamGroup, StreamDebridCacheState, StreamItem};

pub const DEFAULT_AUTOPLAY_TIMEOUT_SECS: u32 = 3;
pub const MAX_BOUNDED_AUTOPLAY_TIMEOUT_SECS: u32 = 30;
pub const UNLIMITED_AUTOPLAY_HARD_FALLBACK_SECS: u32 = 60;
const MAX_REGEX_CANDIDATE_BYTES: usize = 1024;
const MAX_REGEX_BACKTRACK_LIMIT: usize = 10_000;

static NEG_LOOKAHEAD_GROUP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\(\?![^)]*?\(([^)]+)\)").unwrap());

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StreamAutoPlayMode {
    #[default]
    Manual,
    FirstStream,
    RegexMatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StreamAutoPlaySource {
    #[default]
    AllSources,
    InstalledAddonsOnly,
    EnabledPluginsOnly,
}

/// Auto-play timeout (`0` = instant, `1..=30` = bounded wait, `None` / `∞` = `60s` hard fallback).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoPlayTimeout {
    Seconds(u32),
    Unlimited,
}

impl Default for AutoPlayTimeout {
    fn default() -> Self {
        Self::Seconds(DEFAULT_AUTOPLAY_TIMEOUT_SECS)
    }
}

impl AutoPlayTimeout {
    pub fn effective_duration(self) -> Duration {
        match self {
            Self::Seconds(0) => Duration::ZERO,
            Self::Seconds(s) => Duration::from_secs(s.min(MAX_BOUNDED_AUTOPLAY_TIMEOUT_SECS) as u64),
            Self::Unlimited => Duration::from_secs(UNLIMITED_AUTOPLAY_HARD_FALLBACK_SECS as u64),
        }
    }
}

#[derive(Debug, Clone)]
pub struct AutoPlayRequest<'a> {
    pub mode: StreamAutoPlayMode,
    pub regex_pattern: &'a str,
    pub source: StreamAutoPlaySource,
    pub installed_addon_names: &'a HashSet<String>,
    pub selected_addons: &'a HashSet<String>,
    pub selected_plugins: &'a HashSet<String>,
    pub preferred_binge_group: Option<&'a str>,
    pub prefer_binge_group_in_selection: bool,
    pub binge_group_only: bool,
    pub debrid_enabled: bool,
    pub active_resolver_provider_id: Option<&'a str>,
    pub p2p_enabled: bool,
    pub usenet_supported: bool,
    pub timeout: AutoPlayTimeout,
    pub timeout_elapsed: bool,
}

#[derive(Debug, Clone, Default)]
pub struct StreamAutoPlayEvaluation {
    pub stream: Option<StreamItem>,
    pub ready_streams: Vec<StreamItem>,
    pub has_pending_debrid_candidate: bool,
    pub used_timeout_fallback: bool,
}

pub struct StreamAutoPlaySelector;

impl StreamAutoPlaySelector {
    /// Orders addon groups:
    /// 1. Preferred server groups (`preferred_group_ids`)
    /// 2. Direct-debrid groups (`addon_id.starts_with("debrid:")` or containing direct-debrid streams)
    /// 3. Installed addons ordered by `installed_order`
    /// 4. Remaining plugin groups
    pub fn order_addon_streams(
        groups: &[AddonStreamGroup],
        installed_order: &[String],
        preferred_group_ids: &HashSet<String>,
    ) -> Vec<AddonStreamGroup> {
        if groups.is_empty() {
            return Vec::new();
        }
        if !preferred_group_ids.is_empty() {
            let (mut preferred, rest): (Vec<_>, Vec<_>) = groups
                .iter()
                .cloned()
                .partition(|g| preferred_group_ids.contains(&g.addon_id));
            preferred.extend(Self::order_addon_streams(&rest, installed_order, &HashSet::new()));
            return preferred;
        }

        let mut rank_by_name: HashMap<&str, usize> = HashMap::with_capacity(installed_order.len());
        for (idx, name) in installed_order.iter().enumerate() {
            rank_by_name.entry(name.as_str()).or_insert(idx);
        }

        let (mut direct_debrid, remaining): (Vec<_>, Vec<_>) =
            groups.iter().cloned().partition(|g| {
                g.addon_id.starts_with("debrid:")
                    || g.streams
                        .iter()
                        .any(|s| s.is_addon_debrid_candidate() && s.is_direct_debrid_stream())
            });

        if installed_order.is_empty() {
            direct_debrid.extend(remaining);
            return direct_debrid;
        }

        let (mut addons, plugins): (Vec<_>, Vec<_>) = remaining
            .into_iter()
            .partition(|g| rank_by_name.contains_key(g.addon_name.as_str()));
        addons.sort_by_key(|g| rank_by_name[g.addon_name.as_str()]);

        direct_debrid.extend(addons);
        direct_debrid.extend(plugins);
        direct_debrid
    }

    pub fn select(streams: &[StreamItem], req: &AutoPlayRequest<'_>) -> Option<StreamItem> {
        Self::evaluate(streams, req).stream
    }

    pub fn evaluate(streams: &[StreamItem], req: &AutoPlayRequest<'_>) -> StreamAutoPlayEvaluation {
        if streams.is_empty() {
            return StreamAutoPlayEvaluation::default();
        }

        let scoped: Vec<&StreamItem> = match req.source {
            StreamAutoPlaySource::AllSources => streams.iter().collect(),
            StreamAutoPlaySource::InstalledAddonsOnly => streams
                .iter()
                .filter(|s| s.server_target.is_some() || req.installed_addon_names.contains(&s.addon_name))
                .collect(),
            StreamAutoPlaySource::EnabledPluginsOnly => streams
                .iter()
                .filter(|s| !req.installed_addon_names.contains(&s.addon_name))
                .collect(),
        };

        let candidates: Vec<&StreamItem> = scoped
            .into_iter()
            .filter(|s| {
                if s.server_target.is_some() {
                    return true;
                }
                if req.installed_addon_names.contains(&s.addon_name) {
                    req.selected_addons.is_empty() || req.selected_addons.contains(&s.addon_name)
                } else {
                    req.selected_plugins.is_empty() || req.selected_plugins.contains(&s.addon_name)
                }
            })
            .collect();

        if candidates.is_empty() {
            return StreamAutoPlayEvaluation::default();
        }
        if req.mode == StreamAutoPlayMode::Manual && !req.binge_group_only {
            return StreamAutoPlayEvaluation::default();
        }

        let target_binge = req.preferred_binge_group.map(str::trim).unwrap_or("");
        let binge_candidates: Vec<&StreamItem> =
            if req.prefer_binge_group_in_selection && !target_binge.is_empty() {
                candidates
                    .iter()
                    .copied()
                    .filter(|s| s.behavior_hints.binge_group.as_deref() == Some(target_binge))
                    .collect()
            } else {
                Vec::new()
            };

        let preferred_ready = binge_candidates
            .iter()
            .copied()
            .find(|s| is_auto_playable(s, req));

        if req.binge_group_only {
            if let Some(sel) = preferred_ready {
                return StreamAutoPlayEvaluation {
                    stream: Some(sel.clone()),
                    ready_streams: vec![sel.clone()],
                    has_pending_debrid_candidate: false,
                    used_timeout_fallback: false,
                };
            }
            if req.timeout_elapsed {
                let fallback = candidates
                    .iter()
                    .copied()
                    .find(|s| is_auto_playable(s, req));
                return StreamAutoPlayEvaluation {
                    stream: fallback.cloned(),
                    ready_streams: fallback.cloned().into_iter().collect(),
                    has_pending_debrid_candidate: false,
                    used_timeout_fallback: fallback.is_some(),
                };
            }
            return StreamAutoPlayEvaluation {
                stream: None,
                ready_streams: Vec::new(),
                has_pending_debrid_candidate: binge_candidates
                    .iter()
                    .any(|s| is_pending_debrid(s, req)),
                used_timeout_fallback: false,
            };
        }

        let matching: Vec<&StreamItem> = match req.mode {
            StreamAutoPlayMode::Manual => Vec::new(),
            StreamAutoPlayMode::FirstStream => candidates.clone(),
            StreamAutoPlayMode::RegexMatch => {
                let pattern = req.regex_pattern.trim();
                let Ok(user_regex) = FancyRegexBuilder::new(&format!("(?i){pattern}"))
                    .backtrack_limit(MAX_REGEX_BACKTRACK_LIMIT)
                    .build()
                else {
                    return StreamAutoPlayEvaluation::default();
                };
                let exclude_regex = build_negative_lookahead_exclusion_regex(pattern);

                candidates
                    .iter()
                    .copied()
                    .filter(|stream| {
                        let searchable_raw = format!(
                            "{} {} {} {} {}",
                            stream.addon_name,
                            stream.name.as_deref().unwrap_or(""),
                            stream.stream_label(),
                            stream.description.as_deref().unwrap_or(""),
                            stream.playable_direct_url().unwrap_or(""),
                        );
                        let searchable = truncate_utf8_bytes(&searchable_raw, MAX_REGEX_CANDIDATE_BYTES);
                        if !user_regex.is_match(searchable).unwrap_or(false) {
                            return false;
                        }
                        if let Some(ref excl) = exclude_regex
                            && excl.is_match(searchable)
                        {
                            return false;
                        }
                        true
                    })
                    .collect()
            }
        };

        if matching.is_empty() && preferred_ready.is_none() {
            if req.timeout_elapsed {
                let fallback: Vec<StreamItem> = candidates
                    .iter()
                    .copied()
                    .filter(|s| is_auto_playable(s, req))
                    .cloned()
                    .collect();
                let selected = fallback.first().cloned();
                return StreamAutoPlayEvaluation {
                    stream: selected.clone(),
                    ready_streams: fallback,
                    has_pending_debrid_candidate: false,
                    used_timeout_fallback: selected.is_some(),
                };
            }
            return StreamAutoPlayEvaluation::default();
        }

        let mut ready_streams = Vec::new();
        if let Some(pref) = preferred_ready {
            ready_streams.push(pref.clone());
        }
        for s in &matching {
            if is_auto_playable(s, req) && Some(*s) != preferred_ready {
                ready_streams.push((*s).clone());
            }
        }

        if let Some(selected) = ready_streams.first().cloned() {
            return StreamAutoPlayEvaluation {
                stream: Some(selected),
                ready_streams,
                has_pending_debrid_candidate: false,
                used_timeout_fallback: false,
            };
        }

        StreamAutoPlayEvaluation {
            stream: None,
            ready_streams,
            has_pending_debrid_candidate: matching.iter().any(|s| is_pending_debrid(s, req)),
            used_timeout_fallback: false,
        }
    }
}

/// Preserves the exact quirk from `StreamAutoPlaySelector.kt:146-158`:
/// extracts alternation words inside `(?![^)]*?\(([^)]+)\)` negative lookahead groups
/// and additionally applies them as case-insensitive `\b(word1|word2)\b` exclusion regexes.
pub fn build_negative_lookahead_exclusion_regex(pattern: &str) -> Option<Regex> {
    let mut words = Vec::new();
    for caps in NEG_LOOKAHEAD_GROUP_RE.captures_iter(pattern) {
        if let Some(group) = caps.get(1) {
            for part in group.as_str().split('|') {
                let trimmed = part.trim();
                if !trimmed.is_empty() {
                    words.push(regex::escape(trimmed));
                }
            }
        }
    }
    if words.is_empty() {
        return None;
    }
    Regex::new(&format!(r"(?i)\b({})\b", words.join("|"))).ok()
}

fn is_auto_playable(stream: &StreamItem, req: &AutoPlayRequest<'_>) -> bool {
    if stream.playable_direct_url().is_some() || stream.server_target.is_some() {
        return true;
    }
    if stream.is_usenet() && req.usenet_supported {
        return true;
    }
    if req.p2p_enabled
        && stream.needs_local_debrid_resolve()
        && stream.p2p_info_hash().is_some()
        && !is_pending_debrid(stream, req)
    {
        return true;
    }
    if req.debrid_enabled
        && stream.is_addon_debrid_candidate()
        && is_ready_debrid(stream, req.active_resolver_provider_id)
    {
        return true;
    }
    if stream.should_open_externally()
        && stream.external_open_url().is_some_and(|u| {
            u.as_bytes()
                .get(..8)
                .is_some_and(|b| b.eq_ignore_ascii_case(b"nuvio://"))
        })
    {
        return true;
    }
    false
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn is_ready_debrid(stream: &StreamItem, active_resolver: Option<&str>) -> bool {
    if stream.is_direct_debrid_stream() {
        let svc = stream.client_resolve.as_ref().and_then(|r| r.service.as_deref());
        matches_resolver(svc, active_resolver)
    } else if stream.is_cached_debrid_torrent_stream() {
        let pid = stream
            .debrid_cache_status
            .as_ref()
            .map(|s| s.provider_id.as_str());
        matches_resolver(pid, active_resolver)
    } else {
        false
    }
}

fn is_pending_debrid(stream: &StreamItem, req: &AutoPlayRequest<'_>) -> bool {
    if !req.debrid_enabled || !stream.is_installed_addon_stream() || !stream.needs_local_debrid_resolve()
    {
        return false;
    }
    let pid = stream
        .debrid_cache_status
        .as_ref()
        .map(|s| s.provider_id.as_str());
    if !matches_resolver(pid, req.active_resolver_provider_id) {
        return false;
    }
    matches!(
        stream.debrid_cache_status.as_ref().map(|s| s.state),
        None | Some(StreamDebridCacheState::Checking)
    )
}

fn matches_resolver(stream_provider: Option<&str>, active_resolver: Option<&str>) -> bool {
    let active = active_resolver.map(str::trim).unwrap_or("");
    if active.is_empty() {
        return true;
    }
    match stream_provider {
        None => true,
        Some(p) => p.eq_ignore_ascii_case(active),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autoplay_timeout_effective_duration_handles_zero_bounded_default_and_unlimited() {
        assert_eq!(AutoPlayTimeout::Seconds(0).effective_duration(), Duration::ZERO);
        assert_eq!(AutoPlayTimeout::Seconds(1).effective_duration(), Duration::from_secs(1));
        assert_eq!(AutoPlayTimeout::Seconds(30).effective_duration(), Duration::from_secs(30));
        assert_eq!(AutoPlayTimeout::Seconds(99).effective_duration(), Duration::from_secs(30));
        assert_eq!(
            AutoPlayTimeout::default().effective_duration(),
            Duration::from_secs(DEFAULT_AUTOPLAY_TIMEOUT_SECS as u64)
        );
        assert_eq!(
            AutoPlayTimeout::Unlimited.effective_duration(),
            Duration::from_secs(UNLIMITED_AUTOPLAY_HARD_FALLBACK_SECS as u64)
        );
    }
}
