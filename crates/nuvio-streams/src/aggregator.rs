//! Stream aggregator orchestrating embedded-streams short-circuit, `srv1:*` bypass,
//! parallel addon + `PluginStreamProvider` dispatch, session caching, and `order_addon_streams`.

use std::collections::HashSet;
use std::sync::Arc;

use crate::addons::client::AddonClient;
use crate::addons::manifest::ManagedAddon;
use crate::autoplay::StreamAutoPlaySelector;
use crate::models::{AddonStreamGroup, PluginStreamProvider, StreamItem};
use crate::sessions::{StreamSearchKey, StreamSearchSessions};

/// Inputs describing one stream search across addons, plugins, and optional embedded streams.
pub struct StreamAggregationRequest {
    pub profile_index: i64,
    pub media_type: String,
    pub video_id: String,
    pub tmdb_id: Option<String>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub addons: Vec<ManagedAddon>,
    pub plugins: Vec<Arc<dyn PluginStreamProvider>>,
    /// If non-empty, short-circuits ALL network/plugin sources (`StreamsRepository.kt:153-173`).
    pub embedded_streams: Vec<StreamItem>,
    pub preferred_group_ids: HashSet<String>,
    pub force_refresh: bool,
    pub debrid_config_fingerprint: String,
}

impl StreamAggregationRequest {
    pub fn source_key(&self) -> String {
        let mut parts = Vec::new();
        for addon in &self.addons {
            if addon.is_active() {
                parts.push(format!("addon:{}", addon.manifest_url));
            }
        }
        for plugin in &self.plugins {
            parts.push(format!("plugin:{}", plugin.provider_id()));
        }
        parts.push(format!(
            "media:{}:{}:{:?}:{:?}",
            self.media_type, self.video_id, self.season, self.episode
        ));
        parts.push(format!("debrid:{}", self.debrid_config_fingerprint));
        parts.join("|")
    }
}

pub struct StreamAggregator {
    client: AddonClient,
    sessions: Arc<StreamSearchSessions>,
}

impl StreamAggregator {
    pub fn new(client: AddonClient, sessions: Arc<StreamSearchSessions>) -> Self {
        Self { client, sessions }
    }

    pub fn sessions(&self) -> &Arc<StreamSearchSessions> {
        &self.sessions
    }

    /// Aggregates stream groups for `req`:
    /// 1. Embedded streams short-circuit all network/plugin calls.
    /// 2. `srv1:*` media-server IDs skip addons and plugins completely.
    /// 3. Checks `StreamSearchSessions` (12-LRU / 15m TTL) unless `force_refresh`.
    /// 4. Dispatches addons + `PluginStreamProvider`s in parallel.
    /// 5. Orders groups via `StreamAutoPlaySelector::order_addon_streams`.
    pub async fn search(&self, req: StreamAggregationRequest) -> Vec<AddonStreamGroup> {
        if !req.embedded_streams.is_empty() {
            return vec![AddonStreamGroup {
                addon_name: "Embedded".to_owned(),
                addon_id: "embedded:meta".to_owned(),
                streams: req.embedded_streams,
                is_loading: false,
                error: None,
            }];
        }

        if req.video_id.trim().starts_with("srv1:") {
            return Vec::new();
        }

        let key = StreamSearchKey {
            profile_index: req.profile_index,
            source_key: req.source_key(),
        };
        if !req.force_refresh
            && let Some(cached) = self.sessions.get(&key)
        {
            return cached;
        }

        let installed_order: Vec<String> = req
            .addons
            .iter()
            .filter(|a| a.is_active())
            .map(|a| a.display_title().to_owned())
            .collect();

        let mut addon_handles = Vec::new();
        for addon in req.addons.iter().filter(|a| a.is_active()) {
            let Some(manifest) = addon.manifest.clone() else {
                continue;
            };
            if !manifest.supports_resource("stream", &req.media_type, &req.video_id) {
                continue;
            }
            let client = self.client.clone();
            let addon_name = addon.display_title().to_owned();
            let addon_id = format!("addon:{}", manifest.id);
            let media_type = req.media_type.clone();
            let video_id = req.video_id.clone();
            let force = req.force_refresh;
            addon_handles.push(tokio::spawn(async move {
                match client
                    .fetch_streams(&manifest, &addon_name, &addon_id, &media_type, &video_id, force)
                    .await
                {
                    Ok(streams) => AddonStreamGroup {
                        addon_name,
                        addon_id,
                        streams,
                        is_loading: false,
                        error: None,
                    },
                    Err(err) => AddonStreamGroup {
                        addon_name,
                        addon_id,
                        streams: Vec::new(),
                        is_loading: false,
                        error: Some(err.to_string()),
                    },
                }
            }));
        }

        let mut plugin_handles = Vec::new();
        let plugin_tmdb_id = req
            .tmdb_id
            .clone()
            .unwrap_or_else(|| strip_tmdb_prefix(&req.video_id));
        for plugin in req.plugins {
            let tmdb = plugin_tmdb_id.clone();
            let mtype = req.media_type.clone();
            let season = req.season;
            let episode = req.episode;
            plugin_handles.push(tokio::spawn(async move {
                let addon_id = format!("plugin:{}", plugin.provider_id());
                let addon_name = plugin.provider_name().to_owned();
                match plugin.fetch_streams(&tmdb, &mtype, season, episode).await {
                    Ok(streams) => AddonStreamGroup {
                        addon_name,
                        addon_id,
                        streams,
                        is_loading: false,
                        error: None,
                    },
                    Err(err) => AddonStreamGroup {
                        addon_name,
                        addon_id,
                        streams: Vec::new(),
                        is_loading: false,
                        error: Some(err.to_string()),
                    },
                }
            }));
        }

        let mut groups = Vec::new();
        for handle in addon_handles {
            if let Ok(group) = handle.await {
                groups.push(group);
            }
        }
        for handle in plugin_handles {
            if let Ok(group) = handle.await {
                groups.push(group);
            }
        }

        let ordered = StreamAutoPlaySelector::order_addon_streams(
            &groups,
            &installed_order,
            &req.preferred_group_ids,
        );
        self.sessions.put(key, ordered.clone());
        ordered
    }
}

fn strip_tmdb_prefix(video_id: &str) -> String {
    let trimmed = video_id.trim();
    let without = trimmed
        .strip_prefix("tmdb:")
        .or_else(|| trimmed.strip_prefix("tmdb/"))
        .unwrap_or(trimmed);
    without
        .split([':', '/'])
        .next()
        .unwrap_or(without)
        .to_owned()
}
