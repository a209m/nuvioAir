//! Real-Debrid compatibility client (`visible_in_ui = false`, `ClientResolve` only).
//! Guarantees `finally`-style `DELETE /torrents/delete/{id}` cleanup whenever resolution
//! does not complete cleanly (matching `DebridProviderApis.kt:238-242`).

use nuvio_core::{API_RESPONSE_MAX_BYTES, AppError, redact_sensitive};
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use serde::Deserialize;

use crate::debrid::selectors::{RealDebridFileSelector, RealDebridTorrentFileDto};
use crate::debrid::{
    DebridResolveResult, build_magnet_uri, encode_form_value, encode_query_component,
    read_response_capped,
};
use crate::models::StreamItem;

pub const REAL_DEBRID_DEFAULT_BASE_URL: &str = "https://api.real-debrid.com/rest/1.0";

#[derive(Clone)]
pub struct RealDebridClient {
    http: reqwest::Client,
    base_url: String,
}

impl RealDebridClient {
    pub fn new(http: reqwest::Client) -> Self {
        Self::with_base_url(http, REAL_DEBRID_DEFAULT_BASE_URL)
    }

    pub fn with_base_url(http: reqwest::Client, base_url: impl Into<String>) -> Self {
        Self {
            http,
            base_url: base_url.into().trim_end_matches('/').to_owned(),
        }
    }

    pub async fn validate_api_key(&self, api_key: &str) -> Result<bool, AppError> {
        let resp = self
            .http
            .get(format!("{}/user", self.base_url))
            .bearer_auth(api_key.trim())
            .send()
            .await
            .map_err(|e| AppError::Network(redact_sensitive(&e.to_string())))?;
        Ok(resp.status().is_success())
    }

    pub async fn resolve_client_stream(
        &self,
        stream: &StreamItem,
        api_key: &str,
        season: Option<i32>,
        episode: Option<i32>,
    ) -> DebridResolveResult {
        let Some(resolve) = stream.client_resolve.as_ref() else {
            return DebridResolveResult::Error;
        };
        let Some(magnet) = build_magnet_uri(resolve) else {
            return DebridResolveResult::Stale;
        };

        let add_resp = match self
            .http
            .post(format!("{}/torrents/addMagnet", self.base_url))
            .bearer_auth(api_key.trim())
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(ACCEPT, "application/json")
            .body(format!("magnet={}", encode_form_value(&magnet)))
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => return DebridResolveResult::Error,
        };
        let add_status = add_resp.status().as_u16();
        let Ok((add_raw, add_truncated)) = read_response_capped(add_resp, API_RESPONSE_MAX_BYTES).await else {
            return DebridResolveResult::Error;
        };
        if add_truncated {
            return DebridResolveResult::Error;
        }
        let add_dto: Option<RealDebridAddTorrentDto> = serde_json::from_str(&add_raw).ok();
        let Some(torrent_id) = add_dto
            .filter(|_| (200..=299).contains(&add_status))
            .and_then(|d| d.id)
            .filter(|s| !s.trim().is_empty())
        else {
            return match add_status {
                401 | 403 => DebridResolveResult::Error,
                _ => DebridResolveResult::Stale,
            };
        };

        // Guard the active torrent ID so `DELETE /torrents/delete/{id}` fires on errors
        // AND if this future is cancelled/dropped mid-resolve (`finally` cleanup parity).
        let mut cleanup_guard = TorrentDeleteGuard {
            client: self.clone(),
            api_key: api_key.to_owned(),
            torrent_id: Some(torrent_id.clone()),
        };
        let result = self
            .complete_added_torrent(&torrent_id, resolve, api_key, season, episode)
            .await;

        if matches!(result, DebridResolveResult::Success { .. }) {
            cleanup_guard.disarm();
        } else {
            cleanup_guard.cleanup_now().await;
        }
        result
    }

    async fn complete_added_torrent(
        &self,
        torrent_id: &str,
        resolve: &crate::models::StreamClientResolve,
        api_key: &str,
        season: Option<i32>,
        episode: Option<i32>,
    ) -> DebridResolveResult {
        let info_before = match self.get_torrent_info(api_key, torrent_id).await {
            Ok(Some(dto)) => dto,
            Ok(None) => return DebridResolveResult::Stale,
            Err(_) => return DebridResolveResult::Error,
        };
        let files: Vec<RealDebridTorrentFileDto> = info_before
            .files
            .unwrap_or_default()
            .into_iter()
            .map(|f| RealDebridTorrentFileDto {
                id: f.id,
                path: f.path,
                bytes: f.bytes,
                selected: f.selected,
            })
            .collect();
        let selector = RealDebridFileSelector;
        let Some(file) = selector.select_file(&files, resolve, season, episode) else {
            return DebridResolveResult::Stale;
        };
        let Some(file_id) = file.id else {
            return DebridResolveResult::Stale;
        };

        let select_resp = match self
            .http
            .post(format!(
                "{}/torrents/selectFiles/{}",
                self.base_url,
                encode_query_component(torrent_id)
            ))
            .bearer_auth(api_key.trim())
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(ACCEPT, "application/json")
            .body(format!("files={file_id}"))
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => return DebridResolveResult::Error,
        };
        let select_status = select_resp.status().as_u16();
        if !((200..=299).contains(&select_status) || select_status == 202) {
            return DebridResolveResult::Stale;
        }

        let mut info_after = match self.get_torrent_info(api_key, torrent_id).await {
            Ok(Some(dto)) => dto,
            Ok(None) => return DebridResolveResult::Stale,
            Err(_) => return DebridResolveResult::Error,
        };
        const MAX_SELECT_POLL_ATTEMPTS: usize = 5;
        const SELECT_POLL_DELAY: std::time::Duration = std::time::Duration::from_millis(250);
        for attempt in 0..MAX_SELECT_POLL_ATTEMPTS {
            let status_lower = info_after
                .status
                .as_deref()
                .map(str::to_ascii_lowercase)
                .unwrap_or_default();
            if status_lower == "downloaded" {
                break;
            }
            if matches!(
                status_lower.as_str(),
                "magnet_error" | "error" | "virus" | "dead"
            ) || attempt + 1 == MAX_SELECT_POLL_ATTEMPTS
            {
                return DebridResolveResult::Stale;
            }
            tokio::time::sleep(SELECT_POLL_DELAY).await;
            info_after = match self.get_torrent_info(api_key, torrent_id).await {
                Ok(Some(dto)) => dto,
                Ok(None) => return DebridResolveResult::Stale,
                Err(_) => return DebridResolveResult::Error,
            };
        }
        if !info_after
            .status
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("downloaded"))
        {
            return DebridResolveResult::Stale;
        }
        let Some(link) = info_after
            .links
            .unwrap_or_default()
            .into_iter()
            .find(|l| !l.trim().is_empty())
        else {
            return DebridResolveResult::Stale;
        };

        let unrestrict_resp = match self
            .http
            .post(format!("{}/unrestrict/link", self.base_url))
            .bearer_auth(api_key.trim())
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(ACCEPT, "application/json")
            .body(format!("link={}", encode_form_value(&link)))
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => return DebridResolveResult::Error,
        };
        if !unrestrict_resp.status().is_success() {
            return DebridResolveResult::Stale;
        }
        let Ok((unrestrict_raw, unrestrict_truncated)) = read_response_capped(unrestrict_resp, API_RESPONSE_MAX_BYTES).await else {
            return DebridResolveResult::Error;
        };
        if unrestrict_truncated {
            return DebridResolveResult::Error;
        }
        let Ok(unrestrict) = serde_json::from_str::<RealDebridUnrestrictDto>(&unrestrict_raw) else {
            return DebridResolveResult::Stale;
        };
        match unrestrict.download.filter(|s| !s.trim().is_empty()) {
            Some(url) => DebridResolveResult::Success {
                url,
                filename: unrestrict
                    .filename
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| (!file.display_name().is_empty()).then(|| file.display_name())),
                video_size: unrestrict.filesize.or(file.bytes),
            },
            None => DebridResolveResult::Stale,
        }
    }

    async fn get_torrent_info(
        &self,
        api_key: &str,
        torrent_id: &str,
    ) -> Result<Option<RealDebridTorrentInfoDto>, AppError> {
        let resp = self
            .http
            .get(format!(
                "{}/torrents/info/{}",
                self.base_url,
                encode_query_component(torrent_id)
            ))
            .bearer_auth(api_key.trim())
            .header(ACCEPT, "application/json")
            .send()
            .await
            .map_err(|e| AppError::Network(redact_sensitive(&e.to_string())))?;
        if !resp.status().is_success() {
            return Ok(None);
        }
        let (raw, truncated) = read_response_capped(resp, API_RESPONSE_MAX_BYTES).await?;
        if truncated {
            return Err(AppError::Network(
                "Real-Debrid torrent info response exceeded size limit".to_owned(),
            ));
        }
        Ok(serde_json::from_str(&raw).ok())
    }

    pub async fn delete_torrent(&self, api_key: &str, torrent_id: &str) -> Result<bool, AppError> {
        let resp = self
            .http
            .delete(format!(
                "{}/torrents/delete/{}",
                self.base_url,
                encode_query_component(torrent_id)
            ))
            .bearer_auth(api_key.trim())
            .send()
            .await
            .map_err(|e| AppError::Network(redact_sensitive(&e.to_string())))?;
        Ok(resp.status().is_success())
    }
}

struct TorrentDeleteGuard {
    client: RealDebridClient,
    api_key: String,
    torrent_id: Option<String>,
}

impl TorrentDeleteGuard {
    fn disarm(&mut self) {
        self.torrent_id = None;
    }

    async fn cleanup_now(&mut self) {
        if let Some(id) = self.torrent_id.take() {
            let _ = self.client.delete_torrent(&self.api_key, &id).await;
        }
    }
}

impl Drop for TorrentDeleteGuard {
    fn drop(&mut self) {
        if let Some(id) = self.torrent_id.take() {
            let client = self.client.clone();
            let api_key = self.api_key.clone();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _ = tokio::time::timeout(
                        std::time::Duration::from_secs(5),
                        client.delete_torrent(&api_key, &id),
                    )
                    .await;
                });
            }
        }
    }
}

#[derive(Debug, Deserialize)]
struct RealDebridAddTorrentDto {
    id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RealDebridTorrentInfoDto {
    status: Option<String>,
    files: Option<Vec<RealDebridTorrentFileJson>>,
    links: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct RealDebridTorrentFileJson {
    id: Option<i64>,
    path: Option<String>,
    bytes: Option<u64>,
    selected: Option<i32>,
}

#[derive(Debug, Deserialize)]
struct RealDebridUnrestrictDto {
    filename: Option<String>,
    filesize: Option<u64>,
    download: Option<String>,
}
