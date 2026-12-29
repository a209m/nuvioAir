use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use base64::Engine;
use nuvio_core::{API_RESPONSE_MAX_BYTES, AppError, build_http_client, read_bounded_text, redact_sensitive};
use reqwest::header::CACHE_CONTROL;
use serde_json::Value;

use crate::addons::manifest::{
    AddonManifest, build_addon_resource_url, canonical_subtitle_type, encode_addon_path_segment,
    parse_manifest,
};
use crate::models::{
    StreamBehaviorHints, StreamClientResolve, StreamClientResolveParsed, StreamClientResolveRaw,
    StreamClientResolveStream, StreamItem, StreamProxyHeaders, StreamSubtitle, normalize_stream_type,
};

pub const ADDON_CLIENT_TIMEOUT: Duration = Duration::from_secs(60);
pub const ADDON_CATALOG_TIMEOUT: Duration = Duration::from_secs(6);
pub const ADDON_META_TIMEOUT: Duration = Duration::from_secs(5);
pub const ADDON_SUBTITLE_TIMEOUT: Duration = Duration::from_secs(10);

/// HTTP client for Stremio addon resources (`manifest`, `catalog`, `meta`, `stream`, `subtitles`).
#[derive(Clone)]
pub struct AddonClient {
    http: reqwest::Client,
}

impl AddonClient {
    pub fn new() -> Result<Self, AppError> {
        let http = build_http_client(true, ADDON_CLIENT_TIMEOUT)?;
        Ok(Self { http })
    }

    pub fn with_http_client(http: reqwest::Client) -> Self {
        Self { http }
    }

    pub fn http_client(&self) -> &reqwest::Client {
        &self.http
    }

    pub async fn fetch_text(
        &self,
        url: &str,
        force_refresh: bool,
        timeout: Option<Duration>,
    ) -> Result<String, AppError> {
        let mut req = self.http.get(url);
        if force_refresh {
            req = req.header(CACHE_CONTROL, "no-cache");
        }
        req = req.timeout(timeout.unwrap_or(ADDON_CLIENT_TIMEOUT));
        let resp = req.send().await.map_err(|e| {
            AppError::Network(format!(
                "addon request failed: {}",
                redact_sensitive(&e.to_string())
            ))
        })?;
        let status = resp.status();
        if !status.is_success() {
            return Err(AppError::Http {
                status: status.as_u16(),
                message: format!("addon request failed with status {status}"),
            });
        }
        let body = read_bounded_text(resp, API_RESPONSE_MAX_BYTES).await?;
        if body.trim().is_empty() {
            return Err(AppError::Http {
                status: status.as_u16(),
                message: "addon returned empty response body".to_owned(),
            });
        }
        Ok(body)
    }

    pub async fn fetch_manifest(
        &self,
        manifest_url: &str,
        force_refresh: bool,
    ) -> Result<AddonManifest, AppError> {
        let payload = self.fetch_text(manifest_url, force_refresh, None).await?;
        parse_manifest(manifest_url, &payload)
    }

    /// Fetches a Stremio `catalog` response (`search`, `genre`, `skip` extras; skips `skip <= 0`).
    /// Returns parsed JSON `Value` so `nuvio-app` bridges directly into `nuvio-catalog` without crate cycles.
    pub async fn fetch_catalog(
        &self,
        manifest_url: &str,
        catalog_type: &str,
        catalog_id: &str,
        search: Option<&str>,
        genre: Option<&str>,
        skip: i64,
        force_refresh: bool,
    ) -> Result<Value, AppError> {
        let url = build_catalog_url(manifest_url, catalog_type, catalog_id, search, genre, skip);
        let text = self
            .fetch_text(&url, force_refresh, Some(ADDON_CATALOG_TIMEOUT))
            .await?;
        Ok(serde_json::from_str(&text)?)
    }

    /// Fetches a Stremio `meta` response (`5s` timeout matching `MetaDetailsRepository.kt`).
    pub async fn fetch_meta(
        &self,
        manifest_url: &str,
        media_type: &str,
        id: &str,
        force_refresh: bool,
    ) -> Result<Value, AppError> {
        let url = build_addon_resource_url(manifest_url, "meta", media_type, id, None);
        let text = self
            .fetch_text(&url, force_refresh, Some(ADDON_META_TIMEOUT))
            .await?;
        Ok(serde_json::from_str(&text)?)
    }

    /// Fetches and parses Stremio `stream` entries for a content item.
    pub async fn fetch_streams(
        &self,
        manifest: &AddonManifest,
        addon_name: &str,
        addon_id: &str,
        media_type: &str,
        id: &str,
        force_refresh: bool,
    ) -> Result<Vec<StreamItem>, AppError> {
        let url = build_addon_resource_url(&manifest.transport_url, "stream", media_type, id, None);
        let text = self.fetch_text(&url, force_refresh, None).await?;
        StreamParser::parse(&text, addon_name, addon_id, manifest.logo_url.as_deref())
    }

    /// Fetches Stremio `subtitles` entries (`"tv"` -> `"series"`, `10s` timeout).
    pub async fn fetch_subtitles(
        &self,
        manifest_url: &str,
        media_type: &str,
        id: &str,
        video_hash: Option<&str>,
        video_size: Option<u64>,
        filename: Option<&str>,
        force_refresh: bool,
    ) -> Result<Vec<StreamSubtitle>, AppError> {
        let canonical = canonical_subtitle_type(media_type);
        let mut extras = Vec::new();
        if let Some(h) = video_hash.filter(|s| !s.trim().is_empty()) {
            extras.push(format!("videoHash={}", encode_addon_path_segment(h)));
        }
        if let Some(s) = video_size {
            extras.push(format!("videoSize={s}"));
        }
        if let Some(f) = filename.filter(|s| !s.trim().is_empty()) {
            extras.push(format!("filename={}", encode_addon_path_segment(f)));
        }
        let extra_seg = (!extras.is_empty()).then(|| extras.join("&"));
        let url = build_addon_resource_url(
            manifest_url,
            "subtitles",
            &canonical,
            id,
            extra_seg.as_deref(),
        );
        let text = self
            .fetch_text(&url, force_refresh, Some(ADDON_SUBTITLE_TIMEOUT))
            .await?;
        parse_subtitles_response(&text)
    }
}

pub fn build_catalog_url(
    manifest_url: &str,
    catalog_type: &str,
    catalog_id: &str,
    search: Option<&str>,
    genre: Option<&str>,
    skip: i64,
) -> String {
    let mut extras = Vec::new();
    if let Some(s) = search.filter(|v| !v.trim().is_empty()) {
        extras.push(format!("search={}", encode_addon_path_segment(s)));
    }
    if let Some(g) = genre.filter(|v| !v.trim().is_empty()) {
        extras.push(format!("genre={}", encode_addon_path_segment(g)));
    }
    if skip > 0 {
        extras.push(format!("skip={skip}"));
    }
    let extra_seg = (!extras.is_empty()).then(|| extras.join("&"));
    build_addon_resource_url(
        manifest_url,
        "catalog",
        catalog_type,
        catalog_id,
        extra_seg.as_deref(),
    )
}

pub fn parse_subtitles_response(payload: &str) -> Result<Vec<StreamSubtitle>, AppError> {
    let root: Value = serde_json::from_str(payload)?;
    let Some(arr) = root.get("subtitles").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    Ok(parse_subtitle_array(arr))
}

fn parse_subtitle_array(arr: &[Value]) -> Vec<StreamSubtitle> {
    arr.iter()
        .filter_map(Value::as_object)
        .filter_map(|sub| {
            let url = subtitle_text(sub.get("url"))?;
            let language = subtitle_text(sub.get("lang"))
                .or_else(|| subtitle_text(sub.get("language")))
                .unwrap_or_else(|| "und".to_owned());
            let name = subtitle_text(sub.get("label"))
                .or_else(|| subtitle_text(sub.get("name")))
                .or_else(|| subtitle_text(sub.get("subtitleFileName")))
                .or_else(|| subtitle_text(sub.get("movieReleaseName")));
            Some(StreamSubtitle {
                url,
                language,
                name,
                headers: None,
            })
        })
        .collect()
}

fn subtitle_text(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Stremio stream response parser matching `StreamParser.kt` + `StreamClearKeys.kt`.
pub struct StreamParser;

impl StreamParser {
    pub fn parse(
        payload: &str,
        addon_name: &str,
        addon_id: &str,
        addon_logo: Option<&str>,
    ) -> Result<Vec<StreamItem>, AppError> {
        let root: Value = serde_json::from_str(payload)?;
        let Some(streams) = root.get("streams").and_then(Value::as_array) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::with_capacity(streams.len());
        for element in streams {
            let Some(obj) = element.as_object() else {
                continue;
            };
            let url = json_str(obj.get("url"));
            let info_hash = json_str(obj.get("infoHash"));
            let external_url = json_str(obj.get("externalUrl"));
            let yt_id = json_str(obj.get("ytId"))
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let client_resolve = obj
                .get("clientResolve")
                .and_then(Value::as_object)
                .map(parse_client_resolve);
            let nzb_url = json_str(obj.get("nzbUrl"))
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());

            if url.is_none()
                && info_hash.is_none()
                && external_url.is_none()
                && yt_id.is_none()
                && client_resolve.is_none()
                && nzb_url.is_none()
            {
                continue;
            }

            let hints_obj = obj.get("behaviorHints").and_then(Value::as_object);
            let proxy_headers = hints_obj
                .and_then(|h| h.get("proxyHeaders"))
                .and_then(Value::as_object)
                .and_then(parse_proxy_headers);

            // Force `not_web_ready = true` whenever `proxyHeaders != null` (StreamParser.kt:64).
            let not_web_ready = hints_obj
                .and_then(|h| h.get("notWebReady"))
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || proxy_headers.is_some();

            let clear_keys = hints_obj
                .and_then(|h| h.get("clearKeys"))
                .and_then(normalize_clear_keys)
                .or_else(|| {
                    hints_obj
                        .and_then(|h| h.get("drm"))
                        .and_then(Value::as_object)
                        .and_then(|d| d.get("clearKeys"))
                        .and_then(normalize_clear_keys)
                })
                .or_else(|| {
                    obj.get("drm")
                        .and_then(Value::as_object)
                        .and_then(|d| d.get("clearKeys"))
                        .and_then(normalize_clear_keys)
                });

            let title = json_str(obj.get("title"));
            let description = json_str(obj.get("description")).or_else(|| title.clone());
            let external_subtitles = obj
                .get("subtitles")
                .and_then(Value::as_array)
                .map(|a| parse_subtitle_array(a))
                .unwrap_or_default();

            let behavior_hints = StreamBehaviorHints {
                binge_group: hints_obj.and_then(|h| json_str(h.get("bingeGroup"))),
                not_web_ready,
                video_hash: hints_obj.and_then(|h| json_str(h.get("videoHash"))),
                video_size: hints_obj.and_then(|h| json_u64(h.get("videoSize"))),
                filename: hints_obj.and_then(|h| json_str(h.get("filename"))),
                proxy_headers,
                country_whitelist: hints_obj
                    .map(|h| json_str_list(h.get("countryWhitelist")))
                    .unwrap_or_default(),
                clear_keys,
            };

            out.push(StreamItem {
                name: json_str(obj.get("name")),
                title,
                description,
                url,
                info_hash,
                file_idx: json_usize(obj.get("fileIdx")),
                external_url,
                yt_id,
                sources: json_str_list(obj.get("sources")),
                source_name: None,
                addon_name: addon_name.to_owned(),
                addon_id: addon_id.to_owned(),
                addon_logo: addon_logo.map(str::to_owned),
                stream_type: normalize_stream_type(json_str(obj.get("type")).as_deref()),
                behavior_hints,
                client_resolve,
                debrid_cache_status: None,
                external_subtitles,
                badges: Vec::new(),
                server_target: None,
                debrid_resolved: false,
                nzb_url,
                nzb_servers: json_str_list(obj.get("servers")),
                file_must_include: json_str(obj.get("fileMustInclude")),
                published_at: None,
                usenet_season: None,
                usenet_episode: None,
            });
        }
        Ok(out)
    }
}

/// Normalizes `behaviorHints.clearKeys` (or `drm.clearKeys`) to `kid:key,kid:key` lowercase hex.
/// Accepts string (`kid:key,kid:key` or `;`), object `{kid: key}`, or array `[{kid, k}]`.
/// Each side must be 16 bytes (32 hex chars with optional UUID dashes, or base64/base64url).
/// Secret: never log returned values.
pub fn normalize_clear_keys(value: &Value) -> Option<String> {
    let pairs: Vec<(Option<String>, Option<String>)> = match value {
        Value::String(s) => s
            .split([',', ';'])
            .map(|entry| match entry.split_once(':') {
                Some((k, v)) => (Some(k.to_owned()), Some(v.to_owned())),
                None => (None, None),
            })
            .collect(),
        Value::Object(map) => map
            .iter()
            .map(|(k, v)| (Some(k.clone()), v.as_str().map(str::to_owned)))
            .collect(),
        Value::Array(arr) => arr
            .iter()
            .filter_map(Value::as_object)
            .map(|obj| {
                (
                    obj.get("kid").and_then(Value::as_str).map(str::to_owned),
                    obj.get("k").and_then(Value::as_str).map(str::to_owned),
                )
            })
            .collect(),
        _ => return None,
    };

    let mut seen = HashSet::new();
    let mut normalized = Vec::new();
    for (kid, key) in pairs {
        if let (Some(k_hex), Some(v_hex)) = (
            kid.as_deref().and_then(clear_key_hex),
            key.as_deref().and_then(clear_key_hex),
        ) {
            let pair = format!("{k_hex}:{v_hex}");
            if seen.insert(pair.clone()) {
                normalized.push(pair);
            }
        }
    }
    (!normalized.is_empty()).then(|| normalized.join(","))
}

fn clear_key_hex(raw: &str) -> Option<String> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    let no_dashes = text.replace('-', "");
    if no_dashes.len() == 32 && no_dashes.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(no_dashes.to_ascii_lowercase());
    }
    let url_safe = text.replace('+', "-").replace('/', "_");
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(url_safe.trim_end_matches('='))
        .ok()?;
    if decoded.len() == 16 {
        Some(hex::encode(decoded))
    } else {
        None
    }
}

fn parse_proxy_headers(obj: &serde_json::Map<String, Value>) -> Option<StreamProxyHeaders> {
    let request = obj
        .get("request")
        .and_then(Value::as_object)
        .map(json_str_map)
        .filter(|m| !m.is_empty());
    let response = obj
        .get("response")
        .and_then(Value::as_object)
        .map(json_str_map)
        .filter(|m| !m.is_empty());
    if request.is_none() && response.is_none() {
        None
    } else {
        Some(StreamProxyHeaders { request, response })
    }
}

fn parse_client_resolve(obj: &serde_json::Map<String, Value>) -> StreamClientResolve {
    StreamClientResolve {
        resolve_type: json_str(obj.get("type")),
        info_hash: json_str(obj.get("infoHash")),
        file_idx: json_usize(obj.get("fileIdx")),
        magnet_uri: json_str(obj.get("magnetUri")),
        sources: json_str_list(obj.get("sources")),
        torrent_name: json_str(obj.get("torrentName")),
        filename: json_str(obj.get("filename")),
        media_type: json_str(obj.get("mediaType")),
        media_id: json_str(obj.get("mediaId")),
        media_only_id: json_str(obj.get("mediaOnlyId")),
        title: json_str(obj.get("title")),
        season: json_i32(obj.get("season")),
        episode: json_i32(obj.get("episode")),
        service: json_str(obj.get("service")),
        service_index: json_i32(obj.get("serviceIndex")),
        service_extension: json_str(obj.get("serviceExtension")),
        is_cached: obj.get("isCached").and_then(Value::as_bool),
        stream: obj
            .get("stream")
            .and_then(Value::as_object)
            .map(|s| StreamClientResolveStream {
                raw: s
                    .get("raw")
                    .and_then(Value::as_object)
                    .map(parse_client_resolve_raw),
            }),
    }
}

fn parse_client_resolve_raw(obj: &serde_json::Map<String, Value>) -> StreamClientResolveRaw {
    StreamClientResolveRaw {
        torrent_name: json_str(obj.get("torrentName")),
        filename: json_str(obj.get("filename")),
        size: json_u64(obj.get("size")),
        folder_size: json_u64(obj.get("folderSize")),
        tracker: json_str(obj.get("tracker")),
        indexer: json_str(obj.get("indexer")),
        network: json_str(obj.get("network")),
        parsed: obj
            .get("parsed")
            .and_then(Value::as_object)
            .map(parse_client_resolve_parsed),
    }
}

fn parse_client_resolve_parsed(obj: &serde_json::Map<String, Value>) -> StreamClientResolveParsed {
    StreamClientResolveParsed {
        raw_title: json_str(obj.get("raw_title")),
        parsed_title: json_str(obj.get("parsed_title")),
        year: json_i32(obj.get("year")),
        resolution: json_str(obj.get("resolution")),
        seasons: json_i32_list(obj.get("seasons")),
        episodes: json_i32_list(obj.get("episodes")),
        quality: json_str(obj.get("quality")),
        hdr: json_str_list(obj.get("hdr")),
        codec: json_str(obj.get("codec")),
        audio: json_str_list(obj.get("audio")),
        channels: json_str_list(obj.get("channels")),
        languages: json_str_list(obj.get("languages")),
        group: json_str(obj.get("group")),
        network: json_str(obj.get("network")),
        edition: json_str(obj.get("edition")),
        duration: json_u64(obj.get("duration")),
        bit_depth: json_str(obj.get("bit_depth")),
        extended: obj.get("extended").and_then(Value::as_bool),
        theatrical: obj.get("theatrical").and_then(Value::as_bool),
        remastered: obj.get("remastered").and_then(Value::as_bool),
        unrated: obj.get("unrated").and_then(Value::as_bool),
    }
}

fn json_str(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn json_i32(v: Option<&Value>) -> Option<i32> {
    match v? {
        Value::Number(n) => n.as_i64().and_then(|x| i32::try_from(x).ok()),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn json_usize(v: Option<&Value>) -> Option<usize> {
    match v? {
        Value::Number(n) => n.as_u64().and_then(|x| usize::try_from(x).ok()),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn json_u64(v: Option<&Value>) -> Option<u64> {
    match v? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn json_str_list(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| json_str(Some(item)))
                .filter(|s| !s.trim().is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn json_i32_list(v: Option<&Value>) -> Vec<i32> {
    v.and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(|item| json_i32(Some(item))).collect())
        .unwrap_or_default()
}

fn json_str_map(obj: &serde_json::Map<String, Value>) -> BTreeMap<String, String> {
    obj.iter()
        .filter_map(|(k, v)| {
            let kt = k.trim();
            if kt.is_empty() {
                return None;
            }
            let vs = json_str(Some(v))?;
            if vs.trim().is_empty() {
                return None;
            }
            Some((kt.to_owned(), vs))
        })
        .collect()
}

#[cfg(test)]
mod subtitle_parse_tests {
    use super::parse_subtitles_response;

    #[test]
    fn parses_opensubtitles_v3_filename_and_release_fallbacks() {
        let payload = r#"{
            "subtitles": [
                {"url": "https://subs5.strem.io/file/1", "lang": "eng", "subtitleFileName": "Movie.2025.1080p.srt", "movieReleaseName": "Rel1"},
                {"url": "https://subs5.strem.io/file/2", "lang": "ara", "movieReleaseName": "Movie.2025.BluRay"},
                {"url": "https://subs5.strem.io/file/3", "lang": "fra", "name": "French Retail", "subtitleFileName": "Ignored.srt"}
            ]
        }"#;
        let items = parse_subtitles_response(payload).unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].name.as_deref(), Some("Movie.2025.1080p.srt"));
        assert_eq!(items[1].name.as_deref(), Some("Movie.2025.BluRay"));
        assert_eq!(items[2].name.as_deref(), Some("French Retail"));
    }
}
