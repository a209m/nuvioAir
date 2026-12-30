use std::collections::BTreeMap;

use nuvio_core::{API_RESPONSE_MAX_BYTES, AppVersionPolicy, read_bounded_text, redact_sensitive};
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, LOCATION};
use reqwest::{Client, Method};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use url::Url;

use crate::models::StreamSubtitle;
use crate::servers::models::{
    ExternalIds, ServerCandidate, ServerCapability, ServerDownload, ServerEpisode,
    ServerEpisodeItem, ServerError, ServerFailure, ServerIndexEntry, ServerItemDetails,
    ServerLibrary, ServerMediaFacts, ServerMediaKind, ServerPage, ServerPlayMethod,
    ServerPlaybackEvent, ServerPlaybackEventType, ServerPlaybackRequest, ServerPlaybackSession,
    ServerPlaybackTarget, ServerPlayerCapabilities, ServerSession, ServerSignIn, ServerTitle,
    ServerTitleQuery, ServerTrack, ServerUserState, TICKS_PER_MS, build_server_http_client,
    build_server_url, desktop_client_platform, encode_path_segment, encode_server_id,
    is_same_origin, normalize_server_address, query_param_ci, sanitize_header_value,
};

pub const JELLYFIN_ID: &str = "jellyfin";
pub const EMBY_ID: &str = "emby";
pub const JELLYFIN_MIN_VERSION: &str = "10.9";
pub const EMBY_MIN_VERSION: &str = "4.7";
const MAX_STREAMING_BITRATE: i64 = 1_000_000_000;
const LIST_FIELDS: &str = "Overview,Genres,ProviderIds,PremiereDate";
const DETAIL_FIELDS: &str = "Overview,Genres,ProviderIds,People,Studios,PremiereDate,EndDate";
const TITLE_LOOKUP_LIMIT: usize = 20;

const TEXT_SUBTITLES: &[&str] = &["srt", "subrip", "ass", "ssa", "vtt", "webvtt"];
const IMAGE_SUBTITLES: &[&str] = &["pgssub", "dvdsub", "dvbsub"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaBrowserFlavor {
    Jellyfin,
    Emby,
}

impl MediaBrowserFlavor {
    pub fn id(self) -> &'static str {
        match self {
            Self::Jellyfin => JELLYFIN_ID,
            Self::Emby => EMBY_ID,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Jellyfin => "Jellyfin",
            Self::Emby => "Emby",
        }
    }

    pub fn auth_header_name(self) -> &'static str {
        match self {
            Self::Jellyfin => "Authorization",
            Self::Emby => "X-Emby-Authorization",
        }
    }

    pub fn api_path(self) -> &'static str {
        match self {
            Self::Jellyfin => "",
            Self::Emby => "/emby",
        }
    }

    pub fn minimum_version(self) -> &'static str {
        match self {
            Self::Jellyfin => JELLYFIN_MIN_VERSION,
            Self::Emby => EMBY_MIN_VERSION,
        }
    }
}

/// Shared HTTP provider for Jellyfin (`>= 10.9`) and Emby (`>= 4.7`) with real desktop OS
/// `MediaBrowser` auth headers (`P1-07`) and `directPlayAll = true`.
pub struct MediaBrowserProvider {
    flavor: MediaBrowserFlavor,
    http: Client,
    device_id: String,
}

pub type JellyfinProvider = MediaBrowserProvider;
pub type EmbyProvider = MediaBrowserProvider;

impl MediaBrowserProvider {
    pub fn jellyfin(device_id: impl Into<String>) -> Result<Self, ServerError> {
        Self::new(MediaBrowserFlavor::Jellyfin, device_id)
    }

    pub fn emby(device_id: impl Into<String>) -> Result<Self, ServerError> {
        Self::new(MediaBrowserFlavor::Emby, device_id)
    }

    pub fn new(flavor: MediaBrowserFlavor, device_id: impl Into<String>) -> Result<Self, ServerError> {
        let http = build_server_http_client()
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        Ok(Self {
            flavor,
            http,
            device_id: device_id.into(),
        })
    }

    pub fn with_client(
        flavor: MediaBrowserFlavor,
        device_id: impl Into<String>,
        http: Client,
    ) -> Self {
        Self {
            flavor,
            http,
            device_id: device_id.into(),
        }
    }

    pub fn flavor(&self) -> MediaBrowserFlavor {
        self.flavor
    }

    pub fn id(&self) -> &'static str {
        self.flavor.id()
    }

    pub fn display_name(&self) -> &'static str {
        self.flavor.display_name()
    }

    pub fn minimum_version(&self) -> &'static str {
        self.flavor.minimum_version()
    }

    pub fn capabilities(&self) -> &'static [ServerCapability] {
        const ALL: [ServerCapability; 5] = [
            ServerCapability::Search,
            ServerCapability::ExternalIdLookup,
            ServerCapability::UserStateRead,
            ServerCapability::UserStateWrite,
            ServerCapability::Transcoding,
        ];
        &ALL
    }

    /// Formats `MediaBrowser Client="Nuvio Desktop", Device="<OS>", DeviceId="...", Version="..."`.
    pub fn authorization_value(&self, token: Option<&str>) -> String {
        let mut out = format!(
            "MediaBrowser Client=\"Nuvio Desktop\", Device=\"{}\", DeviceId=\"{}\", Version=\"{}\"",
            sanitize_header_value(desktop_client_platform()),
            sanitize_header_value(&self.device_id),
            sanitize_header_value(AppVersionPolicy::VERSION_NAME),
        );
        if let Some(tok) = token {
            out.push_str(", Token=\"");
            out.push_str(&sanitize_header_value(tok));
            out.push('"');
        }
        out
    }

    pub fn authorization_headers(&self, token: &str) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        map.insert(
            self.flavor.auth_header_name().to_owned(),
            self.authorization_value(Some(token)),
        );
        map
    }

    pub fn is_supported(&self, info: &PublicInfo) -> bool {
        if self.flavor == MediaBrowserFlavor::Emby
            && info
                .product_name
                .as_deref()
                .is_some_and(|p| p.to_ascii_lowercase().contains("jellyfin"))
        {
            return false;
        }
        is_supported_version(info.version.as_deref(), self.flavor.minimum_version())
    }

    pub async fn sign_in(
        &self,
        address: &str,
        username: &str,
        password: &str,
    ) -> Result<ServerSignIn, ServerError> {
        let normalized = normalize_server_address(address, self.flavor.api_path())
            .ok_or_else(|| ServerError::from_failure(ServerFailure::NotFound))?;
        let (base_url, info) = self.public_info(&normalized).await?;
        if !self.is_supported(&info) {
            return Err(ServerError::new(
                ServerFailure::Unsupported,
                format!(
                    "{} requires version >= {}",
                    self.flavor.display_name(),
                    self.flavor.minimum_version()
                ),
            ));
        }
        let body = serde_json::to_string(&AuthRequest {
            username: username.to_owned(),
            pw: password.to_owned(),
        })
        .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        let api_root = format!("{base_url}{}", self.flavor.api_path());
        let resp = self
            .execute(
                Method::POST,
                &api_root,
                "/Users/AuthenticateByName",
                None,
                &[],
                Some(body),
                false,
            )
            .await?;
        let result: AuthResult = serde_json::from_str(&resp.body)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        let user = result
            .user
            .ok_or_else(|| ServerError::from_failure(ServerFailure::AuthRequired))?;
        let token = result
            .access_token
            .filter(|t| !t.trim().is_empty())
            .ok_or_else(|| ServerError::from_failure(ServerFailure::AuthRequired))?;
        let server_id = result
            .server_id
            .or(info.id)
            .ok_or_else(|| ServerError::from_failure(ServerFailure::Failed))?;
        let fallback_name = Url::parse(&base_url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
            .unwrap_or_else(|| self.flavor.display_name().to_owned());
        Ok(ServerSignIn {
            address: base_url,
            server_name: info
                .server_name
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(fallback_name),
            server_id,
            user_id: user.id,
            user_name: user.name.unwrap_or_else(|| username.to_owned()),
            token,
            refresh_token: None,
        })
    }

    pub async fn sign_out(&self, session: &ServerSession) -> Result<(), ServerError> {
        let root = self.api_root(session);
        self.execute(
            Method::POST,
            &root,
            "/Sessions/Logout",
            Some(&session.token),
            &[],
            None,
            false,
        )
        .await?;
        Ok(())
    }

    pub async fn libraries(&self, session: &ServerSession) -> Result<Vec<ServerLibrary>, ServerError> {
        let (path, extra) = self.views_endpoint(&session.connection.remote_user_id);
        let result: ItemsResult = self
            .get_json(session, &path, &extra)
            .await?;
        Ok(result
            .items
            .into_iter()
            .filter_map(|view| {
                let kind = library_kind(view.collection_type.as_deref(), view.item_type.as_deref())?;
                Some(ServerLibrary {
                    id: view.id,
                    name: view.name.unwrap_or_default(),
                    kind,
                    selected: true,
                })
            })
            .collect())
    }

    pub async fn library_page(
        &self,
        session: &ServerSession,
        library: &ServerLibrary,
        start: usize,
        limit: usize,
    ) -> Result<ServerPage<ServerTitle>, ServerError> {
        let (path, mut query) = self.items_endpoint(&session.connection.remote_user_id);
        query.push(("parentId".to_owned(), library.id.clone()));
        query.push((
            "recursive".to_owned(),
            (library.kind != ServerMediaKind::Collection).to_string(),
        ));
        if library.kind != ServerMediaKind::Collection {
            query.push(("includeItemTypes".to_owned(), item_type(library.kind).to_owned()));
        }
        query.push(("fields".to_owned(), LIST_FIELDS.to_owned()));
        query.push(("imageTypeLimit".to_owned(), "1".to_owned()));
        query.push(("enableImageTypes".to_owned(), "Primary,Backdrop,Logo".to_owned()));
        let sort_by = if library.kind == ServerMediaKind::Collection {
            "SortName"
        } else {
            "DateCreated,SortName"
        };
        let sort_order = if library.kind == ServerMediaKind::Collection {
            "Ascending"
        } else {
            "Descending"
        };
        query.push(("sortBy".to_owned(), sort_by.to_owned()));
        query.push(("sortOrder".to_owned(), sort_order.to_owned()));
        query.push(("startIndex".to_owned(), start.to_string()));
        query.push(("limit".to_owned(), limit.to_string()));
        query.push(("enableTotalRecordCount".to_owned(), "true".to_owned()));

        let res: ItemsResult = self.get_json(session, &path, &query).await?;
        let root = self.api_root(session);
        let items = res
            .items
            .into_iter()
            .filter_map(|item| map_title(&root, &session.connection.id, &item))
            .collect();
        Ok(ServerPage {
            items,
            total_count: res.total_record_count,
        })
    }

    pub async fn search(
        &self,
        session: &ServerSession,
        kind: ServerMediaKind,
        libraries: &[&ServerLibrary],
        query_term: &str,
        limit: usize,
    ) -> Result<Vec<ServerTitle>, ServerError> {
        let root = self.api_root(session);
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for lib in libraries {
            let (path, mut query) = self.items_endpoint(&session.connection.remote_user_id);
            query.push(("parentId".to_owned(), lib.id.clone()));
            query.push(("recursive".to_owned(), "true".to_owned()));
            query.push(("includeItemTypes".to_owned(), item_type(kind).to_owned()));
            query.push(("searchTerm".to_owned(), query_term.to_owned()));
            query.push(("limit".to_owned(), limit.to_string()));
            query.push(("fields".to_owned(), LIST_FIELDS.to_owned()));
            query.push(("imageTypeLimit".to_owned(), "1".to_owned()));
            query.push(("enableImageTypes".to_owned(), "Primary,Backdrop,Logo".to_owned()));
            let res: ItemsResult = self.get_json(session, &path, &query).await?;
            for item in res.items {
                if let Some(title) = map_title(&root, &session.connection.id, &item)
                    && seen.insert(title.id.clone())
                {
                    out.push(title);
                    if out.len() >= limit {
                        return Ok(out);
                    }
                }
            }
        }
        Ok(out)
    }

    pub async fn details(
        &self,
        session: &ServerSession,
        item_id: &str,
    ) -> Result<ServerItemDetails, ServerError> {
        let (path, mut query) = self.item_endpoint(&session.connection.remote_user_id, item_id);
        query.push(("fields".to_owned(), DETAIL_FIELDS.to_owned()));
        let item: BaseItem = self.get_json(session, &path, &query).await?;
        let is_series = item
            .item_type
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case("Series"));
        let episodes_raw = if is_series {
            let ep_path = format!("/Shows/{}/Episodes", encode_path_segment(item_id));
            let ep_query = vec![
                ("userId".to_owned(), session.connection.remote_user_id.clone()),
                ("fields".to_owned(), "Overview,ProviderIds".to_owned()),
                ("enableUserData".to_owned(), "true".to_owned()),
            ];
            let ep_res: ItemsResult = self.get_json(session, &ep_path, &ep_query).await?;
            ep_res.items
        } else {
            Vec::new()
        };

        let root = self.api_root(session);
        let title = map_title(&root, &session.connection.id, &item)
            .ok_or_else(|| ServerError::from_failure(ServerFailure::NotFound))?;
        let external_ids = ExternalIds::from_provider_map(&item.provider_ids);
        let mut user_states = Vec::new();
        let mut episodes = Vec::new();
        if episodes_raw.is_empty() {
            if let Some(st) = map_user_state(&session.connection.id, &item) {
                user_states.push(st);
            }
        } else {
            for ep in &episodes_raw {
                let st = map_user_state(&session.connection.id, ep);
                if let Some(state) = &st {
                    user_states.push(state.clone());
                }
                episodes.push(ServerEpisodeItem {
                    id: encode_server_id(&session.connection.id, &ep.id),
                    name: ep.name.clone().unwrap_or_default(),
                    season: ep.parent_index_number.unwrap_or(0),
                    episode: ep.index_number.unwrap_or(0),
                    overview: ep.overview.clone(),
                    premiere_date: ep.premiere_date.clone(),
                    user_state: st,
                });
            }
        }
        Ok(ServerItemDetails {
            title,
            episodes,
            external_ids,
            user_states,
        })
    }

    pub async fn candidates(
        &self,
        session: &ServerSession,
        item_id: &str,
    ) -> Result<Vec<ServerCandidate>, ServerError> {
        let (path, mut query) = self.item_endpoint(&session.connection.remote_user_id, item_id);
        query.push(("fields".to_owned(), "MediaSources".to_owned()));
        let item: BaseItem = self.get_json(session, &path, &query).await?;
        let conn_id = &session.connection.id;
        Ok(item
            .media_sources
            .into_iter()
            .filter(|s| !s.is_placeholder())
            .map(|src| {
                let video = src
                    .media_streams
                    .iter()
                    .find(|m| m.stream_type.as_deref().is_some_and(|t| t.eq_ignore_ascii_case("Video")));
                let resolution = video.and_then(|v| ServerMediaFacts::lines_from_dims(v.width, v.height));
                let video_codec = video.and_then(|v| ServerMediaFacts::codec_label(v.codec.as_deref()));
                let labels = src
                    .media_streams
                    .iter()
                    .filter_map(|m| m.display_title.clone())
                    .collect();
                ServerCandidate {
                    target: ServerPlaybackTarget {
                        item: crate::servers::models::ServerItemRef {
                            connection_id: conn_id.clone(),
                            item_id: item.id.clone(),
                        },
                        media_source_id: Some(src.id.clone()),
                    },
                    title: src.name.unwrap_or_else(|| item.name.clone().unwrap_or_default()),
                    description: src.container,
                    filename: src.path,
                    size_bytes: src.size.and_then(|n| u64::try_from(n).ok()),
                    media: ServerMediaFacts {
                        resolution,
                        video_codec,
                        labels,
                        bitrate_kbps: src.bitrate.map(|b| b / 1_000),
                    },
                }
            })
            .collect())
    }

    pub async fn external_id_index(
        &self,
        session: &ServerSession,
        library: &ServerLibrary,
        start: usize,
        limit: usize,
    ) -> Result<ServerPage<ServerIndexEntry>, ServerError> {
        let (path, mut query) = self.items_endpoint(&session.connection.remote_user_id);
        query.push(("parentId".to_owned(), library.id.clone()));
        query.push(("recursive".to_owned(), "true".to_owned()));
        query.push(("includeItemTypes".to_owned(), item_type(library.kind).to_owned()));
        query.push(("fields".to_owned(), "ProviderIds".to_owned()));
        query.push(("enableImages".to_owned(), "false".to_owned()));
        query.push(("enableUserData".to_owned(), "false".to_owned()));
        query.push(("startIndex".to_owned(), start.to_string()));
        query.push(("limit".to_owned(), limit.to_string()));
        query.push(("enableTotalRecordCount".to_owned(), "true".to_owned()));
        let res: ItemsResult = self.get_json(session, &path, &query).await?;
        Ok(ServerPage {
            items: res
                .items
                .into_iter()
                .map(|i| ServerIndexEntry {
                    item_id: i.id,
                    ids: ExternalIds::from_provider_map(&i.provider_ids),
                    year: i.production_year,
                })
                .collect(),
            total_count: res.total_record_count,
        })
    }

    pub async fn lookup_title(
        &self,
        session: &ServerSession,
        library: &ServerLibrary,
        query_info: &ServerTitleQuery,
    ) -> Result<Option<Vec<ServerIndexEntry>>, ServerError> {
        let Some(filter) = self.title_lookup_query(query_info) else {
            return Ok(None);
        };
        let mut found = self.title_entries(session, library, &filter).await?;
        if crate::servers::matcher::verified_title_matches(&found, query_info).is_empty()
            && let Some(retry) = self.title_retry_query(query_info)
        {
            found.extend(self.title_entries(session, library, &retry).await?);
        }
        Ok(Some(found))
    }

    pub async fn find_episode(
        &self,
        session: &ServerSession,
        series_item_id: &str,
        season: i32,
        episode: i32,
    ) -> Result<Option<ServerEpisode>, ServerError> {
        let path = format!("/Shows/{}/Episodes", encode_path_segment(series_item_id));
        let query = vec![
            ("userId".to_owned(), session.connection.remote_user_id.clone()),
            ("season".to_owned(), season.to_string()),
            ("fields".to_owned(), "PremiereDate".to_owned()),
            ("enableImages".to_owned(), "false".to_owned()),
            ("enableUserData".to_owned(), "false".to_owned()),
        ];
        let res: ItemsResult = self.get_json(session, &path, &query).await?;
        let matches: Vec<_> = res
            .items
            .into_iter()
            .filter(|item| {
                item.parent_index_number == Some(season)
                    && item.index_number == Some(episode)
                    && item.index_number_end.is_none_or(|end| end == episode)
                    && !item.is_missing()
            })
            .collect();
        if matches.len() == 1 {
            let ep = &matches[0];
            Ok(Some(ServerEpisode {
                item_id: ep.id.clone(),
                premiere_date: ep.premiere_date.clone(),
            }))
        } else {
            Ok(None)
        }
    }

    pub async fn prepare_playback(
        &self,
        session: &ServerSession,
        request: &ServerPlaybackRequest,
    ) -> Result<ServerPlaybackSession, ServerError> {
        let item_id = &request.target.item.item_id;
        let body = PlaybackInfoRequest {
            user_id: session.connection.remote_user_id.clone(),
            media_source_id: request.target.media_source_id.clone(),
            audio_stream_index: request.audio_stream_index,
            subtitle_stream_index: request.subtitle_stream_index,
            max_streaming_bitrate: MAX_STREAMING_BITRATE,
            enable_direct_play: request.capabilities.allow_direct_play,
            enable_direct_stream: true,
            enable_transcoding: true,
            allow_video_stream_copy: true,
            allow_audio_stream_copy: true,
            auto_open_live_stream: false,
            is_playback: true,
            device_profile: build_device_profile(&request.capabilities),
        };
        let mut query = vec![
            ("userId".to_owned(), body.user_id.clone()),
            ("maxStreamingBitrate".to_owned(), body.max_streaming_bitrate.to_string()),
            ("enableDirectPlay".to_owned(), body.enable_direct_play.to_string()),
        ];
        if let Some(msid) = &body.media_source_id {
            query.push(("mediaSourceId".to_owned(), msid.clone()));
        }
        if let Some(idx) = body.audio_stream_index {
            query.push(("audioStreamIndex".to_owned(), idx.to_string()));
        }
        if let Some(idx) = body.subtitle_stream_index {
            query.push(("subtitleStreamIndex".to_owned(), idx.to_string()));
        }
        let body_json = serde_json::to_string(&body)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        let root = self.api_root(session);
        let path = format!("/Items/{}/PlaybackInfo", encode_path_segment(item_id));
        let query_refs: Vec<(&str, &str)> = query.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let resp = self
            .execute(
                Method::POST,
                &root,
                &path,
                Some(&session.token),
                &query_refs,
                Some(body_json),
                false,
            )
            .await?;
        let info: PlaybackInfoResult = serde_json::from_str(&resp.body)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        self.build_playback_session(session, request, &info)
    }

    pub async fn report(
        &self,
        session: &ServerSession,
        playback: &ServerPlaybackSession,
        event: &ServerPlaybackEvent,
    ) -> Result<(), ServerError> {
        let path = match event.event_type {
            ServerPlaybackEventType::Start => "/Sessions/Playing",
            ServerPlaybackEventType::Stop => "/Sessions/Playing/Stopped",
            ServerPlaybackEventType::Pause
            | ServerPlaybackEventType::Resume
            | ServerPlaybackEventType::Progress => "/Sessions/Playing/Progress",
        };
        let event_name = match event.event_type {
            ServerPlaybackEventType::Pause => Some("Pause".to_owned()),
            ServerPlaybackEventType::Resume => Some("Unpause".to_owned()),
            ServerPlaybackEventType::Progress => Some("TimeUpdate".to_owned()),
            ServerPlaybackEventType::Start | ServerPlaybackEventType::Stop => None,
        };
        let payload = PlaybackReport {
            item_id: playback.target.item.item_id.clone(),
            media_source_id: playback.media_source_id.clone(),
            play_session_id: playback.play_session_id.clone(),
            position_ticks: event.position_ms.max(0) * TICKS_PER_MS,
            is_paused: event.is_paused,
            play_method: playback.play_method.wire_name().to_owned(),
            can_seek: true,
            event_name,
        };
        let body = serde_json::to_string(&payload)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        let root = self.api_root(session);
        self.execute(
            Method::POST,
            &root,
            path,
            Some(&session.token),
            &[],
            Some(body),
            false,
        )
        .await?;
        Ok(())
    }

    pub async fn set_played(
        &self,
        session: &ServerSession,
        item_id: &str,
        played: bool,
    ) -> Result<(), ServerError> {
        let (path, query) = self.played_endpoint(&session.connection.remote_user_id, item_id);
        let root = self.api_root(session);
        let query_refs: Vec<(&str, &str)> = query.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let method = if played { Method::POST } else { Method::DELETE };
        self.execute(method, &root, &path, Some(&session.token), &query_refs, None, false)
            .await?;
        Ok(())
    }

    pub fn download_for_target(
        &self,
        session: &ServerSession,
        target: &ServerPlaybackTarget,
    ) -> Result<ServerDownload, ServerError> {
        let path = match self.flavor {
            MediaBrowserFlavor::Jellyfin => {
                let id = target
                    .media_source_id
                    .as_deref()
                    .unwrap_or(&target.item.item_id);
                format!("/Items/{}/Download", encode_path_segment(id))
            }
            MediaBrowserFlavor::Emby => {
                format!("/Items/{}/Download", encode_path_segment(&target.item.item_id))
            }
        };
        let url = build_server_url(&self.api_root(session), &path, &[])?;
        Ok(ServerDownload {
            url,
            headers: self.authorization_headers(&session.token),
            subtitles: Vec::new(),
        })
    }

    fn build_playback_session(
        &self,
        session: &ServerSession,
        request: &ServerPlaybackRequest,
        info: &PlaybackInfoResult,
    ) -> Result<ServerPlaybackSession, ServerError> {
        if let Some(code) = &info.error_code {
            return if code == "NotAllowed" {
                Err(ServerError::new(ServerFailure::Forbidden, code.clone()))
            } else {
                Err(ServerError::new(ServerFailure::Unsupported, code.clone()))
            };
        }
        let source = info
            .media_sources
            .iter()
            .find(|s| request.target.media_source_id.as_deref() == Some(s.id.as_str()))
            .or_else(|| info.media_sources.iter().find(|s| !s.is_placeholder()))
            .ok_or_else(|| ServerError::from_failure(ServerFailure::NotFound))?;

        let root = self.api_root(session);
        let item_id = &request.target.item.item_id;
        let (url, method) = if source.supports_direct_play && request.capabilities.allow_direct_play {
            let mut query: Vec<(&str, &str)> = vec![
                ("static", "true"),
                ("mediaSourceId", &source.id),
                ("deviceId", &self.device_id),
            ];
            if let Some(ps) = info.play_session_id.as_deref() {
                query.push(("playSessionId", ps));
            }
            if let Some(tag) = source.e_tag.as_deref() {
                query.push(("tag", tag));
            }
            let path = format!("/Videos/{}/stream", encode_path_segment(item_id));
            (build_server_url(&root, &path, &query)?, ServerPlayMethod::DirectPlay)
        } else if let Some(tx_url) = source.transcoding_url.as_deref() {
            let resolved = resolve_server_url(session, self.flavor.api_path(), tx_url);
            let method = if source.supports_direct_stream {
                ServerPlayMethod::DirectStream
            } else {
                ServerPlayMethod::Transcode
            };
            (resolved, method)
        } else {
            return Err(ServerError::from_failure(ServerFailure::Unsupported));
        };

        let subtitles = source
            .media_streams
            .iter()
            .filter(|s| {
                s.stream_type.as_deref().is_some_and(|t| t.eq_ignore_ascii_case("Subtitle"))
                    && s.delivery_method.as_deref().is_some_and(|m| m.eq_ignore_ascii_case("External"))
            })
            .filter_map(|s| {
                let deliv = s.delivery_url.as_deref()?;
                let resolved = resolve_server_url(session, self.flavor.api_path(), deliv);
                let sub_headers = is_same_origin(&session.connection.address, &resolved)
                    .then(|| self.authorization_headers(&session.token));
                Some(StreamSubtitle {
                    url: resolved,
                    language: s.language.clone().unwrap_or_else(|| "und".to_owned()),
                    name: s.display_title.clone(),
                    headers: sub_headers,
                })
            })
            .collect();

        let selected_audio = query_param_ci(&url, "AudioStreamIndex")
            .and_then(|v| v.parse::<i32>().ok())
            .or(request.audio_stream_index)
            .or(source.default_audio_stream_index);
        let audio_tracks = source
            .media_streams
            .iter()
            .filter(|s| s.stream_type.as_deref().is_some_and(|t| t.eq_ignore_ascii_case("Audio")))
            .filter_map(|s| map_track(s, selected_audio))
            .collect();

        let selected_sub = query_param_ci(&url, "SubtitleStreamIndex")
            .and_then(|v| v.parse::<i32>().ok());
        let burn_in_subtitles = source
            .media_streams
            .iter()
            .filter(|s| {
                s.stream_type.as_deref().is_some_and(|t| t.eq_ignore_ascii_case("Subtitle"))
                    && s.delivery_method.as_deref().is_some_and(|m| m.eq_ignore_ascii_case("Encode"))
            })
            .filter_map(|s| map_track(s, selected_sub))
            .collect();

        let transcode_reasons = query_param_ci(&url, "TranscodeReasons")
            .map(|raw| {
                raw.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();

        let headers = if is_same_origin(&session.connection.address, &url) {
            self.authorization_headers(&session.token)
        } else {
            BTreeMap::new()
        };
        Ok(ServerPlaybackSession {
            target: request.target.clone(),
            media_source_id: source.id.clone(),
            url,
            headers,
            subtitles,
            play_session_id: info.play_session_id.clone(),
            play_method: method,
            audio_tracks,
            burn_in_subtitles,
            transcode_reasons,
        })
    }

    async fn public_info(&self, base_url: &str) -> Result<(String, PublicInfo), ServerError> {
        let path = "/System/Info/Public";
        let api_root = format!("{base_url}{}", self.flavor.api_path());
        let resp = self
            .execute(Method::GET, &api_root, path, None, &[], None, true)
            .await?;
        if (300..=399).contains(&resp.status) {
            let loc = resp
                .location
                .ok_or_else(|| ServerError::from_failure(ServerFailure::Failed))?;
            let prefix_marker = format!("{}{path}", self.flavor.api_path());
            let base_part = loc.split(&prefix_marker).next().unwrap_or(&loc);
            let redirected = normalize_server_address(base_part, self.flavor.api_path())
                .filter(|r| r != base_url)
                .ok_or_else(|| ServerError::from_failure(ServerFailure::Failed))?;
            let retry_root = format!("{redirected}{}", self.flavor.api_path());
            let retry_resp = self
                .execute(Method::GET, &retry_root, path, None, &[], None, false)
                .await?;
            let info: PublicInfo = serde_json::from_str(&retry_resp.body)
                .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
            return Ok((redirected, info));
        }
        let info: PublicInfo = serde_json::from_str(&resp.body)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        Ok((base_url.to_owned(), info))
    }

    async fn title_entries(
        &self,
        session: &ServerSession,
        library: &ServerLibrary,
        filter: &[(String, String)],
    ) -> Result<Vec<ServerIndexEntry>, ServerError> {
        let (path, mut query) = self.items_endpoint(&session.connection.remote_user_id);
        query.push(("parentId".to_owned(), library.id.clone()));
        query.push(("recursive".to_owned(), "true".to_owned()));
        query.push(("includeItemTypes".to_owned(), item_type(library.kind).to_owned()));
        query.push(("fields".to_owned(), "ProviderIds,ProductionYear".to_owned()));
        query.push(("enableImages".to_owned(), "false".to_owned()));
        query.push(("enableUserData".to_owned(), "false".to_owned()));
        query.push(("limit".to_owned(), TITLE_LOOKUP_LIMIT.to_string()));
        query.extend_from_slice(filter);
        let res: ItemsResult = self.get_json(session, &path, &query).await?;
        Ok(res
            .items
            .into_iter()
            .map(|i| ServerIndexEntry {
                item_id: i.id,
                ids: ExternalIds::from_provider_map(&i.provider_ids),
                year: i.production_year,
            })
            .collect())
    }

    fn title_lookup_query(&self, query: &ServerTitleQuery) -> Option<Vec<(String, String)>> {
        match self.flavor {
            MediaBrowserFlavor::Jellyfin => {
                let name = query.name.as_deref()?.trim();
                if name.is_empty() {
                    None
                } else {
                    Some(vec![("searchTerm".to_owned(), name.to_owned())])
                }
            }
            MediaBrowserFlavor::Emby => {
                let mut ids = Vec::new();
                if let Some(imdb) = &query.ids.imdb {
                    ids.push(format!("imdb.{imdb}"));
                }
                if let Some(tmdb) = query.ids.tmdb {
                    ids.push(format!("tmdb.{tmdb}"));
                }
                if let Some(tvdb) = query.ids.tvdb {
                    ids.push(format!("tvdb.{tvdb}"));
                }
                if ids.is_empty() {
                    None
                } else {
                    Some(vec![("anyProviderIdEquals".to_owned(), ids.join(","))])
                }
            }
        }
    }

    fn title_retry_query(&self, query: &ServerTitleQuery) -> Option<Vec<(String, String)>> {
        if self.flavor != MediaBrowserFlavor::Jellyfin {
            return None;
        }
        let orig = query.original_name.as_deref()?.trim();
        let name = query.name.as_deref().map(str::trim).unwrap_or("");
        if orig.is_empty() || orig.eq_ignore_ascii_case(name) {
            None
        } else {
            Some(vec![("searchTerm".to_owned(), orig.to_owned())])
        }
    }

    fn views_endpoint(&self, user_id: &str) -> (String, Vec<(String, String)>) {
        match self.flavor {
            MediaBrowserFlavor::Jellyfin => {
                ("/UserViews".to_owned(), vec![("userId".to_owned(), user_id.to_owned())])
            }
            MediaBrowserFlavor::Emby => (
                format!("/Users/{}/Views", encode_path_segment(user_id)),
                Vec::new(),
            ),
        }
    }

    fn items_endpoint(&self, user_id: &str) -> (String, Vec<(String, String)>) {
        match self.flavor {
            MediaBrowserFlavor::Jellyfin => {
                ("/Items".to_owned(), vec![("userId".to_owned(), user_id.to_owned())])
            }
            MediaBrowserFlavor::Emby => (
                format!("/Users/{}/Items", encode_path_segment(user_id)),
                Vec::new(),
            ),
        }
    }

    fn item_endpoint(&self, user_id: &str, item_id: &str) -> (String, Vec<(String, String)>) {
        match self.flavor {
            MediaBrowserFlavor::Jellyfin => (
                format!("/Items/{}", encode_path_segment(item_id)),
                vec![("userId".to_owned(), user_id.to_owned())],
            ),
            MediaBrowserFlavor::Emby => (
                format!(
                    "/Users/{}/Items/{}",
                    encode_path_segment(user_id),
                    encode_path_segment(item_id)
                ),
                Vec::new(),
            ),
        }
    }

    fn played_endpoint(&self, user_id: &str, item_id: &str) -> (String, Vec<(String, String)>) {
        match self.flavor {
            MediaBrowserFlavor::Jellyfin => (
                format!("/UserPlayedItems/{}", encode_path_segment(item_id)),
                vec![("userId".to_owned(), user_id.to_owned())],
            ),
            MediaBrowserFlavor::Emby => (
                format!(
                    "/Users/{}/PlayedItems/{}",
                    encode_path_segment(user_id),
                    encode_path_segment(item_id)
                ),
                Vec::new(),
            ),
        }
    }

    fn api_root(&self, session: &ServerSession) -> String {
        format!("{}{}", session.connection.address, self.flavor.api_path())
    }

    async fn get_json<T: DeserializeOwned>(
        &self,
        session: &ServerSession,
        path: &str,
        query: &[(String, String)],
    ) -> Result<T, ServerError> {
        let root = self.api_root(session);
        let qrefs: Vec<(&str, &str)> = query.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let resp = self
            .execute(Method::GET, &root, path, Some(&session.token), &qrefs, None, false)
            .await?;
        serde_json::from_str(&resp.body)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))
    }

    async fn execute(
        &self,
        method: Method,
        base_url: &str,
        path: &str,
        token: Option<&str>,
        query: &[(&str, &str)],
        body: Option<String>,
        allow_redirect: bool,
    ) -> Result<RawResponse, ServerError> {
        let url = build_server_url(base_url, path, query)?;
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        let auth_name = HeaderName::from_bytes(self.flavor.auth_header_name().as_bytes())
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        let auth_val = HeaderValue::from_str(&self.authorization_value(token))
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        headers.insert(auth_name, auth_val);

        let mut req = self.http.request(method, &url).headers(headers);
        if let Some(payload) = body {
            req = req
                .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
                .body(payload);
        }
        let resp = req
            .send()
            .await
            .map_err(|_| ServerError::from_failure(ServerFailure::Unreachable))?;
        let status = resp.status().as_u16();
        let location = resp
            .headers()
            .get(LOCATION)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let text = read_bounded_text(resp, API_RESPONSE_MAX_BYTES)
            .await
            .map_err(|e| ServerError::new(ServerFailure::Unreachable, redact_sensitive(&e.to_string())))?;
        if allow_redirect && (300..=399).contains(&status) {
            return Ok(RawResponse {
                status,
                body: text,
                location,
            });
        }
        throw_for_status(status)?;
        Ok(RawResponse {
            status,
            body: text,
            location,
        })
    }
}

struct RawResponse {
    status: u16,
    body: String,
    location: Option<String>,
}

fn throw_for_status(status: u16) -> Result<(), ServerError> {
    let failure = match status {
        200..=299 => return Ok(()),
        401 => ServerFailure::AuthRequired,
        403 => ServerFailure::Forbidden,
        404 => ServerFailure::NotFound,
        500..=599 => ServerFailure::Unreachable,
        _ => ServerFailure::Failed,
    };
    Err(ServerError::new(failure, format!("HTTP {status}")))
}

fn build_device_profile(capabilities: &ServerPlayerCapabilities) -> DeviceProfile {
    let direct_play_profiles = if capabilities.direct_play_all && capabilities.allow_direct_play {
        vec![DirectPlayProfile {
            profile_type: "Video".to_owned(),
            container: None,
            video_codec: None,
            audio_codec: None,
        }]
    } else {
        vec![DirectPlayProfile {
            profile_type: "Video".to_owned(),
            container: Some("mp4,m4v,mkv,webm,mov".to_owned()),
            video_codec: Some("h264,hevc,vp8,vp9,av1".to_owned()),
            audio_codec: Some("aac,mp3,ac3,eac3,flac,opus,vorbis".to_owned()),
        }]
    };
    let mut subtitle_profiles = Vec::new();
    for fmt in TEXT_SUBTITLES.iter().chain(&["mov_text"]).chain(IMAGE_SUBTITLES) {
        subtitle_profiles.push(SubtitleProfile {
            format: (*fmt).to_owned(),
            method: "Embed".to_owned(),
        });
    }
    for fmt in TEXT_SUBTITLES {
        subtitle_profiles.push(SubtitleProfile {
            format: (*fmt).to_owned(),
            method: "External".to_owned(),
        });
    }
    for fmt in IMAGE_SUBTITLES {
        subtitle_profiles.push(SubtitleProfile {
            format: (*fmt).to_owned(),
            method: "Encode".to_owned(),
        });
    }
    DeviceProfile {
        name: "Nuvio Desktop".to_owned(),
        max_streaming_bitrate: MAX_STREAMING_BITRATE,
        direct_play_profiles,
        transcoding_profiles: vec![TranscodingProfile {
            profile_type: "Video".to_owned(),
            container: "ts".to_owned(),
            video_codec: "hevc,h264".to_owned(),
            audio_codec: "aac,mp3,ac3".to_owned(),
            protocol: "hls".to_owned(),
            context: "Streaming".to_owned(),
            max_audio_channels: "6".to_owned(),
            min_segments: 1,
            break_on_non_key_frames: false,
        }],
        subtitle_profiles,
    }
}

fn resolve_server_url(session: &ServerSession, api_path: &str, server_url: &str) -> String {
    let bytes = server_url.as_bytes();
    if bytes
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"http://"))
        || bytes
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case(b"https://"))
    {
        return server_url.to_owned();
    }
    if !api_path.is_empty()
        && bytes
            .get(..api_path.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(api_path.as_bytes()))
    {
        format!("{}{server_url}", session.connection.address)
    } else {
        format!("{}{api_path}{server_url}", session.connection.address)
    }
}

fn map_track(stream: &MediaStream, selected: Option<i32>) -> Option<ServerTrack> {
    let index = stream.index?;
    let label = stream
        .display_title
        .clone()
        .or_else(|| stream.language.clone())
        .unwrap_or_else(|| index.to_string());
    Some(ServerTrack {
        index,
        label,
        language: stream.language.clone(),
        selected: Some(index) == selected,
    })
}

fn map_title(api_root: &str, conn_id: &str, item: &BaseItem) -> Option<ServerTitle> {
    let content_type = match item.item_type.as_deref()?.to_ascii_lowercase().as_str() {
        "movie" => "movie",
        "series" => "series",
        "boxset" => "collection",
        _ => return None,
    };
    let poster_url = item.image_tags.get("Primary").map(|tag| {
        format!(
            "{api_root}/Items/{}/Images/Primary?tag={}",
            encode_path_segment(&item.id),
            encode_path_segment(tag)
        )
    });
    let backdrop_url = item.backdrop_image_tags.first().map(|tag| {
        format!(
            "{api_root}/Items/{}/Images/Backdrop/0?tag={}",
            encode_path_segment(&item.id),
            encode_path_segment(tag)
        )
    });
    Some(ServerTitle {
        id: encode_server_id(conn_id, &item.id),
        content_type: content_type.to_owned(),
        name: item.name.clone().unwrap_or_default(),
        year: item.production_year,
        poster_url,
        backdrop_url,
        overview: item.overview.clone(),
        external_ids: ExternalIds::from_provider_map(&item.provider_ids),
    })
}

fn map_user_state(conn_id: &str, item: &BaseItem) -> Option<ServerUserState> {
    let ud = item.user_data.as_ref()?;
    let position_ms = ud.playback_position_ticks.unwrap_or(0) / TICKS_PER_MS;
    let duration_ms = item.run_time_ticks.unwrap_or(0) / TICKS_PER_MS;
    let last_played_epoch_ms = ud
        .last_played_date
        .as_deref()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.timestamp_millis());
    Some(ServerUserState {
        video_id: encode_server_id(conn_id, &item.id),
        position_ms,
        duration_ms,
        played: ud.played,
        last_played_epoch_ms,
        season: item.parent_index_number,
        episode: item.index_number,
        title: item.name.clone(),
    })
}

fn library_kind(collection_type: Option<&str>, item_type: Option<&str>) -> Option<ServerMediaKind> {
    match collection_type.map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("movies") => Some(ServerMediaKind::Movie),
        Some("tvshows") => Some(ServerMediaKind::Series),
        Some("boxsets") => Some(ServerMediaKind::Collection),
        Some("mixed") => Some(ServerMediaKind::Mixed),
        _ if item_type.is_some_and(|t| t.eq_ignore_ascii_case("CollectionFolder")) => {
            Some(ServerMediaKind::Mixed)
        }
        _ => None,
    }
}

fn item_type(kind: ServerMediaKind) -> &'static str {
    match kind {
        ServerMediaKind::Movie => "Movie",
        ServerMediaKind::Series => "Series",
        ServerMediaKind::Collection => "BoxSet",
        ServerMediaKind::Mixed => "Movie,Series",
    }
}

pub fn is_supported_version(version: Option<&str>, minimum: &str) -> bool {
    let Some(raw) = version else {
        return false;
    };
    let actual: Vec<Option<u32>> = raw
        .split('.')
        .map(|part| {
            let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
            digits.parse::<u32>().ok()
        })
        .collect();
    if actual.first().copied().flatten().is_none() {
        return false;
    }
    for (idx, min_part) in minimum.split('.').filter_map(|p| p.parse::<u32>().ok()).enumerate() {
        let part = actual.get(idx).copied().flatten().unwrap_or(0);
        if part != min_part {
            return part > min_part;
        }
    }
    true
}

#[derive(Debug, Clone, Deserialize)]
pub struct PublicInfo {
    #[serde(rename = "ServerName")]
    pub server_name: Option<String>,
    #[serde(rename = "Version")]
    pub version: Option<String>,
    #[serde(rename = "ProductName")]
    pub product_name: Option<String>,
    #[serde(rename = "Id")]
    pub id: Option<String>,
}

#[derive(Debug, Serialize)]
struct AuthRequest {
    #[serde(rename = "Username")]
    username: String,
    #[serde(rename = "Pw")]
    pw: String,
}

#[derive(Debug, Deserialize)]
struct AuthResult {
    #[serde(rename = "User")]
    user: Option<UserInfo>,
    #[serde(rename = "AccessToken")]
    access_token: Option<String>,
    #[serde(rename = "ServerId")]
    server_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UserInfo {
    #[serde(rename = "Id")]
    id: String,
    #[serde(rename = "Name")]
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ItemsResult {
    #[serde(rename = "Items", default)]
    items: Vec<BaseItem>,
    #[serde(rename = "TotalRecordCount")]
    total_record_count: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct BaseItem {
    #[serde(rename = "Id")]
    id: String,
    #[serde(rename = "Name")]
    name: Option<String>,
    #[serde(rename = "Type")]
    item_type: Option<String>,
    #[serde(rename = "CollectionType")]
    collection_type: Option<String>,
    #[serde(rename = "Overview")]
    overview: Option<String>,
    #[serde(rename = "ProductionYear")]
    production_year: Option<i32>,
    #[serde(rename = "PremiereDate")]
    premiere_date: Option<String>,
    #[serde(rename = "RunTimeTicks")]
    run_time_ticks: Option<i64>,
    #[serde(rename = "ProviderIds", default)]
    provider_ids: BTreeMap<String, Option<String>>,
    #[serde(rename = "ImageTags", default)]
    image_tags: BTreeMap<String, String>,
    #[serde(rename = "BackdropImageTags", default)]
    backdrop_image_tags: Vec<String>,
    #[serde(rename = "IndexNumber")]
    index_number: Option<i32>,
    #[serde(rename = "IndexNumberEnd")]
    index_number_end: Option<i32>,
    #[serde(rename = "ParentIndexNumber")]
    parent_index_number: Option<i32>,
    #[serde(rename = "LocationType")]
    location_type: Option<String>,
    #[serde(rename = "UserData")]
    user_data: Option<UserItemData>,
    #[serde(rename = "MediaSources", default)]
    media_sources: Vec<MediaSource>,
}

impl BaseItem {
    fn is_missing(&self) -> bool {
        self.location_type
            .as_deref()
            .is_some_and(|l| l.eq_ignore_ascii_case("Virtual"))
    }
}

#[derive(Debug, Deserialize)]
struct UserItemData {
    #[serde(rename = "PlaybackPositionTicks")]
    playback_position_ticks: Option<i64>,
    #[serde(rename = "Played", default)]
    played: bool,
    #[serde(rename = "LastPlayedDate")]
    last_played_date: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MediaSource {
    #[serde(rename = "Id")]
    id: String,
    #[serde(rename = "Type")]
    source_type: Option<String>,
    #[serde(rename = "Name")]
    name: Option<String>,
    #[serde(rename = "Path")]
    path: Option<String>,
    #[serde(rename = "Container")]
    container: Option<String>,
    #[serde(rename = "Size")]
    size: Option<i64>,
    #[serde(rename = "Bitrate")]
    bitrate: Option<i64>,
    #[serde(rename = "ETag")]
    e_tag: Option<String>,
    #[serde(rename = "SupportsDirectPlay", default)]
    supports_direct_play: bool,
    #[serde(rename = "SupportsDirectStream", default)]
    supports_direct_stream: bool,
    #[serde(rename = "TranscodingUrl")]
    transcoding_url: Option<String>,
    #[serde(rename = "DefaultAudioStreamIndex")]
    default_audio_stream_index: Option<i32>,
    #[serde(rename = "MediaStreams", default)]
    media_streams: Vec<MediaStream>,
}

impl MediaSource {
    fn is_placeholder(&self) -> bool {
        self.source_type
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case("Placeholder"))
    }
}

#[derive(Debug, Deserialize)]
struct MediaStream {
    #[serde(rename = "Type")]
    stream_type: Option<String>,
    #[serde(rename = "Index")]
    index: Option<i32>,
    #[serde(rename = "Codec")]
    codec: Option<String>,
    #[serde(rename = "Language")]
    language: Option<String>,
    #[serde(rename = "DisplayTitle")]
    display_title: Option<String>,
    #[serde(rename = "Width")]
    width: Option<i32>,
    #[serde(rename = "Height")]
    height: Option<i32>,
    #[serde(rename = "DeliveryMethod")]
    delivery_method: Option<String>,
    #[serde(rename = "DeliveryUrl")]
    delivery_url: Option<String>,
}

#[derive(Debug, Serialize)]
struct PlaybackInfoRequest {
    #[serde(rename = "UserId")]
    user_id: String,
    #[serde(rename = "MediaSourceId", skip_serializing_if = "Option::is_none")]
    media_source_id: Option<String>,
    #[serde(rename = "AudioStreamIndex", skip_serializing_if = "Option::is_none")]
    audio_stream_index: Option<i32>,
    #[serde(rename = "SubtitleStreamIndex", skip_serializing_if = "Option::is_none")]
    subtitle_stream_index: Option<i32>,
    #[serde(rename = "MaxStreamingBitrate")]
    max_streaming_bitrate: i64,
    #[serde(rename = "EnableDirectPlay")]
    enable_direct_play: bool,
    #[serde(rename = "EnableDirectStream")]
    enable_direct_stream: bool,
    #[serde(rename = "EnableTranscoding")]
    enable_transcoding: bool,
    #[serde(rename = "AllowVideoStreamCopy")]
    allow_video_stream_copy: bool,
    #[serde(rename = "AllowAudioStreamCopy")]
    allow_audio_stream_copy: bool,
    #[serde(rename = "AutoOpenLiveStream")]
    auto_open_live_stream: bool,
    #[serde(rename = "IsPlayback")]
    is_playback: bool,
    #[serde(rename = "DeviceProfile")]
    device_profile: DeviceProfile,
}

#[derive(Debug, Serialize)]
struct DeviceProfile {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "MaxStreamingBitrate")]
    max_streaming_bitrate: i64,
    #[serde(rename = "DirectPlayProfiles")]
    direct_play_profiles: Vec<DirectPlayProfile>,
    #[serde(rename = "TranscodingProfiles")]
    transcoding_profiles: Vec<TranscodingProfile>,
    #[serde(rename = "SubtitleProfiles")]
    subtitle_profiles: Vec<SubtitleProfile>,
}

#[derive(Debug, Serialize)]
struct DirectPlayProfile {
    #[serde(rename = "Type")]
    profile_type: String,
    #[serde(rename = "Container", skip_serializing_if = "Option::is_none")]
    container: Option<String>,
    #[serde(rename = "VideoCodec", skip_serializing_if = "Option::is_none")]
    video_codec: Option<String>,
    #[serde(rename = "AudioCodec", skip_serializing_if = "Option::is_none")]
    audio_codec: Option<String>,
}

#[derive(Debug, Serialize)]
struct TranscodingProfile {
    #[serde(rename = "Type")]
    profile_type: String,
    #[serde(rename = "Container")]
    container: String,
    #[serde(rename = "VideoCodec")]
    video_codec: String,
    #[serde(rename = "AudioCodec")]
    audio_codec: String,
    #[serde(rename = "Protocol")]
    protocol: String,
    #[serde(rename = "Context")]
    context: String,
    #[serde(rename = "MaxAudioChannels")]
    max_audio_channels: String,
    #[serde(rename = "MinSegments")]
    min_segments: i32,
    #[serde(rename = "BreakOnNonKeyFrames")]
    break_on_non_key_frames: bool,
}

#[derive(Debug, Serialize)]
struct SubtitleProfile {
    #[serde(rename = "Format")]
    format: String,
    #[serde(rename = "Method")]
    method: String,
}

#[derive(Debug, Deserialize)]
struct PlaybackInfoResult {
    #[serde(rename = "MediaSources", default)]
    media_sources: Vec<MediaSource>,
    #[serde(rename = "PlaySessionId")]
    play_session_id: Option<String>,
    #[serde(rename = "ErrorCode")]
    error_code: Option<String>,
}

#[derive(Debug, Serialize)]
struct PlaybackReport {
    #[serde(rename = "ItemId")]
    item_id: String,
    #[serde(rename = "MediaSourceId")]
    media_source_id: String,
    #[serde(rename = "PlaySessionId", skip_serializing_if = "Option::is_none")]
    play_session_id: Option<String>,
    #[serde(rename = "PositionTicks")]
    position_ticks: i64,
    #[serde(rename = "IsPaused")]
    is_paused: bool,
    #[serde(rename = "PlayMethod")]
    play_method: String,
    #[serde(rename = "CanSeek")]
    can_seek: bool,
    #[serde(rename = "EventName", skip_serializing_if = "Option::is_none")]
    event_name: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::servers::models::ServerConnection;

    fn test_session(address: &str) -> ServerSession {
        ServerSession {
            connection: ServerConnection {
                id: "c1".to_owned(),
                provider_id: EMBY_ID.to_owned(),
                name: "Test".to_owned(),
                address: address.to_owned(),
                remote_server_id: "s1".to_owned(),
                remote_user_id: "u1".to_owned(),
                user_name: "user".to_owned(),
                credential_ref: String::new(),
                libraries: Vec::new(),
                enabled: true,
                use_catalog_metadata: false,
                import_watch_state: false,
            },
            token: "SECRET_TOKEN".to_owned(),
            refresh_token: None,
        }
    }

    #[test]
    fn resolve_server_url_handles_multibyte_utf8_without_panic() {
        let session = test_session("https://media.example.com");
        // "/emby" is 5 bytes; byte 5 lands inside a 2-byte Arabic char in all three inputs below.
        assert_eq!(
            resolve_server_url(&session, "/emby", "أأأ"),
            "https://media.example.com/embyأأأ"
        );
        assert_eq!(
            resolve_server_url(&session, "/emby", "/فيلم"),
            "https://media.example.com/emby/فيلم"
        );
        assert_eq!(
            resolve_server_url(&session, "/emby", "EMBY/فيلم"),
            "https://media.example.com/embyEMBY/فيلم"
        );
        assert_eq!(
            resolve_server_url(&session, "/emby", "/EMBY/Videos/1/master.m3u8"),
            "https://media.example.com/EMBY/Videos/1/master.m3u8"
        );
    }
}
