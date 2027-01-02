//! TorBox API & Cloud Library client (`DebridApiClients.kt`, `LocalDebridService.kt`,
//! `TorboxCloudLibraryProviderApi.kt`).
//! - Alternative-hash alias re-query on `checkcached`.
//! - 3-endpoint cloud library (`torrents`, `usenet`, `webdl`) with `16 MiB` limit-halving retry.

use std::collections::{HashMap, HashSet};
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::task::Poll;

use nuvio_core::{AppError, redact_sensitive};
use reqwest::header::ACCEPT;
use serde::Deserialize;
use serde_json::Value;

use crate::debrid::selectors::{TorboxFileSelector, TorboxTorrentFileDto};
use crate::debrid::{
    CloudLibraryFile, CloudLibraryItem, CloudLibraryItemType, CloudLibraryPlaybackResult,
    DebridDeviceAuthorization, DebridDeviceTokenResult, DebridProviders, DebridResolveResult,
    LocalDebridCachedItem, build_magnet_uri, encode_query_component, is_playable_cloud_file,
    read_response_capped,
};
use crate::models::StreamItem;
use crate::servers::models::scrub_url_tokens;

pub const TORBOX_DEFAULT_BASE_URL: &str = "https://api.torbox.app";
pub const CLOUD_LIST_RESPONSE_MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_CLOUD_LIST_PAGES: usize = 100;
const TORBOX_ALIAS_MAX_CONCURRENCY: usize = 6;

#[derive(Clone)]
pub struct TorboxClient {
    http: reqwest::Client,
    base_url: String,
    max_cloud_response_bytes: usize,
}

impl TorboxClient {
    pub fn new(http: reqwest::Client) -> Self {
        Self::with_base_url(http, TORBOX_DEFAULT_BASE_URL)
    }

    pub fn with_base_url(http: reqwest::Client, base_url: impl Into<String>) -> Self {
        Self {
            http,
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            max_cloud_response_bytes: CLOUD_LIST_RESPONSE_MAX_BYTES,
        }
    }

    pub fn with_max_cloud_response_bytes(mut self, max_bytes: usize) -> Self {
        self.max_cloud_response_bytes = max_bytes.max(1);
        self
    }

    pub async fn validate_api_key(&self, api_key: &str) -> Result<bool, AppError> {
        let resp = self
            .http
            .get(format!("{}/v1/api/user/me", self.base_url))
            .bearer_auth(api_key.trim())
            .send()
            .await
            .map_err(|e| AppError::Network(redact_sensitive(&e.to_string())))?;
        Ok(resp.status().is_success())
    }

    pub async fn start_device_auth(&self, app_name: &str) -> Result<DebridDeviceAuthorization, AppError> {
        let url = format!(
            "{}/v1/api/user/auth/device/start?app={}",
            self.base_url,
            encode_query_component(app_name)
        );
        let resp = self
            .http
            .get(url)
            .header(ACCEPT, "application/json")
            .send()
            .await
            .map_err(|e| AppError::Network(redact_sensitive(&e.to_string())))?;
        let status = resp.status().as_u16();
        let (raw, truncated) = read_response_capped(resp, self.max_cloud_response_bytes).await?;
        if truncated {
            return Err(AppError::Network(
                "Torbox device auth response exceeded size limit".to_owned(),
            ));
        }
        let env: TorboxEnvelope<TorboxDeviceAuthDto> = serde_json::from_str(&raw)?;
        if !(200..=299).contains(&status) || env.success == Some(false) {
            return Err(AppError::Http {
                status,
                message: scrub_url_tokens(
                    &env.detail
                        .or(env.error)
                        .unwrap_or_else(|| "torbox device auth failed".to_owned()),
                ),
            });
        }
        let d = env
            .data
            .ok_or_else(|| AppError::InvalidArgument("torbox device auth missing data".to_owned()))?;
        let device_code = d.device_code.filter(|s| !s.trim().is_empty())
            .ok_or_else(|| AppError::InvalidArgument("torbox missing device_code".to_owned()))?;
        let user_code = d.code.filter(|s| !s.trim().is_empty())
            .ok_or_else(|| AppError::InvalidArgument("torbox missing code".to_owned()))?;
        let verification_url = d.verification_url.filter(|s| !s.trim().is_empty())
            .ok_or_else(|| AppError::InvalidArgument("torbox missing verification_url".to_owned()))?;
        Ok(DebridDeviceAuthorization {
            provider_id: DebridProviders::TORBOX.id.to_owned(),
            device_code,
            user_code,
            friendly_verification_url: d
                .friendly_verification_url
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| verification_url.clone()),
            verification_url,
            interval_seconds: d.interval.unwrap_or(5).max(1),
            expires_at: d.expires_at.filter(|s| !s.trim().is_empty()),
        })
    }

    pub async fn redeem_device_auth(&self, device_code: &str) -> Result<DebridDeviceTokenResult, AppError> {
        let code = device_code.trim();
        if code.is_empty() {
            return Ok(DebridDeviceTokenResult::Failed(None));
        }
        let body = serde_json::json!({ "device_code": code });
        let resp = self
            .http
            .post(format!("{}/v1/api/user/auth/device/token", self.base_url))
            .header(ACCEPT, "application/json")
            .json(&body)
            .send()
            .await
            .map_err(|e| AppError::Network(redact_sensitive(&e.to_string())))?;
        let status = resp.status().as_u16();
        let (raw, truncated) = read_response_capped(resp, self.max_cloud_response_bytes).await?;
        if truncated {
            return Err(AppError::Network(
                "Torbox device token response exceeded size limit".to_owned(),
            ));
        }
        let env: Option<TorboxEnvelope<TorboxDeviceTokenDto>> = serde_json::from_str(&raw).ok();
        if let Some(ref e) = env
            && (200..=299).contains(&status)
            && e.success != Some(false)
            && let Some(token) = e.data.as_ref().and_then(|d| d.access_token.as_deref()).filter(|s| !s.trim().is_empty())
        {
            return Ok(DebridDeviceTokenResult::Authorized {
                access_token: token.to_owned(),
            });
        }
        let err_code = env
            .as_ref()
            .and_then(|e| e.error.as_deref())
            .map(|s| s.trim().to_ascii_uppercase())
            .unwrap_or_default();
        let detail_lower = env
            .as_ref()
            .and_then(|e| e.detail.as_deref())
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default();
        if matches!(
            err_code.as_str(),
            "AUTH_PENDING" | "PENDING" | "DEVICE_CODE_PENDING" | "AUTHORIZATION_PENDING" | "NOT_AUTHORIZED"
        ) || detail_lower.contains("pending")
            || detail_lower.contains("not authorized")
            || detail_lower.contains("not been used")
            || detail_lower.contains("not used yet")
            || detail_lower.contains("scan the code")
            || matches!(status, 404 | 409 | 425)
        {
            Ok(DebridDeviceTokenResult::Pending)
        } else if matches!(
            err_code.as_str(),
            "EXPIRED" | "TOKEN_EXPIRED" | "DEVICE_CODE_EXPIRED" | "EXPIRED_TOKEN"
        ) || detail_lower.contains("expired")
            || status == 410
        {
            Ok(DebridDeviceTokenResult::Expired)
        } else {
            Ok(DebridDeviceTokenResult::Failed(
                env.and_then(|e| e.detail.or(e.error))
                    .map(|s| scrub_url_tokens(&s)),
            ))
        }
    }

    async fn check_cached_raw(
        &self,
        api_key: &str,
        hashes: &[String],
    ) -> Result<Option<HashMap<String, LocalDebridCachedItem>>, AppError> {
        let body = serde_json::json!({ "hashes": hashes });
        let resp = self
            .http
            .post(format!("{}/v1/api/torrents/checkcached?format=object", self.base_url))
            .bearer_auth(api_key.trim())
            .header(ACCEPT, "application/json")
            .json(&body)
            .send()
            .await
            .map_err(|e| AppError::Network(redact_sensitive(&e.to_string())))?;
        let status = resp.status();
        let (raw, truncated) = read_response_capped(resp, self.max_cloud_response_bytes).await?;
        if truncated {
            return Err(AppError::Network(
                "Torbox checkcached response exceeded size limit".to_owned(),
            ));
        }
        let env: Option<TorboxEnvelope<HashMap<String, TorboxCachedItemDto>>> =
            serde_json::from_str(&raw).ok();
        if !status.is_success() || env.as_ref().is_some_and(|e| e.success == Some(false)) {
            return Ok(None);
        }
        let mapped = env
            .and_then(|e| e.data)
            .unwrap_or_default()
            .into_iter()
            .map(|(k, v)| {
                (
                    k.to_ascii_lowercase(),
                    LocalDebridCachedItem {
                        name: v.name,
                        size: v.size,
                    },
                )
            })
            .collect();
        Ok(Some(mapped))
    }

    /// Checks instant cache availability on TorBox with alternative-hash alias re-query.
    pub async fn check_cached(
        &self,
        api_key: &str,
        hashes: &[String],
    ) -> Result<Option<HashMap<String, LocalDebridCachedItem>>, AppError> {
        let mut normalized = Vec::new();
        let mut seen = HashSet::new();
        for h in hashes {
            let n = h.trim().to_ascii_lowercase();
            if !n.is_empty() && seen.insert(n.clone()) {
                normalized.push(n);
            }
        }
        if normalized.is_empty() {
            return Ok(Some(HashMap::new()));
        }
        let Some(initial) = self.check_cached_raw(api_key, &normalized).await? else {
            return Ok(None);
        };
        let resolved = resolve_torbox_alias_matches(initial, &normalized, |single_hash| {
            let client = self.clone();
            let key = api_key.to_owned();
            async move {
                client
                    .check_cached_raw(&key, &[single_hash])
                    .await
                    .ok()
                    .flatten()
            }
        })
        .await;
        Ok(Some(resolved))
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

        let Some((boundary, mp_body)) = build_createtorrent_multipart(&magnet) else {
            return DebridResolveResult::Error;
        };
        let create_resp = match self
            .http
            .post(format!("{}/v1/api/torrents/createtorrent", self.base_url))
            .bearer_auth(api_key.trim())
            .header(ACCEPT, "application/json")
            .header("Content-Type", format!("multipart/form-data; boundary={boundary}"))
            .body(mp_body)
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => return DebridResolveResult::Error,
        };
        let create_status = create_resp.status().as_u16();
        let Ok((create_raw, create_truncated)) = read_response_capped(create_resp, self.max_cloud_response_bytes).await else {
            return DebridResolveResult::Error;
        };
        if create_truncated {
            return DebridResolveResult::Error;
        }
        let create_env: Option<TorboxEnvelope<TorboxCreateTorrentDataDto>> =
            serde_json::from_str(&create_raw).ok();
        let Some(torrent_id) = create_env
            .filter(|e| e.success != Some(false))
            .and_then(|e| e.data)
            .and_then(|d| d.torrent_id.or(d.id))
        else {
            return match create_status {
                401 | 403 => DebridResolveResult::Error,
                409 => DebridResolveResult::NotCached,
                _ => DebridResolveResult::Stale,
            };
        };

        let info_resp = match self
            .http
            .get(format!(
                "{}/v1/api/torrents/mylist?id={torrent_id}&bypass_cache=true",
                self.base_url
            ))
            .bearer_auth(api_key.trim())
            .header(ACCEPT, "application/json")
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => return DebridResolveResult::Error,
        };
        if !info_resp.status().is_success() {
            return DebridResolveResult::Stale;
        }
        let Ok((info_raw, info_truncated)) = read_response_capped(info_resp, self.max_cloud_response_bytes).await else {
            return DebridResolveResult::Error;
        };
        if info_truncated {
            return DebridResolveResult::Error;
        }
        let Ok(info_env) = serde_json::from_str::<TorboxEnvelope<TorboxTorrentDataDto>>(&info_raw) else {
            return DebridResolveResult::Stale;
        };
        let files: Vec<TorboxTorrentFileDto> = info_env
            .data
            .and_then(|d| d.files)
            .unwrap_or_default()
            .into_iter()
            .map(|f| TorboxTorrentFileDto {
                id: f.id,
                name: f.name,
                short_name: f.short_name,
                absolute_path: f.absolute_path,
                mime_type: f.mime_type,
                size: f.size,
            })
            .collect();

        let selector = TorboxFileSelector;
        let Some(file) = selector.select_file(&files, resolve, season, episode) else {
            return DebridResolveResult::Stale;
        };
        let Some(file_id) = file.id else {
            return DebridResolveResult::Stale;
        };

        // TorBox's `requestdl` endpoint requires `?token=` (does not accept Bearer alone);
        // keep Bearer alongside and scrub all error/log URLs.
        let dl_url = format!(
            "{}/v1/api/torrents/requestdl?token={}&torrent_id={torrent_id}&file_id={file_id}&zip_link=false&redirect=false&append_name=false",
            self.base_url,
            encode_query_component(api_key.trim())
        );
        let dl_resp = match self
            .http
            .get(dl_url)
            .bearer_auth(api_key.trim())
            .header(ACCEPT, "application/json")
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => return DebridResolveResult::Error,
        };
        if !dl_resp.status().is_success() {
            return DebridResolveResult::Stale;
        }
        let Ok((dl_raw, dl_truncated)) = read_response_capped(dl_resp, self.max_cloud_response_bytes).await else {
            return DebridResolveResult::Error;
        };
        if dl_truncated {
            return DebridResolveResult::Error;
        }
        let Ok(dl_env) = serde_json::from_str::<TorboxEnvelope<String>>(&dl_raw) else {
            return DebridResolveResult::Stale;
        };
        match dl_env.data.filter(|s| !s.trim().is_empty()) {
            Some(url) => DebridResolveResult::Success {
                url,
                filename: (!file.display_name().is_empty()).then(|| file.display_name()),
                video_size: file.size,
            },
            None => DebridResolveResult::Stale,
        }
    }

    /// Lists all 3 TorBox cloud library endpoints (`torrents`, `usenet`, `webdl`)
    /// with `16 MiB` limit-halving retry on oversized/truncated JSON pages.
    pub async fn list_cloud_items(&self, api_key: &str) -> Result<Vec<CloudLibraryItem>, AppError> {
        let mut all = Vec::new();
        for (kind, item_type) in [
            ("torrents", CloudLibraryItemType::Torrent),
            ("usenet", CloudLibraryItemType::Usenet),
            ("webdl", CloudLibraryItemType::WebDownload),
        ] {
            let items = self.list_cloud_kind(api_key, kind, item_type).await?;
            all.extend(items);
        }
        Ok(all)
    }

    pub async fn list_cloud_kind(
        &self,
        api_key: &str,
        kind: &str,
        item_type: CloudLibraryItemType,
    ) -> Result<Vec<CloudLibraryItem>, AppError> {
        let mut items = Vec::new();
        let mut seen_ids = HashSet::new();
        let mut offset: usize = 0;
        let mut limit: usize = 100;
        let mut pages: usize = 0;

        loop {
            let url = format!(
                "{}/v1/api/{kind}/mylist?offset={offset}&limit={limit}",
                self.base_url
            );
            let resp = self
                .http
                .get(url)
                .bearer_auth(api_key.trim())
                .header(ACCEPT, "application/json")
                .send()
                .await
                .map_err(|e| AppError::Network(redact_sensitive(&e.to_string())))?;
            let status = resp.status();
            let (raw, truncated) = read_response_capped(resp, self.max_cloud_response_bytes).await?;

            if status.is_success() && truncated {
                if limit <= 1 {
                    return Err(AppError::Network(
                        "Torbox cloud item exceeds the response size limit.".to_owned(),
                    ));
                }
                limit = (limit / 2).max(1);
                continue;
            }

            if !status.is_success() {
                return Err(AppError::Http {
                    status: status.as_u16(),
                    message: format!("Torbox {kind} request failed (HTTP {status})"),
                });
            }

            let env: TorboxEnvelope<Vec<TorboxCloudItemDto>> = serde_json::from_str(&raw)?;
            if env.success == Some(false) {
                return Err(AppError::Network(
                    env.detail
                        .or(env.error)
                        .map(|s| scrub_url_tokens(&s))
                        .unwrap_or_else(|| format!("Torbox {kind} returned success=false")),
                ));
            }
            let page = env.data.unwrap_or_default();
            let page_len = page.len();
            if page_len == 0 {
                break;
            }
            let mut added_unique = 0usize;
            for dto in page {
                if let Some(mapped) = dto.into_cloud_item(item_type)
                    && seen_ids.insert(mapped.id.clone())
                {
                    items.push(mapped);
                    added_unique += 1;
                }
            }
            pages += 1;
            if pages >= MAX_CLOUD_LIST_PAGES || page_len < limit || added_unique == 0 {
                break;
            }
            offset = offset.saturating_add(page_len);
        }
        Ok(items)
    }

    pub async fn request_cloud_download_link(
        &self,
        api_key: &str,
        item: &CloudLibraryItem,
        file: &CloudLibraryFile,
    ) -> CloudLibraryPlaybackResult {
        if !file.playable {
            return CloudLibraryPlaybackResult::NotPlayable;
        }
        let (kind, id_param) = match item.item_type {
            CloudLibraryItemType::Torrent => ("torrents", "torrent_id"),
            CloudLibraryItemType::Usenet => ("usenet", "usenet_id"),
            CloudLibraryItemType::WebDownload => ("webdl", "web_id"),
            CloudLibraryItemType::File => return CloudLibraryPlaybackResult::Failed(None),
        };
        // TorBox's `requestdl` endpoint requires `?token=` (does not accept Bearer alone);
        // keep Bearer alongside and scrub all error/log URLs.
        let mut url = format!(
            "{}/v1/api/{kind}/requestdl?token={}&{id_param}={}",
            self.base_url,
            encode_query_component(api_key.trim()),
            encode_query_component(&item.id)
        );
        if let Some(fid) = file.id.as_deref().filter(|s| !s.trim().is_empty()) {
            url.push_str("&file_id=");
            url.push_str(&encode_query_component(fid));
        }
        url.push_str("&zip_link=false&redirect=false&append_name=false");
        let resp = match self
            .http
            .get(url)
            .bearer_auth(api_key.trim())
            .header(ACCEPT, "application/json")
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                return CloudLibraryPlaybackResult::Failed(Some(scrub_url_tokens(&e.to_string())));
            }
        };
        if !resp.status().is_success() {
            return CloudLibraryPlaybackResult::Failed(Some(format!("HTTP {}", resp.status())));
        }
        let Ok((raw, truncated)) = read_response_capped(resp, self.max_cloud_response_bytes).await else {
            return CloudLibraryPlaybackResult::Failed(None);
        };
        if truncated {
            return CloudLibraryPlaybackResult::Failed(Some(
                "Torbox response exceeded size limit".to_owned(),
            ));
        }
        let Ok(env) = serde_json::from_str::<TorboxEnvelope<String>>(&raw) else {
            return CloudLibraryPlaybackResult::Failed(None);
        };
        if env.success == Some(false) {
            return CloudLibraryPlaybackResult::Failed(
                env.detail.or(env.error).map(|s| scrub_url_tokens(&s)),
            );
        }
        match env.data.filter(|s| !s.trim().is_empty()) {
            Some(link) => CloudLibraryPlaybackResult::Success {
                url: link,
                filename: (!file.name.is_empty()).then(|| file.name.clone()),
                video_size_bytes: file.size_bytes,
            },
            None => CloudLibraryPlaybackResult::Failed(None),
        }
    }
}

/// TorBox alternative-hash alias reconciliation matching `LocalDebridService.kt:104-137`.
/// - If all returned keys are already in `requested_hashes`, returns map as-is.
/// - If exactly 1 hash was requested, maps the returned canonical entry directly to that hash.
/// - Otherwise re-queries every unmatched hash individually in parallel.
pub async fn resolve_torbox_alias_matches<F, Fut>(
    cached: HashMap<String, LocalDebridCachedItem>,
    requested_hashes: &[String],
    fetch_single: F,
) -> HashMap<String, LocalDebridCachedItem>
where
    F: Fn(String) -> Fut + Send + Sync,
    Fut: Future<Output = Option<HashMap<String, LocalDebridCachedItem>>> + Send,
{
    let requested_set: HashSet<&str> = requested_hashes.iter().map(String::as_str).collect();
    if cached.keys().all(|k| requested_set.contains(k.as_str())) {
        return cached;
    }
    if requested_hashes.len() == 1 {
        if let Some((_, item)) = cached.into_iter().next() {
            let mut single = HashMap::new();
            single.insert(requested_hashes[0].clone(), item);
            return single;
        }
        return HashMap::new();
    }

    let mut resolved = cached;
    let missing: Vec<String> = requested_hashes
        .iter()
        .filter(|h| !resolved.contains_key(h.as_str()))
        .cloned()
        .collect();

    let semaphore = tokio::sync::Semaphore::new(TORBOX_ALIAS_MAX_CONCURRENCY);
    let mut handles = Vec::with_capacity(missing.len());
    for hash in missing {
        let sem = &semaphore;
        let fetch = &fetch_single;
        handles.push(async move {
            let Ok(_permit) = sem.acquire().await else {
                return (hash, None);
            };
            let item = fetch(hash.clone()).await.and_then(|m| m.into_values().next());
            (hash, item)
        });
    }
    for (hash, item) in join_all_simple(handles).await {
        if let Some(entry) = item {
            resolved.insert(hash, entry);
        }
    }
    resolved
}

/// Builds a TorBox `createtorrent` multipart body with a random 128-bit hex boundary,
/// stripping CRLF from `magnet` and rejecting inputs containing the boundary.
pub fn build_createtorrent_multipart(magnet: &str) -> Option<(String, String)> {
    let clean_magnet: String = magnet.chars().filter(|&c| c != '\r' && c != '\n').collect();
    let boundary = format!("NuvioDebrid{:032x}", rand::random::<u128>());
    if clean_magnet.contains(&boundary) {
        return None;
    }
    let body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"magnet\"\r\n\r\n{clean_magnet}\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"add_only_if_cached\"\r\n\r\ntrue\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"allow_zip\"\r\n\r\nfalse\r\n\
         --{boundary}--\r\n"
    );
    Some((boundary, body))
}

async fn join_all_simple<Fut: Future>(futs: Vec<Fut>) -> Vec<Fut::Output> {
    enum JoinSlot<F: Future> {
        Pending(Pin<Box<F>>),
        Done(Option<F::Output>),
    }
    let mut slots: Vec<JoinSlot<Fut>> = futs
        .into_iter()
        .map(|f| JoinSlot::Pending(Box::pin(f)))
        .collect();
    poll_fn(|cx| {
        let mut all_done = true;
        for slot in &mut slots {
            if let JoinSlot::Pending(fut) = slot {
                match fut.as_mut().poll(cx) {
                    Poll::Ready(val) => *slot = JoinSlot::Done(Some(val)),
                    Poll::Pending => all_done = false,
                }
            }
        }
        if all_done {
            let out = slots
                .iter_mut()
                .filter_map(|slot| match slot {
                    JoinSlot::Done(opt) => opt.take(),
                    JoinSlot::Pending(_) => None,
                })
                .collect();
            Poll::Ready(out)
        } else {
            Poll::Pending
        }
    })
    .await
}

#[derive(Debug, Deserialize)]
struct TorboxEnvelope<T> {
    success: Option<bool>,
    data: Option<T>,
    error: Option<String>,
    detail: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TorboxDeviceAuthDto {
    device_code: Option<String>,
    code: Option<String>,
    verification_url: Option<String>,
    friendly_verification_url: Option<String>,
    interval: Option<u64>,
    expires_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TorboxDeviceTokenDto {
    access_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TorboxCachedItemDto {
    name: Option<String>,
    size: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct TorboxCreateTorrentDataDto {
    torrent_id: Option<i64>,
    id: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct TorboxTorrentDataDto {
    files: Option<Vec<TorboxTorrentFileJson>>,
}

#[derive(Debug, Deserialize)]
struct TorboxTorrentFileJson {
    id: Option<i64>,
    name: Option<String>,
    short_name: Option<String>,
    absolute_path: Option<String>,
    #[serde(rename = "mimetype")]
    mime_type: Option<String>,
    size: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct TorboxCloudItemDto {
    id: Option<Value>,
    hash: Option<String>,
    name: Option<String>,
    status: Option<String>,
    state: Option<String>,
    download_state: Option<String>,
    progress: Option<f64>,
    download_progress: Option<f64>,
    size: Option<u64>,
    total_size: Option<u64>,
    files: Option<Vec<TorboxCloudFileDto>>,
}

#[derive(Debug, Deserialize)]
struct TorboxCloudFileDto {
    id: Option<Value>,
    name: Option<String>,
    short_name: Option<String>,
    absolute_path: Option<String>,
    #[serde(rename = "mimetype")]
    mime_type: Option<String>,
    #[serde(rename = "mime_type")]
    mime_type_alt: Option<String>,
    size: Option<u64>,
}

impl TorboxCloudItemDto {
    fn into_cloud_item(self, item_type: CloudLibraryItemType) -> Option<CloudLibraryItem> {
        let item_id = scalar_string(self.id.as_ref())
            .or_else(|| self.hash.map(|h| h.trim().to_owned()).filter(|s| !s.is_empty()))?;
        let item_name = self
            .name
            .map(|n| n.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| item_id.clone());
        let files: Vec<CloudLibraryFile> = self
            .files
            .unwrap_or_default()
            .into_iter()
            .filter_map(|f| f.into_cloud_file())
            .collect();
        let files_size: Option<u64> = files
            .iter()
            .filter_map(|f| f.size_bytes)
            .reduce(u64::saturating_add);
        let status = [self.status, self.download_state, self.state]
            .into_iter()
            .flatten()
            .find(|s| !s.trim().is_empty());
        let progress = self
            .progress
            .or(self.download_progress)
            .map(|p| if p > 1.0 { (p / 100.0) as f32 } else { p as f32 }.clamp(0.0, 1.0));
        Some(CloudLibraryItem {
            provider_id: DebridProviders::TORBOX.id.to_owned(),
            provider_name: DebridProviders::TORBOX.display_name.to_owned(),
            id: item_id,
            item_type,
            name: item_name,
            status,
            size_bytes: self.size.or(self.total_size).or(files_size),
            progress_fraction: progress,
            files,
        })
    }
}

impl TorboxCloudFileDto {
    fn into_cloud_file(self) -> Option<CloudLibraryFile> {
        let name = [self.short_name, self.name, self.absolute_path]
            .into_iter()
            .flatten()
            .map(|s| s.trim().to_owned())
            .find(|s| !s.is_empty())?;
        let basename = name
            .rsplit('/')
            .next()
            .unwrap_or(&name)
            .rsplit('\\')
            .next()
            .unwrap_or(&name)
            .to_owned();
        let fid = scalar_string(self.id.as_ref());
        let mime = self
            .mime_type
            .filter(|s| !s.trim().is_empty())
            .or_else(|| self.mime_type_alt.filter(|s| !s.trim().is_empty()));
        let playable = fid.is_some() && is_playable_cloud_file(&basename, mime.as_deref());
        Some(CloudLibraryFile {
            id: fid,
            name: basename,
            size_bytes: self.size,
            mime_type: mime,
            playable,
            playback_url: None,
        })
    }
}

fn scalar_string(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn resolve_torbox_alias_matches_bounds_concurrency() {
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let mut initial = HashMap::new();
        initial.insert(
            "canonical".to_owned(),
            LocalDebridCachedItem {
                name: Some("Show".to_owned()),
                size: Some(1),
            },
        );
        let requested: Vec<String> = (0..18).map(|i| format!("h{i}")).collect();
        let active_ref = Arc::clone(&active);
        let peak_ref = Arc::clone(&peak);
        let resolved = resolve_torbox_alias_matches(initial, &requested, |h| {
            let active = Arc::clone(&active_ref);
            let peak = Arc::clone(&peak_ref);
            async move {
                let now = active.fetch_add(1, Ordering::AcqRel) + 1;
                peak.fetch_max(now, Ordering::AcqRel);
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                active.fetch_sub(1, Ordering::AcqRel);
                let mut m = HashMap::new();
                m.insert(
                    h,
                    LocalDebridCachedItem {
                        name: Some("Ok".to_owned()),
                        size: Some(2),
                    },
                );
                Some(m)
            }
        })
        .await;
        assert_eq!(resolved.len(), 19);
        let max_seen = peak.load(Ordering::Acquire);
        assert!(
            (2..=TORBOX_ALIAS_MAX_CONCURRENCY).contains(&max_seen),
            "expected peak concurrency in 2..={TORBOX_ALIAS_MAX_CONCURRENCY}, got {max_seen}"
        );
    }

    #[tokio::test]
    async fn list_cloud_kind_dedups_and_caps_pages() {
        // Test 1: repeated duplicate full page stops immediately after 2nd page (0 new unique IDs).
        let dup_hits = Arc::new(AtomicUsize::new(0));
        let dup_hits_srv = Arc::clone(&dup_hits);
        let dup_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dup_addr = dup_listener.local_addr().unwrap();
        let dup_srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = dup_listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf).await;
                dup_hits_srv.fetch_add(1, Ordering::SeqCst);
                let page: Vec<Value> = (0..100)
                    .map(|i| serde_json::json!({ "id": i, "name": format!("item-{i}"), "files": [] }))
                    .collect();
                let body = serde_json::json!({ "success": true, "data": page }).to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        nuvio_core::ensure_rustls_ring_provider();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let client = TorboxClient::with_base_url(http.clone(), format!("http://{dup_addr}"));
        let items = client
            .list_cloud_kind("tok", "torrents", CloudLibraryItemType::Torrent)
            .await
            .unwrap();
        assert_eq!(items.len(), 100);
        assert_eq!(dup_hits.load(Ordering::SeqCst), 2);
        dup_srv.abort();

        // Test 2: unique endless pages stop at MAX_CLOUD_LIST_PAGES.
        let cap_hits = Arc::new(AtomicUsize::new(0));
        let cap_hits_srv = Arc::clone(&cap_hits);
        let cap_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cap_addr = cap_listener.local_addr().unwrap();
        let cap_srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = cap_listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let page_no = cap_hits_srv.fetch_add(1, Ordering::SeqCst);
                let base = page_no * 100;
                let page: Vec<Value> = (0..100)
                    .map(|i| serde_json::json!({ "id": base + i, "name": format!("item-{}", base + i), "files": [] }))
                    .collect();
                let body = serde_json::json!({ "success": true, "data": page }).to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        let cap_client = TorboxClient::with_base_url(http, format!("http://{cap_addr}"));
        let capped = cap_client
            .list_cloud_kind("tok", "torrents", CloudLibraryItemType::Torrent)
            .await
            .unwrap();
        assert_eq!(cap_hits.load(Ordering::SeqCst), MAX_CLOUD_LIST_PAGES);
        assert_eq!(capped.len(), MAX_CLOUD_LIST_PAGES * 100);
        cap_srv.abort();
    }
}
