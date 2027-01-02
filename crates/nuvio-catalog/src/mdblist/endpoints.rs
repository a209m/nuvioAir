//! MDBList account, library lists, release-order reversal guard, sync & scrobble DTOs/endpoints.

use std::sync::Arc;

use nuvio_core::{AppError, AppVersionPolicy, MDBLIST_SCROBBLE_APP_NAME};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::mdblist::auth::{MdbListAuthClient, MdbListUser};
use crate::mdblist::http::{MdbListHttpClient, MdbListHttpMethod, MdbListHttpRequest, MdbListHttpResponse};
use crate::mdblist::settings::MdbListAuthScope;
use crate::tmdb::images::build_image_url;

pub const MDBLIST_WATCHLIST_KEY: &str = "mdblist:watchlist";
pub const MDBLIST_LIST_KEY_PREFIX: &str = "mdblist:list:";
pub const MDBLIST_EXTERNAL_LIST_KEY_PREFIX: &str = "mdblist:external:";
pub const MDBLIST_DYNAMIC_LIST_KEY_PREFIX: &str = "mdblist:dynamic:";
pub const MDBLIST_LIKED_LIST_KEY_PREFIX: &str = "mdblist:liked:";

pub const MDBLIST_MIN_PROGRESS_QUERY_KEY: &str = "min_progress";
pub const MDBLIST_MAX_LIKED_PAGES: usize = 100;
pub const MDBLIST_MAX_LIST_PAGES: usize = 1_000;
pub const MDBLIST_SYNC_BATCH_SIZE: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum MdbListItemType {
    Movie,
    Show,
    Season,
    Episode,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MdbListIds {
    pub imdb: Option<String>,
    pub tmdb: Option<i64>,
    pub tvdb: Option<i64>,
    pub trakt: Option<i64>,
    pub mdblist: Option<String>,
}

impl MdbListIds {
    pub fn key(&self) -> Option<String> {
        self.mdblist
            .as_ref()
            .map(|id| format!("mdblist:{id}"))
            .or_else(|| self.imdb.clone())
            .or_else(|| self.tmdb.map(|id| format!("tmdb:{id}")))
            .or_else(|| self.tvdb.map(|id| format!("tvdb:{id}")))
            .or_else(|| self.trakt.map(|id| format!("trakt:{id}")))
    }

    pub fn content_id(&self) -> Option<String> {
        self.imdb
            .clone()
            .or_else(|| self.tmdb.map(|id| format!("tmdb:{id}")))
            .or_else(|| self.tvdb.map(|id| format!("tvdb:{id}")))
            .or_else(|| self.trakt.map(|id| format!("trakt:{id}")))
            .or_else(|| self.key())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MdbListMedia {
    pub ids: MdbListIds,
    pub title: Option<String>,
    pub year: Option<i32>,
    pub poster: Option<String>,
    pub backdrop: Option<String>,
    pub runtime_minutes: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MdbListLibraryList {
    pub id: i64,
    pub name: String,
    pub private: bool,
    pub description: Option<String>,
    pub media_type: Option<MdbListItemType>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MdbListDynamicList {
    pub id: i64,
    pub name: String,
    pub description: Option<String>,
    pub media_type: Option<MdbListItemType>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MdbListExternalList {
    pub id: i64,
    pub name: String,
    pub source: Option<String>,
    pub media_type: Option<MdbListItemType>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MdbListLikedList {
    pub id: i64,
    pub name: String,
    pub description: Option<String>,
    pub media_type: Option<MdbListItemType>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MdbListLibraryItem {
    pub item_type: MdbListItemType,
    pub media: MdbListMedia,
    pub description: Option<String>,
    pub genres: Vec<String>,
    pub listed_at: Option<String>,
    pub rank: Option<i32>,
    pub release_date: Option<String>,
}

impl MdbListLibraryItem {
    pub fn key(&self) -> String {
        format!("{:?}:{}", self.item_type, self.media.ids.key().unwrap_or_default())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MdbListPage<T> {
    pub items: Vec<T>,
    pub next_cursor: Option<String>,
    pub next_offset: Option<u64>,
    pub server_time: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MdbListScrobbleAction {
    Start,
    Pause,
    Stop,
}

impl MdbListScrobbleAction {
    pub fn wire_value(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Pause => "pause",
            Self::Stop => "stop",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MdbListScrobblePayload {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub movie: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode: Option<Value>,
    pub progress: f64,
    pub app_name: String,
    pub app_version: String,
}

impl MdbListScrobblePayload {
    /// Builds a scrobble payload stamped with locked `nuvio_core::MDBLIST_SCROBBLE_APP_NAME` (`P1-19`).
    pub fn new(target: Value, is_episode: bool, progress: f64) -> Self {
        let clamped = if progress.is_finite() {
            progress.clamp(0.0, 100.0)
        } else {
            0.0
        };
        let (movie, episode) = if is_episode {
            (None, Some(target))
        } else {
            (Some(target), None)
        };
        Self {
            movie,
            show: None,
            episode,
            progress: clamped,
            app_name: MDBLIST_SCROBBLE_APP_NAME.to_owned(),
            app_version: AppVersionPolicy::VERSION_NAME.to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MdbListScrobbleReceipt {
    pub action: MdbListScrobbleAction,
    pub progress: f64,
    pub server_action: String,
    pub soft_conflict_completed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MdbListUserListsBundle {
    pub personal: Vec<MdbListLibraryList>,
    pub dynamic: Vec<MdbListDynamicList>,
}

/// Ensures list items are ordered oldest-release-first.
/// Mirrors `MdbListLibrarySorter.kt`: MDBList's `order=asc`/`desc` direction is undocumented
/// and inverted in practice, so we inspect returned dates and reverse when `first > last`.
pub fn oldest_first(mut items: Vec<MdbListLibraryItem>) -> Vec<MdbListLibraryItem> {
    let mut dates = items.iter().filter_map(|item| {
        item.release_date
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| item.media.year.map(|y| y.to_string()))
    });
    if let (Some(first), Some(last)) = (dates.next(), dates.last()) {
        if first > last {
            items.reverse();
        }
    }
    items
}

pub fn mdblist_library_items_path(key: &str) -> Result<String, AppError> {
    if key == MDBLIST_WATCHLIST_KEY {
        return Ok("/watchlist/items".to_owned());
    }
    if let Some(id) = parse_prefixed_positive_id(key, MDBLIST_EXTERNAL_LIST_KEY_PREFIX) {
        return Ok(format!("/external/lists/{id}/items"));
    }
    if let Some(id) = parse_prefixed_positive_id(key, MDBLIST_DYNAMIC_LIST_KEY_PREFIX) {
        return Ok(format!("/lists/{id}/items"));
    }
    if let Some(id) = parse_prefixed_positive_id(key, MDBLIST_LIKED_LIST_KEY_PREFIX) {
        return Ok(format!("/lists/{id}/items"));
    }
    if let Some(id) = parse_prefixed_positive_id(key, MDBLIST_LIST_KEY_PREFIX) {
        return Ok(format!("/lists/{id}/items"));
    }
    Err(AppError::InvalidArgument(format!(
        "invalid MDBList list key: {key}"
    )))
}

pub fn is_mdblist_read_only_list_key(key: &str) -> bool {
    key.starts_with(MDBLIST_EXTERNAL_LIST_KEY_PREFIX)
        || key.starts_with(MDBLIST_DYNAMIC_LIST_KEY_PREFIX)
        || key.starts_with(MDBLIST_LIKED_LIST_KEY_PREFIX)
}

fn parse_prefixed_positive_id(key: &str, prefix: &str) -> Option<i64> {
    key.strip_prefix(prefix)?.parse::<i64>().ok().filter(|&id| id > 0)
}

pub struct MdbListApiClient {
    http: Arc<MdbListHttpClient>,
    auth: Arc<MdbListAuthClient>,
}

impl MdbListApiClient {
    pub fn new(http: Arc<MdbListHttpClient>, auth: Arc<MdbListAuthClient>) -> Self {
        Self { http, auth }
    }

    pub async fn get_user(&self, scope: MdbListAuthScope) -> Result<MdbListUser, AppError> {
        self.auth.fetch_user(scope).await
    }

    pub async fn get_user_lists(&self, scope: MdbListAuthScope) -> Result<MdbListUserListsBundle, AppError> {
        let resp = self
            .execute(
                MdbListHttpMethod::Get,
                "/lists/user",
                vec![
                    ("unified".to_owned(), "false".to_owned()),
                    ("sort".to_owned(), "ranked".to_owned()),
                ],
                None,
                scope,
                &[],
            )
            .await?;
        let rows: Vec<Value> = serde_json::from_str(&resp.body)?;
        let mut personal = Vec::new();
        let mut dynamic = Vec::new();
        for row in rows {
            let Some(obj) = row.as_object() else { continue };
            let Some(id) = extract_user_list_id(obj) else { continue };
            let Some(name) = obj_str(obj, "name") else { continue };
            let description = obj_str(obj, "description");
            let media_type = obj_str(obj, "mediatype").and_then(|s| parse_library_type(&s));
            let updated_at = obj_first_str(obj, &["last_updated_at", "updated_at", "updated"]);
            let is_dynamic = obj.get("dynamic").and_then(Value::as_bool) == Some(true)
                || obj_str(obj, "type").as_deref() == Some("dynamic");
            if is_dynamic {
                dynamic.push(MdbListDynamicList {
                    id,
                    name,
                    description,
                    media_type,
                    updated_at,
                });
            } else if obj_str(obj, "type").as_deref() == Some("static") {
                let Some(private) = obj.get("private").and_then(Value::as_bool) else {
                    continue;
                };
                personal.push(MdbListLibraryList {
                    id,
                    name,
                    private,
                    description,
                    media_type,
                    updated_at,
                });
            }
        }
        Ok(MdbListUserListsBundle { personal, dynamic })
    }

    pub async fn create_list(
        &self,
        scope: MdbListAuthScope,
        name: &str,
        private: bool,
    ) -> Result<MdbListHttpResponse, AppError> {
        let body = json!({ "name": name, "private": private }).to_string();
        self.execute(
            MdbListHttpMethod::Post,
            "/lists/user/add",
            Vec::new(),
            Some(body),
            scope,
            &[],
        )
        .await
    }

    pub async fn update_list(
        &self,
        scope: MdbListAuthScope,
        list_id: i64,
        name: &str,
        private: bool,
    ) -> Result<MdbListHttpResponse, AppError> {
        let body = json!({ "name": name, "private": private }).to_string();
        self.execute(
            MdbListHttpMethod::Put,
            &format!("/lists/{list_id}"),
            Vec::new(),
            Some(body),
            scope,
            &[],
        )
        .await
    }

    pub async fn delete_list(&self, scope: MdbListAuthScope, list_id: i64) -> Result<(), AppError> {
        self.execute(
            MdbListHttpMethod::Delete,
            &format!("/lists/{list_id}"),
            Vec::new(),
            None,
            scope,
            &[204],
        )
        .await?;
        Ok(())
    }

    pub async fn get_external_lists(
        &self,
        scope: MdbListAuthScope,
    ) -> Result<Vec<MdbListExternalList>, AppError> {
        let resp = self
            .execute(
                MdbListHttpMethod::Get,
                "/external/lists/user",
                Vec::new(),
                None,
                scope,
                &[],
            )
            .await?;
        let rows: Vec<Value> = serde_json::from_str(&resp.body)?;
        Ok(rows
            .into_iter()
            .filter_map(|v| {
                let obj = v.as_object()?;
                let id = obj.get("id").and_then(Value::as_i64).filter(|&i| i > 0)?;
                let name = obj_str(obj, "name")?;
                Some(MdbListExternalList {
                    id,
                    name,
                    source: obj_str(obj, "source"),
                    media_type: obj_str(obj, "mediatype").and_then(|s| parse_library_type(&s)),
                    updated_at: obj_first_str(obj, &["last_updated_at", "updated_at", "updated"]),
                })
            })
            .collect())
    }

    pub async fn get_liked_lists(
        &self,
        scope: MdbListAuthScope,
        account_id: i64,
    ) -> Result<Vec<MdbListLikedList>, AppError> {
        let mut lists = Vec::new();
        let mut offset = 0u64;
        for _ in 0..MDBLIST_MAX_LIKED_PAGES {
            let resp = self
                .execute(
                    MdbListHttpMethod::Get,
                    "/lists/liked",
                    vec![
                        ("limit".to_owned(), "100".to_owned()),
                        ("offset".to_owned(), offset.to_string()),
                    ],
                    None,
                    scope,
                    &[],
                )
                .await?;
            let val: Value = serde_json::from_str(&resp.body)?;
            let obj = val
                .as_object()
                .ok_or_else(|| AppError::Network("MDBList /lists/liked expected JSON object".to_owned()))?;
            let rows = obj
                .get("lists")
                .and_then(Value::as_array)
                .ok_or_else(|| AppError::Network("MDBList /lists/liked missing lists array".to_owned()))?;
            for row in rows {
                let Some(item) = row.as_object() else { continue };
                if item.get("user_id").and_then(Value::as_i64) == Some(account_id) {
                    continue;
                }
                let Some(id) = item.get("id").and_then(Value::as_i64).filter(|&i| i > 0) else {
                    continue;
                };
                let Some(name) = obj_str(item, "name") else { continue };
                if !lists.iter().any(|l: &MdbListLikedList| l.id == id) {
                    lists.push(MdbListLikedList {
                        id,
                        name,
                        description: obj_str(item, "description"),
                        media_type: obj_str(item, "mediatype").and_then(|s| parse_library_type(&s)),
                        updated_at: obj_first_str(item, &["last_updated_at", "updated_at", "updated"]),
                    });
                }
            }
            match extract_next_offset(obj) {
                Some(next) => offset = next,
                None => return Ok(lists),
            }
        }
        Ok(lists)
    }

    pub async fn get_list_items(
        &self,
        scope: MdbListAuthScope,
        list_key: &str,
        sort: Option<&str>,
        order: &str,
    ) -> Result<Vec<MdbListLibraryItem>, AppError> {
        let path = mdblist_library_items_path(list_key)?;
        let mut base_query = vec![
            ("limit".to_owned(), "1000".to_owned()),
            ("unified".to_owned(), "true".to_owned()),
        ];
        match sort {
            None => base_query.push((
                "append_to_response".to_owned(),
                "poster,description,genres".to_owned(),
            )),
            Some(s) => {
                base_query.push(("sort".to_owned(), s.to_owned()));
                base_query.push(("order".to_owned(), order.to_owned()));
            }
        }

        let mut query = base_query.clone();
        let mut items = Vec::new();
        for _ in 0..MDBLIST_MAX_LIST_PAGES {
            let resp = self
                .execute(MdbListHttpMethod::Get, &path, query.clone(), None, scope, &[])
                .await?;
            let page = decode_library_page(&resp.body)?;
            items.extend(page.items);
            let next_cursor = page
                .next_cursor
                .or_else(|| resp.header("X-Next-Cursor").map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned));
            if let Some(cursor) = next_cursor {
                query = base_query.clone();
                query.push(("cursor".to_owned(), cursor));
            } else if let Some(offset) = page.next_offset {
                query = base_query.clone();
                query.push(("offset".to_owned(), offset.to_string()));
            } else {
                break;
            }
        }
        Ok(items)
    }

    /// Mirrors `MdbListLibrarySorter.observeReleaseOrder`:
    /// requests `sort=released&order=desc`, verifies returned date order via `oldest_first`,
    /// and reverses if `descending == true`.
    pub async fn observe_release_order(
        &self,
        scope: MdbListAuthScope,
        list_key: &str,
        descending: bool,
    ) -> Result<Vec<MdbListLibraryItem>, AppError> {
        let raw = self
            .get_list_items(scope, list_key, Some("released"), "desc")
            .await?;
        let mut ordered = oldest_first(raw);
        if descending {
            ordered.reverse();
        }
        Ok(ordered)
    }

    /// `POST /v2/scrobble/{start|pause|stop}?min_progress=<pct>`
    /// Treats HTTP `409` on `stop` as a completed soft-success receipt.
    pub async fn scrobble(
        &self,
        scope: MdbListAuthScope,
        action: MdbListScrobbleAction,
        payload: &MdbListScrobblePayload,
        min_progress_percent: u8,
    ) -> Result<MdbListScrobbleReceipt, AppError> {
        let path = format!("/v2/scrobble/{}", action.wire_value());
        let body = serde_json::to_string(payload)?;
        let query = vec![(
            MDBLIST_MIN_PROGRESS_QUERY_KEY.to_owned(),
            min_progress_percent.to_string(),
        )];
        let accepted: &[u16] = if action == MdbListScrobbleAction::Stop {
            &[409]
        } else {
            &[]
        };
        let resp = self
            .execute(MdbListHttpMethod::Post, &path, query, Some(body), scope, accepted)
            .await?;
        let soft_conflict = resp.status == 409 && action == MdbListScrobbleAction::Stop;
        let server_action = if soft_conflict {
            "scrobble".to_owned()
        } else {
            serde_json::from_str::<Value>(&resp.body)
                .ok()
                .and_then(|v| v.get("action").and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_else(|| action.wire_value().to_owned())
        };
        Ok(MdbListScrobbleReceipt {
            action,
            progress: payload.progress,
            server_action,
            soft_conflict_completed: soft_conflict,
        })
    }

    pub async fn clear_scrobble(
        &self,
        scope: MdbListAuthScope,
        body_json: String,
    ) -> Result<(), AppError> {
        self.execute(
            MdbListHttpMethod::Post,
            "/scrobble/clear",
            Vec::new(),
            Some(body_json),
            scope,
            &[404],
        )
        .await?;
        Ok(())
    }

    pub async fn get_last_activities(&self, scope: MdbListAuthScope) -> Result<Value, AppError> {
        let resp = self
            .execute(
                MdbListHttpMethod::Get,
                "/sync/last_activities",
                Vec::new(),
                None,
                scope,
                &[],
            )
            .await?;
        serde_json::from_str(&resp.body).map_err(AppError::Serialization)
    }

    pub async fn get_watched(&self, scope: MdbListAuthScope) -> Result<Value, AppError> {
        let resp = self
            .execute(
                MdbListHttpMethod::Get,
                "/sync/watched",
                vec![
                    ("limit".to_owned(), "1000".to_owned()),
                    ("append_to_response".to_owned(), "poster".to_owned()),
                ],
                None,
                scope,
                &[],
            )
            .await?;
        serde_json::from_str(&resp.body).map_err(AppError::Serialization)
    }

    pub async fn get_journal(&self, scope: MdbListAuthScope, since_iso: &str) -> Result<Value, AppError> {
        let resp = self
            .execute(
                MdbListHttpMethod::Get,
                "/sync/journal",
                vec![
                    ("limit".to_owned(), "1000".to_owned()),
                    ("since".to_owned(), since_iso.to_owned()),
                ],
                None,
                scope,
                &[],
            )
            .await?;
        serde_json::from_str(&resp.body).map_err(AppError::Serialization)
    }

    async fn execute(
        &self,
        method: MdbListHttpMethod,
        path: &str,
        query: Vec<(String, String)>,
        body: Option<String>,
        scope: MdbListAuthScope,
        accepted_statuses: &[u16],
    ) -> Result<MdbListHttpResponse, AppError> {
        let mut tokens = self.auth.authorization(scope, None).await?;
        for attempt in 0..2 {
            let limit_key = self.auth.limit_key_async(scope).await;
            let mut req = match method {
                MdbListHttpMethod::Get => MdbListHttpRequest::get(path, limit_key),
                MdbListHttpMethod::Post => MdbListHttpRequest::post_json(
                    path,
                    body.clone().unwrap_or_default(),
                    limit_key,
                ),
                MdbListHttpMethod::Put => MdbListHttpRequest::put_json(
                    path,
                    body.clone().unwrap_or_default(),
                    limit_key,
                ),
                MdbListHttpMethod::Delete => MdbListHttpRequest::delete(path, limit_key),
            }
            .with_query(query.clone())
            .with_bearer(tokens.access_token.clone());
            req.retry_safe = method == MdbListHttpMethod::Get;

            let resp = self.http.execute(&req).await?;
            if resp.status == 401 {
                if attempt == 1 {
                    let _ = self
                        .auth
                        .clear_if_token_matches_async(scope.profile_id, &tokens.access_token)
                        .await;
                    return Err(AppError::Auth("MDBList authorization revoked".to_owned()));
                }
                tokens = self
                    .auth
                    .authorization(scope, Some(&tokens.access_token))
                    .await?;
                continue;
            }
            if !(200..=299).contains(&resp.status) && !accepted_statuses.contains(&resp.status) {
                return Err(AppError::Http {
                    status: resp.status,
                    message: resp
                        .error_code()
                        .unwrap_or_else(|| format!("MDBList request failed on {path}")),
                });
            }
            return Ok(resp);
        }
        Err(AppError::Auth("MDBList authorization revoked".to_owned()))
    }
}

fn decode_library_page(body: &str) -> Result<MdbListPage<MdbListLibraryItem>, AppError> {
    let root: Value = serde_json::from_str(body)?;
    if let Some(arr) = root.as_array() {
        let items = arr.iter().filter_map(|v| decode_library_item(v, None)).collect();
        return Ok(MdbListPage {
            items,
            next_cursor: None,
            next_offset: None,
            server_time: None,
        });
    }
    let obj = root
        .as_object()
        .ok_or_else(|| AppError::Network("MDBList list items response must be array or object".to_owned()))?;
    let mut items = Vec::new();
    if let Some(arr) = obj.get("items").and_then(Value::as_array) {
        items.extend(arr.iter().filter_map(|v| decode_library_item(v, None)));
    } else {
        if let Some(movies) = obj.get("movies").and_then(Value::as_array) {
            items.extend(
                movies
                    .iter()
                    .filter_map(|v| decode_library_item(v, Some(MdbListItemType::Movie))),
            );
        }
        if let Some(shows) = obj.get("shows").and_then(Value::as_array) {
            items.extend(
                shows
                    .iter()
                    .filter_map(|v| decode_library_item(v, Some(MdbListItemType::Show))),
            );
        }
    }
    let pagination = obj.get("pagination").and_then(Value::as_object).unwrap_or(obj);
    let next_cursor = obj_str(pagination, "next_cursor");
    let next_offset = if next_cursor.is_none() {
        extract_next_offset(pagination)
    } else {
        None
    };
    Ok(MdbListPage {
        items,
        next_cursor,
        next_offset,
        server_time: obj_str(obj, "server_time"),
    })
}

fn decode_library_item(value: &Value, bucket: Option<MdbListItemType>) -> Option<MdbListLibraryItem> {
    let obj = value.as_object()?;
    let declared = obj_first_str(obj, &["mediatype", "type"]);
    if matches!(declared.as_deref(), Some("season") | Some("episode")) {
        return None;
    }
    let item_type = declared
        .as_deref()
        .and_then(parse_library_type)
        .or(bucket)?;
    let nested = obj.get("ids").and_then(Value::as_object);
    let ids = MdbListIds {
        imdb: obj_str(obj, "imdb_id")
            .or_else(|| nested.and_then(|n| obj_first_str(n, &["imdb", "imdbid"]))),
        tmdb: obj
            .get("id")
            .and_then(Value::as_i64)
            .or_else(|| nested.and_then(|n| n.get("tmdb").and_then(Value::as_i64))),
        tvdb: obj
            .get("tvdb_id")
            .and_then(Value::as_i64)
            .or_else(|| nested.and_then(|n| n.get("tvdb").and_then(Value::as_i64))),
        trakt: nested.and_then(|n| n.get("trakt").and_then(Value::as_i64)),
        mdblist: nested.and_then(|n| obj_str(n, "mdblist")),
    };
    let poster = obj_str(obj, "poster").and_then(|p| mdblist_image_url(&p, "w500"));
    let backdrop = obj_first_str(obj, &["backdrop", "background"])
        .and_then(|b| mdblist_image_url(&b, "w1280"));
    let genres = obj
        .get("genres")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|g| {
                    g.as_str()
                        .map(str::to_owned)
                        .or_else(|| g.as_object().and_then(|o| obj_first_str(o, &["name", "slug"])))
                })
                .collect()
        })
        .unwrap_or_default();

    Some(MdbListLibraryItem {
        item_type,
        media: MdbListMedia {
            ids,
            title: obj_first_str(obj, &["title", "name"]),
            year: obj
                .get("release_year")
                .or_else(|| obj.get("year"))
                .and_then(Value::as_i64)
                .and_then(|y| i32::try_from(y).ok()),
            poster,
            backdrop,
            runtime_minutes: obj
                .get("runtime")
                .and_then(Value::as_i64)
                .filter(|&r| r > 0)
                .and_then(|r| i32::try_from(r).ok()),
        },
        description: obj_first_str(obj, &["description", "overview"]),
        genres,
        listed_at: obj_first_str(obj, &["listed_at", "added_at", "watchlist_at"]),
        rank: obj
            .get("rank")
            .and_then(Value::as_i64)
            .filter(|&r| r >= 0)
            .and_then(|r| i32::try_from(r).ok()),
        release_date: obj_first_str(obj, &["release_date", "released"]),
    })
}

fn mdblist_image_url(value: &str, size: &str) -> Option<String> {
    if value.starts_with("https://") || value.starts_with("http://") {
        return Some(value.to_owned());
    }
    if value.starts_with('/') && !value.starts_with("//") {
        return build_image_url(Some(value), size);
    }
    None
}

fn parse_library_type(raw: &str) -> Option<MdbListItemType> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "movie" => Some(MdbListItemType::Movie),
        "show" | "series" | "tv" | "anime" => Some(MdbListItemType::Show),
        _ => None,
    }
}

fn extract_user_list_id(obj: &serde_json::Map<String, Value>) -> Option<i64> {
    obj.get("id")
        .and_then(Value::as_i64)
        .filter(|&id| id > 0)
        .or_else(|| {
            let ids = obj.get("ids")?.as_array()?;
            if ids.len() != 1 {
                return None;
            }
            ids[0]
                .as_i64()
                .or_else(|| ids[0].as_str()?.parse::<i64>().ok())
                .filter(|&id| id > 0)
        })
}

fn extract_next_offset(obj: &serde_json::Map<String, Value>) -> Option<u64> {
    let offset = obj.get("offset")?.as_u64()?;
    let limit = obj.get("limit")?.as_u64()?;
    let total = obj.get("total").and_then(Value::as_u64);
    let has_more = obj
        .get("has_more")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| total.is_some_and(|t| offset.saturating_add(limit) < t));
    if has_more && limit > 0 {
        Some(offset.saturating_add(limit))
    } else {
        None
    }
}

fn obj_str(obj: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn obj_first_str(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| obj_str(obj, k))
}
