use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Mutex;

use nuvio_core::{API_RESPONSE_MAX_BYTES, AppVersionPolicy, read_bounded_text};
use reqwest::header::{ACCEPT, HeaderMap, HeaderName, HeaderValue, RANGE};
use reqwest::{Client, Method};
use serde::Deserialize;

use crate::models::{StreamSubtitle, now_unix_ms};
use crate::servers::models::{
    ExternalIds, ServerCandidate, ServerCapability, ServerDownload, ServerEpisode,
    ServerEpisodeItem, ServerError, ServerFailure, ServerIndexEntry, ServerItemDetails,
    ServerLibrary, ServerMediaFacts, ServerMediaKind, ServerPage, ServerPlayMethod,
    ServerPlaybackEvent, ServerPlaybackEventType, ServerPlaybackRequest, ServerPlaybackSession,
    ServerPlaybackTarget, ServerPlayerCapabilities, ServerSession, ServerSignIn, ServerTitle,
    ServerTrack, ServerUserState, build_server_http_client, build_server_url,
    desktop_client_platform, encode_path_segment, encode_server_id, sanitize_ascii_header_value,
};

pub const PLEX_ID: &str = "plex";
pub const PLEX_PRODUCT: &str = "Nuvio Desktop";
pub const PLEX_TOKEN_HEADER: &str = "X-Plex-Token";
pub const PLEX_SESSION_HEADER: &str = "X-Plex-Session-Identifier";
pub const PLEX_PROFILE_EXTRA_HEADER: &str = "X-Plex-Client-Profile-Extra";
pub const PLEX_ACCOUNT_BASE: &str = "https://plex.tv";
pub const PLEX_CLIENTS_BASE: &str = "https://clients.plex.tv";
const PLEX_AUTH_PAGE: &str = "https://app.plex.tv/auth";
const PLEX_PINS_PATH: &str = "/api/v2/pins";
const PLEX_USER_PATH: &str = "/api/v2/user";
const PLEX_RESOURCES_PATH: &str = "/api/v2/resources";
const PLEX_HOME_USERS_PATH: &str = "/api/v2/home/users";
const PLEX_SECTIONS_PATH: &str = "/library/sections";
const PLEX_METADATA_PATH: &str = "/library/metadata";
const PLEX_PARTS_PATH: &str = "/library/parts";
const PLEX_CONTINUE_WATCHING_PATH: &str = "/hubs/continueWatching/items";
const PLEX_ON_DECK_PATH: &str = "/library/onDeck";
const PLEX_SCROBBLE_PATH: &str = "/:/scrobble";
const PLEX_UNSCROBBLE_PATH: &str = "/:/unscrobble";
const PLEX_TIMELINE_PATH: &str = "/:/timeline";
const PLEX_TRANSCODE_DECISION_PATH: &str = "/video/:/transcode/universal/decision";
const PLEX_TRANSCODE_START_PATH: &str = "/video/:/transcode/universal/start.m3u8";
const PLEX_TRANSCODE_STOP_PATH: &str = "/video/:/transcode/universal/stop";
const PLEX_LIBRARY_IDENTIFIER: &str = "com.plexapp.plugins.library";
const PLEX_PROFILE_EXTRA: &str = "add-transcode-target(type=videoProfile&context=streaming&protocol=hls&container=mpegts&videoCodec=h264,hevc&audioCodec=aac,ac3,eac3,mp3&replace=true)+add-transcode-target-audio-codec(type=videoProfile&context=streaming&protocol=hls&audioCodec=ac3,eac3)+add-direct-play-profile(type=videoProfile&container=mkv,mp4,mov,ts,avi,webm&videoCodec=*&audioCodec=*)";
const DECISION_FAILED_FROM: i32 = 2000;
const MIN_PIN_SECONDS: i64 = 60;
const PLAY_EXPIRY_MS: i64 = 6 * 60 * 60_000;

const TEXT_SUBTITLES: &[&str] = &["srt", "ass", "ssa", "vtt", "webvtt", "smi"];
const DIRECT_CONTAINERS: &[&str] = &["mp4", "m4v", "mkv", "webm", "mov"];
const DIRECT_VIDEO_CODECS: &[&str] = &["h264", "hevc", "vp8", "vp9", "av1"];
const DIRECT_AUDIO_CODECS: &[&str] = &["aac", "mp3", "ac3", "eac3", "flac", "opus", "vorbis"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlexPin {
    pub id: i64,
    pub code: String,
    pub expires_at_ms: i64,
    pub strong: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlexPinStatus {
    Waiting,
    Expired,
    Linked { auth_token: String },
}

#[derive(Clone, PartialEq, Eq)]
pub struct PlexAccount {
    pub token: String,
    pub id: String,
    pub uuid: String,
    pub name: String,
}

impl std::fmt::Debug for PlexAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlexAccount")
            .field("id", &self.id)
            .field("uuid", &self.uuid)
            .field("name", &self.name)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlexHomeUser {
    pub id: String,
    pub uuid: String,
    pub name: String,
    pub has_pin: bool,
    pub admin: bool,
    pub restricted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlexAddress {
    pub uri: String,
    pub local: bool,
    pub relay: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub struct PlexServer {
    pub machine_id: String,
    pub name: String,
    pub owned: bool,
    pub access_token: String,
    pub addresses: Vec<PlexAddress>,
    pub address: Option<String>,
}

impl std::fmt::Debug for PlexServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlexServer")
            .field("machine_id", &self.machine_id)
            .field("name", &self.name)
            .field("owned", &self.owned)
            .field("address", &self.address)
            .field("access_token", &"[REDACTED]")
            .finish()
    }
}

#[derive(Clone)]
struct PlexPlayState {
    rating_key: String,
    key: String,
    duration_ms: i64,
    transcoded: bool,
    prepared_at_ms: i64,
    playing: bool,
}

/// Plex v2 HTTP client using real desktop OS headers (`P1-07`: NEVER `"Android"`).
#[derive(Clone)]
pub struct PlexClient {
    http: Client,
    client_id: String,
}

impl PlexClient {
    pub fn new(client_id: impl Into<String>) -> Result<Self, ServerError> {
        let http = build_server_http_client()
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        Ok(Self {
            http,
            client_id: client_id.into(),
        })
    }

    pub fn with_client(client_id: impl Into<String>, http: Client) -> Self {
        Self {
            http,
            client_id: client_id.into(),
        }
    }

    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    /// Standard `X-Plex-*` headers with real desktop OS platform (`Windows` / `macOS` / `Linux`).
    pub fn headers(&self) -> BTreeMap<String, String> {
        let platform = desktop_client_platform();
        let mut map = BTreeMap::new();
        map.insert("X-Plex-Product".to_owned(), PLEX_PRODUCT.to_owned());
        map.insert(
            "X-Plex-Version".to_owned(),
            AppVersionPolicy::VERSION_NAME.chars().take(64).collect(),
        );
        map.insert("X-Plex-Client-Identifier".to_owned(), self.client_id.clone());
        map.insert("X-Plex-Platform".to_owned(), platform.to_owned());
        map.insert("X-Plex-Device".to_owned(), platform.to_owned());
        map.insert(
            "X-Plex-Device-Name".to_owned(),
            format!("{PLEX_PRODUCT} on {platform}"),
        );
        map.insert("X-Plex-Provides".to_owned(), "player".to_owned());
        map
    }

    async fn execute(
        &self,
        method: Method,
        base_url: &str,
        path: &str,
        token: Option<&str>,
        query: &[(&str, &str)],
        extra_headers: &[(&str, &str)],
        range: Option<(u64, u64)>,
        accepted_statuses: &[u16],
    ) -> Result<(u16, String), ServerError> {
        let url = build_server_url(base_url, path, query)?;
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        for (k, v) in self.headers() {
            let name = HeaderName::from_bytes(k.as_bytes())
                .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
            let val = HeaderValue::from_str(&sanitize_ascii_header_value(&v))
                .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
            headers.insert(name, val);
        }
        for (k, v) in extra_headers {
            let name = HeaderName::from_bytes(k.as_bytes())
                .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
            let val = HeaderValue::from_str(&sanitize_ascii_header_value(v))
                .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
            headers.insert(name, val);
        }
        if let Some(tok) = token {
            let val = HeaderValue::from_str(&sanitize_ascii_header_value(tok))
                .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
            headers.insert(HeaderName::from_static("x-plex-token"), val);
        }
        if let Some((start, end)) = range {
            let val = HeaderValue::from_str(&format!("bytes={start}-{end}"))
                .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
            headers.insert(RANGE, val);
        }

        let resp = self
            .http
            .request(method, &url)
            .headers(headers)
            .send()
            .await
            .map_err(|_| ServerError::from_failure(ServerFailure::Unreachable))?;
        let status = resp.status().as_u16();
        let body = if range.is_none() {
            read_bounded_text(resp, API_RESPONSE_MAX_BYTES)
                .await
                .map_err(|e| ServerError::new(ServerFailure::Unreachable, e.to_string()))?
        } else {
            String::new()
        };
        if (200..=299).contains(&status) || accepted_statuses.contains(&status) {
            return Ok((status, body));
        }
        let failure = match status {
            401 => ServerFailure::AuthRequired,
            403 => ServerFailure::Forbidden,
            404 => ServerFailure::NotFound,
            500..=599 => ServerFailure::Unreachable,
            _ => ServerFailure::Failed,
        };
        Err(ServerError::new(failure, format!("HTTP {status}")))
    }
}

/// Plex Media Server v2 provider (PIN auth, Home users, `/api/v2/resources`, direct play + transcode).
pub struct PlexProvider {
    client: PlexClient,
    account_base: String,
    clients_base: String,
    plays: Mutex<HashMap<String, PlexPlayState>>,
}

impl PlexProvider {
    pub fn new(client_id: impl Into<String>) -> Result<Self, ServerError> {
        Ok(Self {
            client: PlexClient::new(client_id)?,
            account_base: PLEX_ACCOUNT_BASE.to_owned(),
            clients_base: PLEX_CLIENTS_BASE.to_owned(),
            plays: Mutex::new(HashMap::new()),
        })
    }

    pub fn with_http_client(client_id: impl Into<String>, http: Client) -> Self {
        Self {
            client: PlexClient::with_client(client_id, http),
            account_base: PLEX_ACCOUNT_BASE.to_owned(),
            clients_base: PLEX_CLIENTS_BASE.to_owned(),
            plays: Mutex::new(HashMap::new()),
        }
    }

    pub fn with_bases(
        client: PlexClient,
        account_base: impl Into<String>,
        clients_base: impl Into<String>,
    ) -> Self {
        Self {
            client,
            account_base: account_base.into(),
            clients_base: clients_base.into(),
            plays: Mutex::new(HashMap::new()),
        }
    }

    pub fn id(&self) -> &'static str {
        PLEX_ID
    }

    pub fn display_name(&self) -> &'static str {
        "Plex"
    }

    pub fn client(&self) -> &PlexClient {
        &self.client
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

    pub async fn start_pin(&self, strong: bool) -> Result<PlexPin, ServerError> {
        let started_at = now_unix_ms();
        let strong_str = strong.to_string();
        let (_, body) = self
            .client
            .execute(
                Method::POST,
                &self.account_base,
                PLEX_PINS_PATH,
                None,
                &[("strong", &strong_str)],
                &[],
                None,
                &[],
            )
            .await?;
        let wire: PinWire = serde_json::from_str(&body)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        if wire.id <= 0 || wire.code.trim().is_empty() {
            return Err(ServerError::from_failure(ServerFailure::Failed));
        }
        Ok(PlexPin {
            id: wire.id,
            code: wire.code,
            expires_at_ms: started_at + wire.expires_in.max(MIN_PIN_SECONDS) * 1_000,
            strong,
        })
    }

    pub fn auth_page(&self, pin: &PlexPin) -> String {
        format!(
            "{PLEX_AUTH_PAGE}#?clientID={}&code={}&context%5Bdevice%5D%5Bproduct%5D={}",
            encode_path_segment(self.client.client_id()),
            encode_path_segment(&pin.code),
            encode_path_segment(PLEX_PRODUCT),
        )
    }

    pub async fn check_pin(&self, pin: &PlexPin) -> Result<PlexPinStatus, ServerError> {
        let path = format!("{PLEX_PINS_PATH}/{}", pin.id);
        let res = self
            .client
            .execute(Method::GET, &self.account_base, &path, None, &[], &[], None, &[])
            .await;
        let (_, body) = match res {
            Ok(ok) => ok,
            Err(err) if err.failure == ServerFailure::NotFound => {
                return Ok(if now_unix_ms() >= pin.expires_at_ms {
                    PlexPinStatus::Expired
                } else {
                    PlexPinStatus::Waiting
                });
            }
            Err(err) => return Err(err),
        };
        let wire: PinWire = serde_json::from_str(&body)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        if let Some(tok) = wire.auth_token.filter(|t| !t.trim().is_empty()) {
            Ok(PlexPinStatus::Linked { auth_token: tok })
        } else if now_unix_ms() >= pin.expires_at_ms {
            Ok(PlexPinStatus::Expired)
        } else {
            Ok(PlexPinStatus::Waiting)
        }
    }

    pub async fn account(&self, token: &str) -> Result<PlexAccount, ServerError> {
        let (_, body) = self
            .client
            .execute(
                Method::GET,
                &self.account_base,
                PLEX_USER_PATH,
                Some(token),
                &[],
                &[],
                None,
                &[],
            )
            .await?;
        let wire: AccountWire = serde_json::from_str(&body)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        if wire.id <= 0 {
            return Err(ServerError::from_failure(ServerFailure::Failed));
        }
        Ok(PlexAccount {
            token: token.to_owned(),
            id: wire.id.to_string(),
            uuid: wire.uuid,
            name: if wire.title.is_empty() {
                wire.username
            } else {
                wire.title
            },
        })
    }

    pub async fn resources(&self, token: &str) -> Result<Vec<PlexServer>, ServerError> {
        let (_, body) = self
            .client
            .execute(
                Method::GET,
                &self.clients_base,
                PLEX_RESOURCES_PATH,
                Some(token),
                &[
                    ("includeHttps", "1"),
                    ("includeRelay", "1"),
                    ("includeIPv6", "1"),
                ],
                &[],
                None,
                &[],
            )
            .await?;
        let wires: Vec<ResourceWire> = serde_json::from_str(&body)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        let mut servers = Vec::new();
        for res in wires {
            let is_server = res
                .provides
                .split(',')
                .any(|p| p.trim().eq_ignore_ascii_case("server"));
            if !is_server || res.client_identifier.trim().is_empty() {
                continue;
            }
            let access_token = res
                .access_token
                .filter(|t| !t.trim().is_empty())
                .or_else(|| res.owned.then(|| token.to_owned()));
            let Some(access_token) = access_token else {
                continue;
            };
            let mut addresses = Vec::new();
            let mut seen = HashSet::new();
            for conn in res.connections {
                let listed = conn.uri.trim_end_matches('/').to_owned();
                if is_web_address(&listed) && seen.insert(listed.clone()) {
                    addresses.push(PlexAddress {
                        uri: listed,
                        local: conn.local,
                        relay: conn.relay,
                    });
                }
                if conn.local && !conn.relay && !conn.address.trim().is_empty() && conn.port > 0 {
                    let host = if conn.ipv6 || conn.address.contains(':') {
                        format!("[{}]", conn.address)
                    } else {
                        conn.address.clone()
                    };
                    let plain = format!("http://{host}:{}", conn.port);
                    if is_web_address(&plain) && seen.insert(plain.clone()) {
                        addresses.push(PlexAddress {
                            uri: plain,
                            local: true,
                            relay: false,
                        });
                    }
                }
            }
            let name = if res.name.trim().is_empty() {
                res.client_identifier.chars().take(8).collect()
            } else {
                res.name
            };
            servers.push(PlexServer {
                machine_id: res.client_identifier,
                name,
                owned: res.owned,
                access_token,
                addresses,
                address: None,
            });
        }
        Ok(servers)
    }

    pub async fn home_users(&self, account: &PlexAccount) -> Result<Vec<PlexHomeUser>, ServerError> {
        let (status, body) = self
            .client
            .execute(
                Method::GET,
                &self.clients_base,
                PLEX_HOME_USERS_PATH,
                Some(&account.token),
                &[],
                &[],
                None,
                &[400, 404],
            )
            .await?;
        let mut home = Vec::new();
        if (200..=299).contains(&status) {
            let wire: HomeUsersWire = serde_json::from_str(&body)
                .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
            for u in wire.users {
                if u.uuid.trim().is_empty() {
                    continue;
                }
                home.push(PlexHomeUser {
                    id: u.id.to_string(),
                    uuid: u.uuid,
                    name: if u.title.is_empty() {
                        u.username.unwrap_or_default()
                    } else {
                        u.title
                    },
                    has_pin: u.protected,
                    admin: u.admin,
                    restricted: u.restricted,
                });
            }
        }
        if home.is_empty() {
            home.push(PlexHomeUser {
                id: account.id.clone(),
                uuid: account.uuid.clone(),
                name: account.name.clone(),
                has_pin: false,
                admin: true,
                restricted: false,
            });
        }
        Ok(home)
    }

    pub async fn switch_user(
        &self,
        account: &PlexAccount,
        user: &PlexHomeUser,
        pin: Option<&str>,
    ) -> Result<Option<PlexAccount>, ServerError> {
        if user.uuid == account.uuid && !user.has_pin {
            return Ok(Some(account.clone()));
        }
        let path = format!("{PLEX_HOME_USERS_PATH}/{}/switch", encode_path_segment(&user.uuid));
        let query: Vec<(&str, &str)> = pin
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(|p| vec![("pin", p)])
            .unwrap_or_default();
        let (status, body) = self
            .client
            .execute(
                Method::POST,
                &self.clients_base,
                &path,
                Some(&account.token),
                &query,
                &[],
                None,
                &[403, 422],
            )
            .await?;
        if status == 403 || status == 422 {
            return Ok(None);
        }
        let wire: AccountWire = serde_json::from_str(&body)
            .map_err(|e| ServerError::new(ServerFailure::Failed, e.to_string()))?;
        let token = wire
            .auth_token
            .filter(|t| !t.trim().is_empty())
            .ok_or_else(|| ServerError::from_failure(ServerFailure::Failed))?;
        Ok(Some(PlexAccount {
            token,
            id: user.id.clone(),
            uuid: user.uuid.clone(),
            name: user.name.clone(),
        }))
    }

    pub fn build_sign_in(server: &PlexServer, user: &PlexAccount) -> Result<ServerSignIn, ServerError> {
        let addr = server
            .address
            .clone()
            .ok_or_else(|| ServerError::from_failure(ServerFailure::Unreachable))?;
        Ok(ServerSignIn {
            address: addr,
            server_name: server.name.clone(),
            server_id: server.machine_id.clone(),
            user_id: user.id.clone(),
            user_name: user.name.clone(),
            token: server.access_token.clone(),
            refresh_token: None,
        })
    }

    pub async fn libraries(&self, session: &ServerSession) -> Result<Vec<ServerLibrary>, ServerError> {
        let container = self.get_container(session, PLEX_SECTIONS_PATH, &[]).await?;
        Ok(container
            .directories
            .into_iter()
            .filter_map(|dir| {
                let kind = plex_kind(dir.dir_type.as_deref())?;
                if dir.key.trim().is_empty() {
                    return None;
                }
                let name = if dir.title.trim().is_empty() {
                    dir.key.clone()
                } else {
                    dir.title
                };
                Some(ServerLibrary {
                    id: dir.key,
                    name,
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
        let path = format!("{PLEX_SECTIONS_PATH}/{}/all", encode_path_segment(&library.id));
        let type_num = plex_type_number(library.kind);
        let start_s = start.to_string();
        let size_s = limit.max(1).to_string();
        let container = self
            .get_container(
                session,
                &path,
                &[
                    ("type", type_num),
                    ("includeGuids", "1"),
                    ("X-Plex-Container-Start", &start_s),
                    ("X-Plex-Container-Size", &size_s),
                    ("sort", "addedAt:desc"),
                ],
            )
            .await?;
        let items = container
            .metadata
            .iter()
            .filter_map(|m| map_title(&session.connection.address, &session.connection.id, m))
            .collect();
        Ok(ServerPage {
            items,
            total_count: container.total_size,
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
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let size_s = limit.max(1).to_string();
        for lib in libraries.iter().filter(|l| l.holds(kind)) {
            let path = format!("{PLEX_SECTIONS_PATH}/{}/all", encode_path_segment(&lib.id));
            let container = self
                .get_container(
                    session,
                    &path,
                    &[
                        ("type", plex_type_number(lib.kind)),
                        ("includeGuids", "1"),
                        ("X-Plex-Container-Start", "0"),
                        ("X-Plex-Container-Size", &size_s),
                        ("title", query_term.trim()),
                    ],
                )
                .await?;
            for m in &container.metadata {
                if let Some(t) = map_title(&session.connection.address, &session.connection.id, m)
                    && seen.insert(t.id.clone())
                {
                    out.push(t);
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
        let item = self.fetch_item(session, item_id).await?;
        let title = map_title(&session.connection.address, &session.connection.id, &item)
            .ok_or_else(|| ServerError::from_failure(ServerFailure::NotFound))?;
        let external_ids = item.external_ids();
        let is_show = item.item_type.eq_ignore_ascii_case("show");
        let mut episodes = Vec::new();
        let mut user_states = Vec::new();
        if is_show {
            let path = format!("{PLEX_METADATA_PATH}/{}/allLeaves", encode_path_segment(item_id));
            let leaves = self
                .get_container(session, &path, &[("excludeFields", "tagline")])
                .await?;
            for leaf in leaves.metadata {
                if leaf.rating_key.trim().is_empty() {
                    continue;
                }
                let st = map_user_state(&session.connection.id, &leaf);
                user_states.push(st.clone());
                episodes.push(ServerEpisodeItem {
                    id: encode_server_id(&session.connection.id, &leaf.rating_key),
                    name: leaf.title.unwrap_or_default(),
                    season: leaf.parent_index.unwrap_or(0),
                    episode: leaf.index.unwrap_or(0),
                    overview: leaf.summary,
                    premiere_date: leaf.originally_available_at,
                    user_state: Some(st),
                });
            }
        } else {
            user_states.push(map_user_state(&session.connection.id, &item));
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
        let item = self.fetch_item(session, item_id).await?;
        let mut out = Vec::new();
        for media in item.media {
            for part in media.parts {
                out.push(ServerCandidate {
                    target: ServerPlaybackTarget {
                        item: crate::servers::models::ServerItemRef {
                            connection_id: session.connection.id.clone(),
                            item_id: item.rating_key.clone(),
                        },
                        media_source_id: Some(part.id.to_string()),
                    },
                    title: item.title.clone().unwrap_or_default(),
                    description: media.container.clone(),
                    filename: part.file,
                    size_bytes: part.size.and_then(|n| u64::try_from(n).ok()),
                    media: ServerMediaFacts {
                        resolution: ServerMediaFacts::lines_from_dims(media.width, media.height),
                        video_codec: ServerMediaFacts::codec_label(media.video_codec.as_deref()),
                        labels: Vec::new(),
                        bitrate_kbps: media.bitrate,
                    },
                });
            }
        }
        Ok(out)
    }

    pub async fn resume_items(
        &self,
        session: &ServerSession,
        limit: usize,
    ) -> Result<Vec<ServerTitle>, ServerError> {
        let size_s = (limit.max(1) * 2).to_string();
        let query = [
            ("X-Plex-Container-Start", "0"),
            ("X-Plex-Container-Size", size_s.as_str()),
            ("includeGuids", "1"),
        ];
        let container = match self
            .get_container(session, PLEX_CONTINUE_WATCHING_PATH, &query)
            .await
        {
            Ok(c) => c,
            Err(e) if e.failure == ServerFailure::NotFound => {
                self.get_container(session, PLEX_ON_DECK_PATH, &query)
                    .await?
            }
            Err(e) => return Err(e),
        };
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let items = if container.metadata.is_empty() {
            container
                .hubs
                .into_iter()
                .flat_map(|h| h.metadata)
                .collect::<Vec<_>>()
        } else {
            container.metadata
        };
        for m in &items {
            if m.view_offset.unwrap_or(0) <= 0 {
                continue;
            }
            if let Some(t) = map_title(&session.connection.address, &session.connection.id, m)
                && seen.insert(t.id.clone())
            {
                out.push(t);
                if out.len() >= limit {
                    break;
                }
            }
        }
        Ok(out)
    }

    pub async fn external_id_index(
        &self,
        session: &ServerSession,
        library: &ServerLibrary,
        start: usize,
        limit: usize,
    ) -> Result<ServerPage<ServerIndexEntry>, ServerError> {
        let path = format!("{PLEX_SECTIONS_PATH}/{}/all", encode_path_segment(&library.id));
        let start_s = start.to_string();
        let size_s = limit.max(1).to_string();
        let container = self
            .get_container(
                session,
                &path,
                &[
                    ("type", plex_type_number(library.kind)),
                    ("includeGuids", "1"),
                    ("X-Plex-Container-Start", &start_s),
                    ("X-Plex-Container-Size", &size_s),
                    ("sort", "titleSort"),
                ],
            )
            .await?;
        Ok(ServerPage {
            items: container
                .metadata
                .into_iter()
                .map(|m| ServerIndexEntry {
                    ids: m.external_ids(),
                    item_id: m.rating_key,
                    year: m.year,
                })
                .collect(),
            total_count: container.total_size,
        })
    }

    pub async fn find_episode(
        &self,
        session: &ServerSession,
        series_item_id: &str,
        season: i32,
        episode: i32,
    ) -> Result<Option<ServerEpisode>, ServerError> {
        let path = format!(
            "{PLEX_METADATA_PATH}/{}/allLeaves",
            encode_path_segment(series_item_id)
        );
        let leaves = self
            .get_container(session, &path, &[("excludeFields", "tagline")])
            .await?;
        let matches: Vec<_> = leaves
            .metadata
            .into_iter()
            .filter(|m| m.parent_index == Some(season) && m.index == Some(episode))
            .collect();
        if matches.len() == 1 {
            Ok(Some(ServerEpisode {
                item_id: matches[0].rating_key.clone(),
                premiere_date: matches[0].originally_available_at.clone(),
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
        let rating_key = &request.target.item.item_id;
        let item = self.fetch_item(session, rating_key).await?;
        let (media_index, part_index) = request
            .target
            .media_source_id
            .as_deref()
            .and_then(|target_id| {
                item.media.iter().enumerate().find_map(|(mi, m)| {
                    m.parts
                        .iter()
                        .position(|p| p.id.to_string() == target_id)
                        .map(|pi| (mi, pi))
                })
            })
            .unwrap_or((0, 0));
        let media = item
            .media
            .get(media_index)
            .ok_or_else(|| ServerError::from_failure(ServerFailure::NotFound))?;
        let part = media
            .parts
            .get(part_index)
            .ok_or_else(|| ServerError::from_failure(ServerFailure::NotFound))?;

        let play_session = hex::encode(rand::random::<[u8; 16]>());
        let mut headers = self.client.headers();
        headers.insert(PLEX_TOKEN_HEADER.to_owned(), session.token.clone());
        headers.insert(PLEX_SESSION_HEADER.to_owned(), play_session.clone());
        let audio_tracks: Vec<ServerTrack> = part
            .streams
            .iter()
            .filter(|s| s.stream_type == 2)
            .map(|s| ServerTrack {
                index: s.id as i32,
                label: stream_label(s),
                language: s.language_code.clone(),
                selected: request
                    .audio_stream_index
                    .map(|idx| idx as i64 == s.id)
                    .unwrap_or(s.selected),
            })
            .collect();
        let target = ServerPlaybackTarget {
            item: request.target.item.clone(),
            media_source_id: Some(part.id.to_string()),
        };

        let playback = if request.capabilities.allow_direct_play
            && can_direct_play(media, &request.capabilities)
        {
            let path = if part.key.starts_with('/') {
                part.key.clone()
            } else {
                format!("{PLEX_PARTS_PATH}/{}/file", part.id)
            };
            self.check_readable(session, &path).await?;
            let url = build_server_url(
                &session.connection.address,
                &path,
                &[(PLEX_SESSION_HEADER, &play_session)],
            )?;
            ServerPlaybackSession {
                target,
                media_source_id: part.id.to_string(),
                url,
                headers,
                subtitles: external_subtitles(session, part),
                play_session_id: Some(play_session.clone()),
                play_method: ServerPlayMethod::DirectPlay,
                audio_tracks,
                burn_in_subtitles: Vec::new(),
                transcode_reasons: Vec::new(),
            }
        } else {
            let item_key = if item.key.is_empty() {
                format!("{PLEX_METADATA_PATH}/{rating_key}")
            } else {
                item.key.clone()
            };
            let media_idx_s = media_index.to_string();
            let part_idx_s = part_index.to_string();
            let burn = if request.subtitle_stream_index.is_some() {
                "burn"
            } else {
                "none"
            };
            self.select_streams(
                session,
                part.id,
                request.audio_stream_index,
                request.subtitle_stream_index,
            )
            .await?;
            let query = [
                ("path", item_key.as_str()),
                ("mediaIndex", media_idx_s.as_str()),
                ("partIndex", part_idx_s.as_str()),
                ("protocol", "hls"),
                ("fastSeek", "1"),
                ("directPlay", "0"),
                ("directStream", "1"),
                ("directStreamAudio", "1"),
                ("subtitleSize", "100"),
                ("audioBoost", "100"),
                ("subtitles", burn),
                ("session", play_session.as_str()),
                (PLEX_SESSION_HEADER, play_session.as_str()),
                ("copyts", "1"),
                ("hasMDE", "1"),
            ];
            let decision = self.decide(session, &query).await?;
            let decided_streams = decision
                .metadata
                .first()
                .and_then(|m| {
                    m.media
                        .iter()
                        .flat_map(|med| med.parts.iter())
                        .find(|p| p.id == part.id)
                })
                .map(|p| p.streams.as_slice())
                .unwrap_or(&[]);
            let videos: Vec<_> = decided_streams.iter().filter(|s| s.stream_type == 1).collect();
            let method = if !videos.is_empty()
                && videos.iter().all(|s| s.decision.as_deref() == Some("copy"))
            {
                ServerPlayMethod::DirectStream
            } else {
                ServerPlayMethod::Transcode
            };
            headers.insert(
                PLEX_PROFILE_EXTRA_HEADER.to_owned(),
                PLEX_PROFILE_EXTRA.to_owned(),
            );
            let url = build_server_url(
                &session.connection.address,
                PLEX_TRANSCODE_START_PATH,
                &query,
            )?;
            let burn_in_subtitles = part
                .streams
                .iter()
                .filter(|s| s.stream_type == 3)
                .map(|s| ServerTrack {
                    index: s.id as i32,
                    label: stream_label(s),
                    language: s.language_code.clone(),
                    selected: request.subtitle_stream_index.map(|i| i as i64) == Some(s.id),
                })
                .collect();
            let transcode_reasons = if method == ServerPlayMethod::DirectStream {
                Vec::new()
            } else {
                decision
                    .transcode_decision_text
                    .filter(|t| !t.trim().is_empty())
                    .into_iter()
                    .collect()
            };
            ServerPlaybackSession {
                target,
                media_source_id: part.id.to_string(),
                url,
                headers,
                subtitles: external_subtitles(session, part),
                play_session_id: Some(play_session.clone()),
                play_method: method,
                audio_tracks,
                burn_in_subtitles,
                transcode_reasons,
            }
        };

        let now = now_unix_ms();
        let play = PlexPlayState {
            rating_key: rating_key.clone(),
            key: if item.key.is_empty() {
                format!("{PLEX_METADATA_PATH}/{rating_key}")
            } else {
                item.key
            },
            duration_ms: item.duration.or(media.duration).unwrap_or(0),
            transcoded: playback.play_method != ServerPlayMethod::DirectPlay,
            prepared_at_ms: now,
            playing: false,
        };
        if let Ok(mut guard) = self.plays.lock() {
            guard.retain(|_, p| {
                now >= p.prepared_at_ms
                    && now.saturating_sub(p.prepared_at_ms) <= PLAY_EXPIRY_MS
            });
            guard.insert(play_session, play);
        }
        Ok(playback)
    }

    pub async fn report(
        &self,
        session: &ServerSession,
        playback: &ServerPlaybackSession,
        event: &ServerPlaybackEvent,
    ) -> Result<(), ServerError> {
        let Some(play_session) = playback.play_session_id.as_deref() else {
            return Ok(());
        };
        let (play_snapshot, sends_timeline) = {
            let Ok(mut guard) = self.plays.lock() else {
                return Ok(());
            };
            let Some(play) = guard.get_mut(play_session) else {
                return Ok(());
            };
            let send = event.event_type != ServerPlaybackEventType::Stop || play.playing;
            if event.event_type != ServerPlaybackEventType::Stop {
                play.playing = true;
            }
            (play.clone(), send)
        };
        let state = if event.event_type == ServerPlaybackEventType::Stop {
            "stopped"
        } else if event.is_paused || event.event_type == ServerPlaybackEventType::Pause {
            "paused"
        } else {
            "playing"
        };
        let time_s = event.position_ms.max(0).to_string();
        let dur_s = play_snapshot.duration_ms.to_string();
        let mut query = vec![
            ("ratingKey", play_snapshot.rating_key.as_str()),
            ("key", play_snapshot.key.as_str()),
            ("state", state),
            ("time", time_s.as_str()),
            ("hasMDE", "1"),
        ];
        if play_snapshot.duration_ms > 0 {
            query.push(("duration", dur_s.as_str()));
        }
        let extra = [(PLEX_SESSION_HEADER, play_session)];
        let timeline_res = if sends_timeline {
            self.client
                .execute(
                    Method::GET,
                    &session.connection.address,
                    PLEX_TIMELINE_PATH,
                    Some(&session.token),
                    &query,
                    &extra,
                    None,
                    &[],
                )
                .await
                .map(|_| ())
        } else {
            Ok(())
        };
        if event.event_type == ServerPlaybackEventType::Stop {
            if let Ok(mut guard) = self.plays.lock() {
                guard.remove(play_session);
            }
            if play_snapshot.transcoded {
                let _ = self
                    .client
                    .execute(
                        Method::GET,
                        &session.connection.address,
                        PLEX_TRANSCODE_STOP_PATH,
                        Some(&session.token),
                        &[("session", play_session)],
                        &extra,
                        None,
                        &[],
                    )
                    .await;
            }
        }
        timeline_res
    }

    pub async fn set_played(
        &self,
        session: &ServerSession,
        item_id: &str,
        played: bool,
    ) -> Result<(), ServerError> {
        let path = if played {
            PLEX_SCROBBLE_PATH
        } else {
            PLEX_UNSCROBBLE_PATH
        };
        self.client
            .execute(
                Method::GET,
                &session.connection.address,
                path,
                Some(&session.token),
                &[("key", item_id), ("identifier", PLEX_LIBRARY_IDENTIFIER)],
                &[],
                None,
                &[],
            )
            .await?;
        Ok(())
    }

    pub async fn download_for_target(
        &self,
        session: &ServerSession,
        target: &ServerPlaybackTarget,
    ) -> Result<ServerDownload, ServerError> {
        let item = self.fetch_item(session, &target.item.item_id).await?;
        let part = item
            .media
            .iter()
            .flat_map(|m| m.parts.iter())
            .find(|p| Some(p.id.to_string()) == target.media_source_id)
            .or_else(|| item.media.first().and_then(|m| m.parts.first()))
            .ok_or_else(|| ServerError::from_failure(ServerFailure::NotFound))?;
        let path = if part.key.starts_with('/') {
            part.key.clone()
        } else {
            format!("{PLEX_PARTS_PATH}/{}/file", part.id)
        };
        let mut headers = self.client.headers();
        headers.insert(PLEX_TOKEN_HEADER.to_owned(), session.token.clone());
        Ok(ServerDownload {
            url: build_server_url(&session.connection.address, &path, &[("download", "1")])?,
            headers,
            subtitles: external_subtitles(session, part),
        })
    }

    pub async fn select_streams(
        &self,
        session: &ServerSession,
        part_id: i64,
        audio_id: Option<i32>,
        subtitle_id: Option<i32>,
    ) -> Result<(), ServerError> {
        let path = format!("{PLEX_PARTS_PATH}/{part_id}");
        let audio_s = audio_id.map(|id| id.to_string());
        let sub_s = match subtitle_id {
            Some(id) => id.to_string(),
            None => "0".to_owned(),
        };
        let mut query: Vec<(&str, &str)> = vec![("allParts", "1")];
        if let Some(ref a) = audio_s {
            query.push(("audioStreamID", a.as_str()));
        }
        query.push(("subtitleStreamID", sub_s.as_str()));
        self.client
            .execute(
                Method::PUT,
                &session.connection.address,
                &path,
                Some(&session.token),
                &query,
                &[],
                None,
                &[],
            )
            .await?;
        Ok(())
    }

    async fn check_readable(&self, session: &ServerSession, path: &str) -> Result<(), ServerError> {
        match self
            .client
            .execute(
                Method::GET,
                &session.connection.address,
                path,
                Some(&session.token),
                &[],
                &[],
                Some((0, 0)),
                &[],
            )
            .await
        {
            Ok(_) => Ok(()),
            Err(e) if e.failure == ServerFailure::Forbidden => Err(ServerError::from_failure(
                ServerFailure::RemotePlaybackBlocked,
            )),
            Err(e) => Err(e),
        }
    }

    async fn decide(
        &self,
        session: &ServerSession,
        query: &[(&str, &str)],
    ) -> Result<MediaContainerWire, ServerError> {
        let (_, body) = match self
            .client
            .execute(
                Method::GET,
                &session.connection.address,
                PLEX_TRANSCODE_DECISION_PATH,
                Some(&session.token),
                query,
                &[(PLEX_PROFILE_EXTRA_HEADER, PLEX_PROFILE_EXTRA)],
                None,
                &[],
            )
            .await
        {
            Ok(ok) => ok,
            Err(e) if e.failure == ServerFailure::Forbidden => {
                return Err(ServerError::from_failure(
                    ServerFailure::RemotePlaybackBlocked,
                ));
            }
            Err(e) => return Err(e),
        };
        let container = decode_container(&body).unwrap_or_default();
        if container.general_decision_code.unwrap_or(0) >= DECISION_FAILED_FROM {
            return Err(ServerError::new(
                ServerFailure::Unsupported,
                container.general_decision_text.unwrap_or_default(),
            ));
        }
        Ok(container)
    }

    async fn fetch_item(
        &self,
        session: &ServerSession,
        rating_key: &str,
    ) -> Result<MetadataWire, ServerError> {
        let path = format!("{PLEX_METADATA_PATH}/{}", encode_path_segment(rating_key));
        let container = self
            .get_container(
                session,
                &path,
                &[("includeGuids", "1"), ("includeExtras", "0")],
            )
            .await?;
        container
            .metadata
            .into_iter()
            .next()
            .ok_or_else(|| ServerError::from_failure(ServerFailure::NotFound))
    }

    async fn get_container(
        &self,
        session: &ServerSession,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<MediaContainerWire, ServerError> {
        let (_, body) = self
            .client
            .execute(
                Method::GET,
                &session.connection.address,
                path,
                Some(&session.token),
                query,
                &[],
                None,
                &[],
            )
            .await?;
        decode_container(&body).ok_or_else(|| ServerError::from_failure(ServerFailure::Failed))
    }
}

fn can_direct_play(media: &MediaWire, capabilities: &ServerPlayerCapabilities) -> bool {
    if capabilities.direct_play_all {
        return true;
    }
    let fits = |val: Option<&str>, allowed: &[&str]| {
        val.is_none_or(|raw| {
            raw.trim().is_empty()
                || raw
                    .split(',')
                    .all(|tok| allowed.contains(&tok.trim().to_ascii_lowercase().as_str()))
        })
    };
    fits(media.container.as_deref(), DIRECT_CONTAINERS)
        && fits(media.video_codec.as_deref(), DIRECT_VIDEO_CODECS)
        && fits(media.audio_codec.as_deref(), DIRECT_AUDIO_CODECS)
}

fn external_subtitles(session: &ServerSession, part: &PartWire) -> Vec<StreamSubtitle> {
    let mut headers = BTreeMap::new();
    headers.insert(PLEX_TOKEN_HEADER.to_owned(), session.token.clone());
    part.streams
        .iter()
        .filter(|s| {
            s.stream_type == 3
                && s.key.as_deref().is_some_and(|k| k.starts_with('/'))
                && s.codec
                    .as_deref()
                    .is_some_and(|c| TEXT_SUBTITLES.contains(&c.to_ascii_lowercase().as_str()))
        })
        .filter_map(|s| {
            let url = build_server_url(&session.connection.address, s.key.as_deref()?, &[]).ok()?;
            Some(StreamSubtitle {
                url,
                language: s
                    .language_code
                    .clone()
                    .filter(|l| !l.trim().is_empty())
                    .unwrap_or_else(|| "und".to_owned()),
                name: Some(stream_label(s)),
                headers: Some(headers.clone()),
            })
        })
        .collect()
}

fn stream_label(stream: &StreamWire) -> String {
    stream
        .extended_display_title
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| stream.display_title.as_deref().filter(|s| !s.trim().is_empty()))
        .or_else(|| stream.title.as_deref().filter(|s| !s.trim().is_empty()))
        .or_else(|| stream.language.as_deref().filter(|s| !s.trim().is_empty()))
        .map(str::to_owned)
        .or_else(|| stream.codec.as_deref().map(str::to_ascii_uppercase))
        .unwrap_or_else(|| stream.id.to_string())
}

fn map_title(base_url: &str, conn_id: &str, item: &MetadataWire) -> Option<ServerTitle> {
    let content_type = match item.item_type.to_ascii_lowercase().as_str() {
        "movie" => "movie",
        "show" | "episode" => "series",
        _ => return None,
    };
    let poster_url = item
        .thumb
        .as_deref()
        .filter(|p| p.starts_with('/'))
        .map(|p| format!("{base_url}{p}"));
    let backdrop_url = item
        .art
        .as_deref()
        .filter(|p| p.starts_with('/'))
        .map(|p| format!("{base_url}{p}"));
    Some(ServerTitle {
        id: encode_server_id(conn_id, &item.rating_key),
        content_type: content_type.to_owned(),
        name: item.title.clone().unwrap_or_default(),
        year: item.year,
        poster_url,
        backdrop_url,
        overview: item.summary.clone(),
        external_ids: item.external_ids(),
    })
}

fn map_user_state(conn_id: &str, item: &MetadataWire) -> ServerUserState {
    ServerUserState {
        video_id: encode_server_id(conn_id, &item.rating_key),
        position_ms: item.view_offset.unwrap_or(0),
        duration_ms: item.duration.unwrap_or(0),
        played: item.view_count.unwrap_or(0) > 0,
        last_played_epoch_ms: item.last_viewed_at.map(|s| s * 1_000),
        season: item.parent_index,
        episode: item.index,
        title: item.title.clone(),
    }
}

fn plex_kind(raw: Option<&str>) -> Option<ServerMediaKind> {
    match raw?.to_ascii_lowercase().as_str() {
        "movie" => Some(ServerMediaKind::Movie),
        "show" => Some(ServerMediaKind::Series),
        _ => None,
    }
}

fn plex_type_number(kind: ServerMediaKind) -> &'static str {
    match kind {
        ServerMediaKind::Movie => "1",
        ServerMediaKind::Series => "2",
        ServerMediaKind::Collection => "18",
        ServerMediaKind::Mixed => "1,2",
    }
}

fn is_web_address(val: &str) -> bool {
    let lower = val.to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://"))
        && url::Url::parse(val)
            .ok()
            .is_some_and(|u| u.host_str().is_some_and(|h| !h.is_empty()))
}

fn decode_container(body: &str) -> Option<MediaContainerWire> {
    serde_json::from_str::<ContainerReply>(body)
        .ok()
        .map(|r| r.container)
}

#[derive(Debug, Deserialize)]
struct PinWire {
    #[serde(default)]
    id: i64,
    #[serde(default)]
    code: String,
    #[serde(rename = "expiresIn", default)]
    expires_in: i64,
    #[serde(rename = "authToken")]
    auth_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AccountWire {
    #[serde(default)]
    id: i64,
    #[serde(default)]
    uuid: String,
    #[serde(default)]
    username: String,
    #[serde(default)]
    title: String,
    #[serde(rename = "authToken")]
    auth_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ResourceWire {
    #[serde(default)]
    name: String,
    #[serde(rename = "clientIdentifier", default)]
    client_identifier: String,
    #[serde(default)]
    provides: String,
    #[serde(default)]
    owned: bool,
    #[serde(rename = "accessToken")]
    access_token: Option<String>,
    #[serde(default)]
    connections: Vec<ConnectionWire>,
}

#[derive(Debug, Deserialize)]
struct ConnectionWire {
    #[serde(default)]
    uri: String,
    #[serde(default)]
    address: String,
    #[serde(default)]
    port: u16,
    #[serde(default)]
    local: bool,
    #[serde(default)]
    relay: bool,
    #[serde(rename = "IPv6", default)]
    ipv6: bool,
}

#[derive(Debug, Deserialize)]
struct HomeUsersWire {
    #[serde(default)]
    users: Vec<HomeUserWire>,
}

#[derive(Debug, Deserialize)]
struct HomeUserWire {
    #[serde(default)]
    id: i64,
    #[serde(default)]
    uuid: String,
    #[serde(default)]
    title: String,
    username: Option<String>,
    #[serde(default)]
    protected: bool,
    #[serde(default)]
    admin: bool,
    #[serde(default)]
    restricted: bool,
}

#[derive(Debug, Deserialize)]
struct ContainerReply {
    #[serde(rename = "MediaContainer")]
    container: MediaContainerWire,
}

#[derive(Debug, Default, Deserialize)]
struct MediaContainerWire {
    #[serde(rename = "totalSize")]
    total_size: Option<usize>,
    #[serde(rename = "generalDecisionCode")]
    general_decision_code: Option<i32>,
    #[serde(rename = "generalDecisionText")]
    general_decision_text: Option<String>,
    #[serde(rename = "transcodeDecisionText")]
    transcode_decision_text: Option<String>,
    #[serde(rename = "Directory", default)]
    directories: Vec<DirectoryWire>,
    #[serde(rename = "Metadata", default)]
    metadata: Vec<MetadataWire>,
    #[serde(rename = "Hub", default)]
    hubs: Vec<HubWire>,
}

#[derive(Debug, Deserialize)]
struct HubWire {
    #[serde(rename = "Metadata", default)]
    metadata: Vec<MetadataWire>,
}

#[derive(Debug, Deserialize)]
struct DirectoryWire {
    #[serde(default)]
    key: String,
    #[serde(default)]
    title: String,
    #[serde(rename = "type")]
    dir_type: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MetadataWire {
    #[serde(rename = "ratingKey", default)]
    rating_key: String,
    #[serde(default)]
    key: String,
    #[serde(rename = "type", default)]
    item_type: String,
    title: Option<String>,
    summary: Option<String>,
    year: Option<i32>,
    thumb: Option<String>,
    art: Option<String>,
    #[serde(rename = "parentIndex")]
    parent_index: Option<i32>,
    index: Option<i32>,
    #[serde(rename = "originallyAvailableAt")]
    originally_available_at: Option<String>,
    duration: Option<i64>,
    #[serde(rename = "viewOffset")]
    view_offset: Option<i64>,
    #[serde(rename = "viewCount")]
    view_count: Option<i64>,
    #[serde(rename = "lastViewedAt")]
    last_viewed_at: Option<i64>,
    #[serde(rename = "Guid", default)]
    guids: Vec<GuidWire>,
    #[serde(rename = "Media", default)]
    media: Vec<MediaWire>,
}

impl MetadataWire {
    fn external_ids(&self) -> ExternalIds {
        let vals: Vec<String> = self.guids.iter().map(|g| g.id.clone()).collect();
        ExternalIds::from_plex_guids(&vals)
    }
}

#[derive(Debug, Deserialize)]
struct GuidWire {
    #[serde(default)]
    id: String,
}

#[derive(Debug, Deserialize)]
struct MediaWire {
    container: Option<String>,
    #[serde(rename = "videoCodec")]
    video_codec: Option<String>,
    #[serde(rename = "audioCodec")]
    audio_codec: Option<String>,
    width: Option<i32>,
    height: Option<i32>,
    bitrate: Option<i64>,
    duration: Option<i64>,
    #[serde(rename = "Part", default)]
    parts: Vec<PartWire>,
}

#[derive(Debug, Deserialize)]
struct PartWire {
    #[serde(default)]
    id: i64,
    #[serde(default)]
    key: String,
    file: Option<String>,
    size: Option<i64>,
    #[serde(rename = "Stream", default)]
    streams: Vec<StreamWire>,
}

#[derive(Debug, Deserialize)]
struct StreamWire {
    #[serde(default)]
    id: i64,
    #[serde(rename = "streamType", default)]
    stream_type: i32,
    codec: Option<String>,
    key: Option<String>,
    language: Option<String>,
    #[serde(rename = "languageCode")]
    language_code: Option<String>,
    title: Option<String>,
    #[serde(rename = "displayTitle")]
    display_title: Option<String>,
    #[serde(rename = "extendedDisplayTitle")]
    extended_display_title: Option<String>,
    #[serde(default)]
    selected: bool,
    decision: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::servers::models::{ServerConnection, ServerItemRef};
    use std::sync::{Arc, Mutex as StdMutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn prepare_playback_selects_matching_part_streams_and_prunes_skewed_plays() {
        let recorded = Arc::new(StdMutex::new(Vec::<String>::new()));
        let rec_srv = Arc::clone(&recorded);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let Ok(n) = sock.read(&mut buf).await else {
                    continue;
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                let first = req.lines().next().unwrap_or("").to_owned();
                rec_srv.lock().unwrap().push(first.clone());
                let (status, body) = if first.starts_with("GET /library/metadata/99") {
                    (
                        "200 OK",
                        r#"{"MediaContainer":{"Metadata":[{"ratingKey":"99","key":"/library/metadata/99","type":"movie","duration":1000,"Media":[{"container":"mkv","videoCodec":"hevc","audioCodec":"aac","Part":[{"id":101,"key":"/library/parts/101/file.mkv","Stream":[{"id":1,"streamType":1,"codec":"hevc"},{"id":11,"streamType":2,"codec":"aac"}]},{"id":102,"key":"/library/parts/102/file.mkv","Stream":[{"id":2,"streamType":1,"codec":"hevc"},{"id":12,"streamType":2,"codec":"aac"},{"id":22,"streamType":3,"codec":"srt"}]}]}]}]}}"#,
                    )
                } else if first.starts_with("PUT /library/parts/102") {
                    ("200 OK", "{}")
                } else if first.starts_with("GET /video/:/transcode/universal/decision") {
                    // Part 101 says copy, Part 102 says transcode: must match Part 102 by id.
                    (
                        "200 OK",
                        r#"{"MediaContainer":{"transcodeDecisionText":"Need transcode","Metadata":[{"Media":[{"Part":[{"id":101,"Stream":[{"id":1,"streamType":1,"decision":"copy"}]},{"id":102,"Stream":[{"id":2,"streamType":1,"decision":"transcode"}]}]}]}]}}"#,
                    )
                } else {
                    ("404 Not Found", "{}")
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        nuvio_core::ensure_rustls_ring_provider();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let plex = PlexProvider::with_http_client("cid-1", http);
        let now = now_unix_ms();
        {
            let mut guard = plex.plays.lock().unwrap();
            guard.insert(
                "expired".to_owned(),
                PlexPlayState {
                    rating_key: "1".to_owned(),
                    key: "/1".to_owned(),
                    duration_ms: 0,
                    transcoded: false,
                    prepared_at_ms: now - PLAY_EXPIRY_MS - 1,
                    playing: false,
                },
            );
            guard.insert(
                "future-skew".to_owned(),
                PlexPlayState {
                    rating_key: "2".to_owned(),
                    key: "/2".to_owned(),
                    duration_ms: 0,
                    transcoded: false,
                    prepared_at_ms: now + 60_000,
                    playing: false,
                },
            );
        }
        let session = ServerSession {
            connection: ServerConnection {
                id: "plex-test".to_owned(),
                provider_id: PLEX_ID.to_owned(),
                name: "Plex".to_owned(),
                address: format!("http://{addr}"),
                remote_server_id: "ms1".to_owned(),
                remote_user_id: "u1".to_owned(),
                user_name: "Alice".to_owned(),
                credential_ref: String::new(),
                libraries: Vec::new(),
                enabled: true,
                use_catalog_metadata: false,
                import_watch_state: false,
            },
            token: "tok".to_owned(),
            refresh_token: None,
        };
        let playback = plex
            .prepare_playback(
                &session,
                &ServerPlaybackRequest {
                    target: ServerPlaybackTarget {
                        item: ServerItemRef {
                            connection_id: "plex-test".to_owned(),
                            item_id: "99".to_owned(),
                        },
                        media_source_id: Some("102".to_owned()),
                    },
                    capabilities: ServerPlayerCapabilities {
                        direct_play_all: true,
                        allow_direct_play: false,
                    },
                    audio_stream_index: Some(12),
                    subtitle_stream_index: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(playback.media_source_id, "102");
        assert_eq!(playback.play_method, ServerPlayMethod::Transcode);
        assert!(playback.url.contains("partIndex=1"));

        let seen = recorded.lock().unwrap().clone();
        let put_req = seen
            .iter()
            .find(|l| l.starts_with("PUT /library/parts/102"))
            .expect("expected PUT /library/parts/102");
        assert!(put_req.contains("allParts=1"));
        assert!(put_req.contains("audioStreamID=12"));
        assert!(put_req.contains("subtitleStreamID=0"));

        let plays = plex.plays.lock().unwrap();
        assert!(!plays.contains_key("expired"));
        assert!(!plays.contains_key("future-skew"));
        assert_eq!(plays.len(), 1);
        srv.abort();
    }
}
