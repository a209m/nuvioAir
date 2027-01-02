//! Premiumize API & folder-grouped Cloud Library client
//! (`DebridApiClients.kt`, `DebridProviderApis.kt`, `PremiumizeCloudLibraryProviderApi.kt`).

use std::collections::{BTreeMap, HashMap, HashSet};

use nuvio_core::{API_RESPONSE_MAX_BYTES, AppError, redact_sensitive};
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use serde::Deserialize;
use serde_json::Value;

use crate::debrid::selectors::{PremiumizeDirectDownloadFileDto, PremiumizeDirectDownloadFileSelector};
use crate::debrid::{
    CloudLibraryFile, CloudLibraryItem, CloudLibraryItemType, CloudLibraryPlaybackResult,
    DebridDeviceAuthorization, DebridDeviceTokenResult, DebridProviders, DebridResolveResult,
    LocalDebridCachedItem, build_magnet_uri, encode_form_value, encode_query_component,
    is_playable_cloud_file, read_response_capped,
};
use crate::models::StreamItem;

pub const PREMIUMIZE_DEFAULT_BASE_URL: &str = "https://www.premiumize.me";

#[derive(Clone)]
pub struct PremiumizeClient {
    http: reqwest::Client,
    base_url: String,
    client_id: String,
}

impl PremiumizeClient {
    pub fn new(http: reqwest::Client, client_id: impl Into<String>) -> Self {
        Self::with_base_url(http, PREMIUMIZE_DEFAULT_BASE_URL, client_id)
    }

    pub fn with_base_url(
        http: reqwest::Client,
        base_url: impl Into<String>,
        client_id: impl Into<String>,
    ) -> Self {
        Self {
            http,
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            client_id: client_id.into().trim().to_owned(),
        }
    }

    pub async fn validate_api_key(&self, api_key: &str) -> Result<bool, AppError> {
        let resp = self
            .http
            .get(format!("{}/api/account/info", self.base_url))
            .bearer_auth(api_key.trim())
            .header(ACCEPT, "application/json")
            .send()
            .await
            .map_err(|e| AppError::Network(redact_sensitive(&e.to_string())))?;
        if !resp.status().is_success() {
            return Ok(false);
        }
        let (raw, truncated) = read_response_capped(resp, API_RESPONSE_MAX_BYTES).await?;
        if truncated {
            return Err(AppError::Network(
                "Premiumize account info response exceeded size limit".to_owned(),
            ));
        }
        let dto: Option<PremiumizeAccountInfoDto> = serde_json::from_str(&raw).ok();
        Ok(dto
            .and_then(|d| d.status)
            .is_some_and(|s| s.eq_ignore_ascii_case("success")))
    }

    pub async fn start_device_auth(&self) -> Result<DebridDeviceAuthorization, AppError> {
        if self.client_id.is_empty() {
            return Err(AppError::InvalidArgument(
                "Premiumize sign-in is missing PREMIUMIZE_CLIENT_ID".to_owned(),
            ));
        }
        let body = form_body(&[
            ("response_type", "device_code"),
            ("client_id", &self.client_id),
        ]);
        let resp = self
            .http
            .post(format!("{}/token", self.base_url))
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(ACCEPT, "application/json")
            .body(body)
            .send()
            .await
            .map_err(|e| AppError::Network(redact_sensitive(&e.to_string())))?;
        let status = resp.status();
        let (raw, truncated) = read_response_capped(resp, API_RESPONSE_MAX_BYTES).await?;
        if truncated {
            return Err(AppError::Network(
                "Premiumize device auth response exceeded size limit".to_owned(),
            ));
        }
        if !status.is_success() {
            return Err(AppError::Http {
                status: status.as_u16(),
                message: "Premiumize device auth failed".to_owned(),
            });
        }
        let d: PremiumizeDeviceAuthDto = serde_json::from_str(&raw)?;
        let device_code = d.device_code.filter(|s| !s.trim().is_empty())
            .ok_or_else(|| AppError::InvalidArgument("missing device_code".to_owned()))?;
        let user_code = d.user_code.filter(|s| !s.trim().is_empty())
            .ok_or_else(|| AppError::InvalidArgument("missing user_code".to_owned()))?;
        let verification_url = d.verification_uri.filter(|s| !s.trim().is_empty())
            .ok_or_else(|| AppError::InvalidArgument("missing verification_uri".to_owned()))?;
        Ok(DebridDeviceAuthorization {
            provider_id: DebridProviders::PREMIUMIZE.id.to_owned(),
            device_code,
            user_code,
            friendly_verification_url: d
                .verification_uri_complete
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| verification_url.clone()),
            verification_url,
            interval_seconds: d.interval.unwrap_or(5).max(1),
            expires_at: d.expires_in.filter(|&e| e > 0).map(|e| format!("{e}s")),
        })
    }

    pub async fn redeem_device_auth(&self, device_code: &str) -> Result<DebridDeviceTokenResult, AppError> {
        if self.client_id.is_empty() {
            return Err(AppError::InvalidArgument(
                "Premiumize sign-in is missing PREMIUMIZE_CLIENT_ID".to_owned(),
            ));
        }
        let body = form_body(&[
            ("grant_type", "device_code"),
            ("code", device_code.trim()),
            ("client_id", &self.client_id),
        ]);
        let resp = self
            .http
            .post(format!("{}/token", self.base_url))
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(ACCEPT, "application/json")
            .body(body)
            .send()
            .await
            .map_err(|e| AppError::Network(redact_sensitive(&e.to_string())))?;
        let status = resp.status().as_u16();
        let (raw, truncated) = read_response_capped(resp, API_RESPONSE_MAX_BYTES).await?;
        if truncated {
            return Err(AppError::Network(
                "Premiumize device token response exceeded size limit".to_owned(),
            ));
        }
        let dto: Option<PremiumizeDeviceTokenDto> = serde_json::from_str(&raw).ok();
        if (200..=299).contains(&status)
            && let Some(token) = dto
                .as_ref()
                .and_then(|d| d.access_token.as_deref())
                .filter(|s| !s.trim().is_empty())
        {
            return Ok(DebridDeviceTokenResult::Authorized {
                access_token: token.to_owned(),
            });
        }
        let err = dto.as_ref().and_then(|d| d.error.as_deref()).unwrap_or("").to_ascii_lowercase();
        match err.as_str() {
            "authorization_pending" | "slow_down" => Ok(DebridDeviceTokenResult::Pending),
            "invalid_grant" | "expired_token" => Ok(DebridDeviceTokenResult::Expired),
            "access_denied" => Ok(DebridDeviceTokenResult::Failed(
                dto.and_then(|d| d.error_description)
                    .map(|msg| truncate_chars_safe(&redact_sensitive(&msg), 200)),
            )),
            "" if status == 400 => Ok(DebridDeviceTokenResult::Pending),
            _ => {
                let safe_raw = truncate_chars_safe(&redact_sensitive(&raw), 200);
                Ok(DebridDeviceTokenResult::Failed(
                    dto.and_then(|d| d.error_description.or(d.error))
                        .map(|msg| truncate_chars_safe(&redact_sensitive(&msg), 200))
                        .or(Some(safe_raw)),
                ))
            }
        }
    }

    pub async fn check_cache(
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
        let fields: Vec<(&str, String)> = normalized
            .iter()
            .map(|h| ("items[]", format!("magnet:?xt=urn:btih:{h}")))
            .collect();
        let refs: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let resp = self
            .http
            .post(format!("{}/api/cache/check", self.base_url))
            .bearer_auth(api_key.trim())
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(ACCEPT, "application/json")
            .body(form_body(&refs))
            .send()
            .await
            .map_err(|e| AppError::Network(redact_sensitive(&e.to_string())))?;
        if !resp.status().is_success() {
            return Ok(None);
        }
        let (raw, truncated) = read_response_capped(resp, API_RESPONSE_MAX_BYTES).await?;
        if truncated {
            return Err(AppError::Network(
                "Premiumize cache check response exceeded size limit".to_owned(),
            ));
        }
        let dto: PremiumizeCacheCheckDto = serde_json::from_str(&raw)?;
        if dto.status.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("error")) {
            return Ok(None);
        }
        let flags = dto.response.unwrap_or_default();
        let filenames = dto.filename.unwrap_or_default();
        let filesizes = dto.filesize.unwrap_or_default();
        let mut out = HashMap::new();
        for (idx, hash) in normalized.into_iter().enumerate() {
            if flags.get(idx).copied() == Some(true) {
                let name = filenames.get(idx).and_then(Clone::clone);
                let size = filesizes.get(idx).and_then(Option::as_ref).and_then(json_u64);
                out.insert(hash, LocalDebridCachedItem { name, size });
            }
        }
        Ok(Some(out))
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
        let Some(source) = build_magnet_uri(resolve)
            .or_else(|| stream.playable_direct_url().map(str::to_owned))
        else {
            return DebridResolveResult::Stale;
        };
        let resp = match self
            .http
            .post(format!("{}/api/transfer/directdl", self.base_url))
            .bearer_auth(api_key.trim())
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(ACCEPT, "application/json")
            .body(form_body(&[("src", &source)]))
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => return DebridResolveResult::Error,
        };
        let status = resp.status().as_u16();
        if !(200..=299).contains(&status) {
            return match status {
                401 | 403 => DebridResolveResult::Error,
                _ => DebridResolveResult::Stale,
            };
        }
        let Ok((raw, truncated)) = read_response_capped(resp, API_RESPONSE_MAX_BYTES).await else {
            return DebridResolveResult::Error;
        };
        if truncated {
            return DebridResolveResult::Error;
        }
        let Ok(dto) = serde_json::from_str::<PremiumizeDirectDownloadDto>(&raw) else {
            return DebridResolveResult::Stale;
        };
        if dto.status.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("error")) {
            let msg = format!(
                "{} {}",
                dto.message.unwrap_or_default(),
                dto.code.unwrap_or_default()
            )
            .to_ascii_lowercase();
            return if msg.contains("cache") || msg.contains("not found") {
                DebridResolveResult::NotCached
            } else {
                DebridResolveResult::Stale
            };
        }
        let files: Vec<PremiumizeDirectDownloadFileDto> = dto
            .content
            .unwrap_or_default()
            .into_iter()
            .map(|f| PremiumizeDirectDownloadFileDto {
                path: f.path,
                size: f.size,
                link: f.link,
            })
            .collect();
        let selector = PremiumizeDirectDownloadFileSelector;
        let Some(selected) = selector.select_file(&files, resolve, season, episode) else {
            return DebridResolveResult::Stale;
        };
        match selected.link.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(url) => DebridResolveResult::Success {
                url: url.to_owned(),
                filename: (!selected.display_name().is_empty())
                    .then(|| selected.display_name())
                    .or_else(|| stream.behavior_hints.filename.clone()),
                video_size: selected.size.or(stream.behavior_hints.video_size),
            },
            None => DebridResolveResult::Stale,
        }
    }

    /// Folder-grouped cloud library querying BOTH `/api/folder/list` and `/api/item/listall`.
    pub async fn list_cloud_items(&self, api_key: &str) -> Result<Vec<CloudLibraryItem>, AppError> {
        let folder_names = self.list_folder_names(api_key).await?;

        let resp = self
            .http
            .get(format!("{}/api/item/listall", self.base_url))
            .bearer_auth(api_key.trim())
            .header(ACCEPT, "application/json")
            .send()
            .await
            .map_err(|e| AppError::Network(redact_sensitive(&e.to_string())))?;
        let status = resp.status();
        let (raw, truncated) = read_response_capped(resp, API_RESPONSE_MAX_BYTES).await?;
        if truncated {
            return Err(AppError::Network(
                "Premiumize item/listall response exceeded size limit".to_owned(),
            ));
        }
        if !status.is_success() {
            return Err(AppError::Http {
                status: status.as_u16(),
                message: format!("Premiumize item/listall failed (HTTP {status})"),
            });
        }
        let dto: PremiumizeItemListAllDto = serde_json::from_str(&raw)?;
        if dto.status.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("error")) {
            return Err(AppError::Network(
                dto.message.or(dto.code).unwrap_or_else(|| "Premiumize error".to_owned()),
            ));
        }

        let mut groups: BTreeMap<String, (String, String, Vec<CloudLibraryFile>)> = BTreeMap::new();
        for f in dto.files.unwrap_or_default() {
            let norm_path = f
                .path
                .as_deref()
                .map(|p| p.trim().trim_matches('/'))
                .filter(|s| !s.is_empty());
            let file_name = f
                .name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| norm_path.and_then(|p| p.rsplit('/').next()))
                .map(str::to_owned);
            let Some(file_name) = file_name else { continue };
            let file_id = f.id.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
            let playable = is_playable_cloud_file(&file_name, f.mime_type.as_deref());
            let segments: Vec<&str> = norm_path
                .map(|p| p.split('/').map(str::trim).filter(|s| !s.is_empty()).collect())
                .unwrap_or_default();
            let is_root = segments.len() <= 1;
            let (item_id, item_name) = if is_root {
                let id_part = file_id
                    .as_deref()
                    .or(norm_path)
                    .unwrap_or(file_name.as_str());
                (format!("file:{id_part}"), file_name.clone())
            } else {
                let top = segments[0];
                (format!("folder:{top}"), top.to_owned())
            };
            let entry = groups
                .entry(item_id.clone())
                .or_insert_with(|| (item_id, item_name, Vec::new()));
            entry.2.push(CloudLibraryFile {
                id: file_id,
                name: file_name,
                size_bytes: f.size,
                mime_type: f.mime_type,
                playable,
                playback_url: if playable {
                    f.link.filter(|s| !s.trim().is_empty())
                } else {
                    None
                },
            });
        }

        // Include empty folders reported by `folder/list` so folder metadata is preserved.
        for folder in folder_names {
            let key = format!("folder:{folder}");
            groups.entry(key.clone()).or_insert_with(|| (key, folder, Vec::new()));
        }

        let mut out: Vec<CloudLibraryItem> = groups
            .into_values()
            .map(|(id, name, mut files)| {
                files.sort_by(|a, b| {
                    (!a.playable)
                        .cmp(&(!b.playable))
                        .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
                });
                let size_bytes = files.iter().filter_map(|f| f.size_bytes).reduce(u64::saturating_add);
                CloudLibraryItem {
                    provider_id: DebridProviders::PREMIUMIZE.id.to_owned(),
                    provider_name: DebridProviders::PREMIUMIZE.display_name.to_owned(),
                    id,
                    item_type: CloudLibraryItemType::File,
                    name,
                    status: Some("Ready".to_owned()),
                    size_bytes,
                    progress_fraction: None,
                    files,
                }
            })
            .collect();
        out.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
        Ok(out)
    }

    async fn list_folder_names(&self, api_key: &str) -> Result<Vec<String>, AppError> {
        let resp = self
            .http
            .get(format!("{}/api/folder/list", self.base_url))
            .bearer_auth(api_key.trim())
            .header(ACCEPT, "application/json")
            .send()
            .await
            .map_err(|e| AppError::Network(redact_sensitive(&e.to_string())))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(AppError::Http {
                status: status.as_u16(),
                message: format!("Premiumize folder/list failed (HTTP {status})"),
            });
        }
        let (raw, truncated) = read_response_capped(resp, API_RESPONSE_MAX_BYTES).await?;
        if truncated {
            return Err(AppError::Network(
                "Premiumize folder/list response exceeded size limit".to_owned(),
            ));
        }
        let dto: PremiumizeFolderListDto = serde_json::from_str(&raw)?;
        if dto
            .status
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("error"))
        {
            return Err(AppError::Network(
                dto.message
                    .or(dto.code)
                    .unwrap_or_else(|| "Premiumize folder/list error".to_owned()),
            ));
        }
        Ok(dto
            .content
            .unwrap_or_default()
            .into_iter()
            .filter(|e| e.entry_type.as_deref() == Some("folder"))
            .filter_map(|e| e.name.filter(|n| !n.trim().is_empty()))
            .collect())
    }

    pub async fn resolve_cloud_playback(
        &self,
        api_key: &str,
        file: &CloudLibraryFile,
    ) -> CloudLibraryPlaybackResult {
        if !file.playable {
            return CloudLibraryPlaybackResult::NotPlayable;
        }
        if let Some(url) = file.playback_url.as_deref().filter(|s| !s.trim().is_empty()) {
            return CloudLibraryPlaybackResult::Success {
                url: url.to_owned(),
                filename: (!file.name.is_empty()).then(|| file.name.clone()),
                video_size_bytes: file.size_bytes,
            };
        }
        let Some(file_id) = file.id.as_deref().filter(|s| !s.trim().is_empty()) else {
            return CloudLibraryPlaybackResult::Failed(None);
        };
        let url = format!(
            "{}/api/item/details?id={}",
            self.base_url,
            encode_query_component(file_id)
        );
        let resp = match self
            .http
            .get(url)
            .bearer_auth(api_key.trim())
            .header(ACCEPT, "application/json")
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => return CloudLibraryPlaybackResult::Failed(Some(redact_sensitive(&e.to_string()))),
        };
        if !resp.status().is_success() {
            return CloudLibraryPlaybackResult::Failed(Some(format!("HTTP {}", resp.status())));
        }
        let Ok((raw, truncated)) = read_response_capped(resp, API_RESPONSE_MAX_BYTES).await else {
            return CloudLibraryPlaybackResult::Failed(None);
        };
        if truncated {
            return CloudLibraryPlaybackResult::Failed(Some(
                "Premiumize response exceeded size limit".to_owned(),
            ));
        }
        let Ok(dto) = serde_json::from_str::<PremiumizeItemDetailsDto>(&raw) else {
            return CloudLibraryPlaybackResult::Failed(None);
        };
        if dto.status.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("error")) {
            return CloudLibraryPlaybackResult::Failed(dto.message.or(dto.code));
        }
        match dto.link.filter(|s| !s.trim().is_empty()) {
            Some(link) => CloudLibraryPlaybackResult::Success {
                url: link,
                filename: dto.name.filter(|s| !s.trim().is_empty()).or_else(|| Some(file.name.clone())),
                video_size_bytes: dto.size.or(file.size_bytes),
            },
            None => CloudLibraryPlaybackResult::Failed(None),
        }
    }
}

fn truncate_chars_safe(s: &str, max_chars: usize) -> String {
    match s.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => s[..byte_idx].to_owned(),
        None => s.to_owned(),
    }
}

fn form_body(fields: &[(&str, &str)]) -> String {
    fields
        .iter()
        .map(|(k, v)| format!("{}={}", encode_form_value(k), encode_form_value(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn json_u64(v: &Value) -> Option<u64> {
    match v {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

#[derive(Debug, Deserialize)]
struct PremiumizeAccountInfoDto {
    status: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PremiumizeDeviceAuthDto {
    device_code: Option<String>,
    user_code: Option<String>,
    verification_uri: Option<String>,
    verification_uri_complete: Option<String>,
    expires_in: Option<i64>,
    interval: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct PremiumizeDeviceTokenDto {
    access_token: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PremiumizeCacheCheckDto {
    status: Option<String>,
    response: Option<Vec<bool>>,
    filename: Option<Vec<Option<String>>>,
    filesize: Option<Vec<Option<Value>>>,
}

#[derive(Debug, Deserialize)]
struct PremiumizeDirectDownloadDto {
    status: Option<String>,
    message: Option<String>,
    code: Option<String>,
    content: Option<Vec<PremiumizeDirectDownloadFileJson>>,
}

#[derive(Debug, Deserialize)]
struct PremiumizeDirectDownloadFileJson {
    path: Option<String>,
    size: Option<u64>,
    link: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PremiumizeItemListAllDto {
    status: Option<String>,
    message: Option<String>,
    code: Option<String>,
    files: Option<Vec<PremiumizeCloudFileDto>>,
}

#[derive(Debug, Deserialize)]
struct PremiumizeCloudFileDto {
    id: Option<String>,
    name: Option<String>,
    path: Option<String>,
    size: Option<u64>,
    mime_type: Option<String>,
    link: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PremiumizeFolderListDto {
    status: Option<String>,
    message: Option<String>,
    code: Option<String>,
    content: Option<Vec<PremiumizeFolderEntryDto>>,
}

#[derive(Debug, Deserialize)]
struct PremiumizeFolderEntryDto {
    name: Option<String>,
    #[serde(rename = "type")]
    entry_type: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PremiumizeItemDetailsDto {
    status: Option<String>,
    message: Option<String>,
    code: Option<String>,
    name: Option<String>,
    size: Option<u64>,
    link: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_pm_mock(folder_status: &'static str, folder_body: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 2048];
                let Ok(n) = sock.read(&mut buf).await else {
                    continue;
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                let (status, body) = if req.contains("/api/folder/list") {
                    (folder_status, folder_body)
                } else {
                    ("200 OK", r#"{"status":"success","files":[]}"#)
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn list_cloud_items_propagates_folder_list_failures() {
        nuvio_core::ensure_rustls_ring_provider();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();

        let base_500 = spawn_pm_mock("500 Internal Server Error", "{}").await;
        let err_500 = PremiumizeClient::with_base_url(http.clone(), &base_500, "cid")
            .list_cloud_items("key")
            .await
            .unwrap_err();
        assert!(matches!(err_500, AppError::Http { status: 500, .. }));

        let base_bad_json = spawn_pm_mock("200 OK", "not-json").await;
        assert!(
            PremiumizeClient::with_base_url(http.clone(), &base_bad_json, "cid")
                .list_cloud_items("key")
                .await
                .is_err()
        );

        let base_api_err =
            spawn_pm_mock("200 OK", r#"{"status":"error","message":"boom"}"#).await;
        let err_api = PremiumizeClient::with_base_url(http, &base_api_err, "cid")
            .list_cloud_items("key")
            .await
            .unwrap_err();
        assert!(err_api.to_string().contains("boom"));
    }
}
