//! Phase 5 `AppFacade` methods & DTOs: Player 3-lane dispatch helper, PiP DTOs,
//! external player discovery/launch plans, trailer resolution/framing,
//! skip intervals / IntroDB / parental guide, online subtitles, subtitle style & fonts,
//! and strict `nuvio-sub://` URI parsing/validation.
//! Zero `tauri::*` imports — shared identically by Stack A and future Stack C.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use nuvio_core::AppError;
use nuvio_mpv::{
    DiscoveredPlayer, DispatchOutcome, ExternalLaunchPlan, ExternalLaunchRequest,
    ExternalPlayerKind, PipCapability, PipResizeEdge, PipState, PlayerAction, SubtitleStyle,
    TrailerMode, build_launch_plan, discover_players, extract_youtube_video_id,
    is_disallowed_script_executable,
};
use nuvio_streams::downloads::is_safe_opaque_id;
use nuvio_streams::skip::{
    ChapterSkipIntervals, MpvChapter, ParentalGuideResult, SkipInterval, SubmitIntroRequest,
    merge_by_priority, merge_skip_intervals, validate_submit_intro,
};
use nuvio_streams::subtitles::{
    MAX_SUBTITLE_FONT_BYTES, SubtitleLookupExtras, fetch_online_subtitles,
    parse_opentype_family_name,
};
use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::facade::AppFacade;

pub const NS_SUBTITLE_STYLE: &str = "subtitle_style";
pub const KV_EXTERNAL_PLAYER_CUSTOM: &str = "desktop_external_player_custom";
pub const SUBTITLE_FONTS_DIR_NAME: &str = "subtitle-font-active";
pub const SUB_PROTOCOL_ALLOWED_HOSTS: &[&str] = &["", "localhost", "nuvio-sub.localhost"];

const ALLOWED_FONT_EXTENSIONS: &[&str] = &["ttf", "otf"];
const ALLOWED_SUB_EXTENSIONS: &[&str] = &["srt", "vtt", "ass", "ssa", "json"];
const INTRODB_API_KEY_DEFAULT_KEY: &str = "introdb:api_key";

// ---- Phase 5 DTOs ----

/// Serializable mirror of `nuvio_mpv::DispatchOutcome` (avoids modifying `crates/nuvio-mpv`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchOutcomeDto {
    QueuedMpv,
    CoalescedMpv,
    ForwardSurfacePip,
    ForwardAppHost,
    Rejected(String),
}

impl From<DispatchOutcome> for DispatchOutcomeDto {
    fn from(value: DispatchOutcome) -> Self {
        match value {
            DispatchOutcome::QueuedMpv => Self::QueuedMpv,
            DispatchOutcome::CoalescedMpv => Self::CoalescedMpv,
            DispatchOutcome::ForwardSurfacePip => Self::ForwardSurfacePip,
            DispatchOutcome::ForwardAppHost => Self::ForwardAppHost,
            DispatchOutcome::Rejected(msg) => Self::Rejected(msg.to_owned()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PipCapabilityDto {
    Supported,
    Unsupported { reason: String },
}

impl From<&PipCapability> for PipCapabilityDto {
    fn from(cap: &PipCapability) -> Self {
        match cap {
            PipCapability::Supported => Self::Supported,
            PipCapability::WaylandRestricted { reason } | PipCapability::Unsupported { reason } => {
                Self::Unsupported {
                    reason: reason.clone(),
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PipStateDto {
    pub active: bool,
    pub capability: PipCapabilityDto,
    pub aspect_ratio: f64,
    pub width: u32,
    pub height: u32,
}

impl From<&PipState> for PipStateDto {
    fn from(state: &PipState) -> Self {
        Self {
            active: state.active,
            capability: PipCapabilityDto::from(&state.capability),
            aspect_ratio: f64::from(state.aspect_lock().load()),
            width: state.bounds.width.max(0) as u32,
            height: state.bounds.height.max(0) as u32,
        }
    }
}

pub fn parse_pip_resize_edge(raw: &str) -> Result<PipResizeEdge, AppError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "left" => Ok(PipResizeEdge::Left),
        "right" => Ok(PipResizeEdge::Right),
        "top" => Ok(PipResizeEdge::Top),
        "bottom" => Ok(PipResizeEdge::Bottom),
        "top_left" | "topleft" => Ok(PipResizeEdge::TopLeft),
        "top_right" | "topright" => Ok(PipResizeEdge::TopRight),
        "bottom_left" | "bottomleft" => Ok(PipResizeEdge::BottomLeft),
        "bottom_right" | "bottomright" => Ok(PipResizeEdge::BottomRight),
        other => Err(AppError::InvalidArgument(format!(
            "unsupported PiP resize edge: '{other}'"
        ))),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalPlayerInfoDto {
    pub id: String,
    pub kind: ExternalPlayerKind,
    pub name: String,
    pub executable_path: Option<String>,
    pub available: bool,
    pub supports_ipc: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalPlayerLaunchInput {
    pub kind: ExternalPlayerKind,
    pub source_url: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub start_position_ms: Option<u64>,
    #[serde(default)]
    pub subtitles: Vec<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub custom_executable: Option<String>,
    #[serde(default)]
    pub has_clear_key: bool,
    #[serde(default)]
    pub content_id: Option<String>,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub season: Option<i32>,
    #[serde(default)]
    pub episode: Option<i32>,
}

/// Redacted launch plan returned to JS (omits `ipc_bootstrap_commands` & `vlc_telnet_password`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalLaunchPlanDto {
    pub executable: String,
    pub args: Vec<String>,
    pub ipc_endpoint: Option<String>,
    pub vlc_telnet_addr: Option<String>,
}

impl From<&ExternalLaunchPlan> for ExternalLaunchPlanDto {
    fn from(plan: &ExternalLaunchPlan) -> Self {
        Self {
            executable: plan.executable.to_string_lossy().into_owned(),
            args: plan.args.clone(),
            ipc_endpoint: plan.ipc_endpoint.clone(),
            vlc_telnet_addr: plan.vlc_telnet_addr.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrailerStartResultDto {
    pub mode: String,
    pub video_url: Option<String>,
    pub audio_url: Option<String>,
    pub mime_type: Option<String>,
    pub reason: Option<String>,
    pub letterbox_ratio: f64,
}

impl TrailerStartResultDto {
    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self {
            mode: "unavailable".to_owned(),
            video_url: None,
            audio_url: None,
            mime_type: None,
            reason: Some(reason.into()),
            letterbox_ratio: 1.0,
        }
    }
}

/// Encodes a trailer software frame matching `[seq:u32 LE][w:u32 LE][h:u32 LE] + BGRA8`.
pub fn encode_trailer_frame(seq: u32, width: u32, height: u32, bgra: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + bgra.len());
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.extend_from_slice(bgra);
    out
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SkipIntervalsQuery {
    #[serde(default)]
    pub imdb_id: Option<String>,
    #[serde(default)]
    pub tmdb_id: Option<i64>,
    #[serde(default)]
    pub mal_id: Option<u64>,
    #[serde(default)]
    pub media_type: Option<String>,
    #[serde(default)]
    pub season: Option<i32>,
    #[serde(default)]
    pub episode: Option<i32>,
    #[serde(default, alias = "duration_sec")]
    pub duration_secs: Option<f64>,
    #[serde(default)]
    pub anilist_id: Option<String>,
    #[serde(default)]
    pub chapters: Option<Vec<MpvChapter>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OnlineSubtitlesRequestDto {
    pub media_type: String,
    pub id: String,
    #[serde(default)]
    pub video_url: Option<String>,
    #[serde(default)]
    pub video_size_bytes: Option<u64>,
    #[serde(default)]
    pub season: Option<i32>,
    #[serde(default)]
    pub episode: Option<i32>,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub headers: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnlineSubtitleDto {
    pub id: String,
    pub url: String,
    pub language: String,
    pub name: String,
    pub addon_name: String,
    pub is_hearing_impaired: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubtitleFontDto {
    pub id: String,
    pub family_name: String,
    pub file_name: String,
    pub url: String,
}

// ---- `nuvio-sub://` strict URI parser & validator ----

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubResourceTarget {
    Font { filename: String },
    DownloadSubtitle { opaque_id: String, filename: String },
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Percent-decodes input exactly ONCE. Rejects truncated or non-hex escapes.
fn percent_decode_once(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

pub fn is_windows_reserved_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches([' ', '.']);
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn has_forbidden_sub_pattern(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    value.bytes().any(|b| b < 0x20 || b == 0x7f)
        || lower.contains("..")
        || lower.contains('\\')
        || lower.contains(r"\\?\")
        || lower.contains(r"\\.\")
        || lower.contains("unc\\")
        || lower.contains('\0')
}

/// Strictly validates `nuvio-sub://` URIs:
/// - `fonts/<filename>` -> `.ttf`/`.otf`/`.woff2`
/// - `downloads/<opaque_id>/<filename>` -> `.srt`/`.vtt`/`.ass`/`.ssa`/`.json`
/// Percent-decodes path ONCE and rejects double-encoding (`%25`), null bytes, `..`, `\`, `:`,
/// Windows verbatim UNC / device paths, reserved DOS names, NTFS ADS, queries, and fragments.
pub fn parse_sub_uri(raw_uri: &str) -> Option<(SubResourceTarget, &'static str)> {
    if raw_uri.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return None;
    }
    let lower_raw = raw_uri.to_ascii_lowercase();
    for forbidden in ["%25", "%2e", "%2f", "%5c", "%00", "%3a", "\\", ".."] {
        if lower_raw.contains(forbidden) {
            return None;
        }
    }
    let parsed = url::Url::parse(raw_uri).ok()?;
    let scheme = parsed.scheme();
    if scheme != "nuvio-sub" && scheme != "http" {
        return None;
    }
    let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    if !SUB_PROTOCOL_ALLOWED_HOSTS.contains(&host.as_str()) {
        return None;
    }
    if scheme == "http" && host != "nuvio-sub.localhost" {
        return None;
    }
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }

    let raw_path = parsed.path().strip_prefix('/')?;
    if raw_path.is_empty() || raw_path.contains("//") || raw_path.ends_with('/') {
        return None;
    }
    let decoded_path = percent_decode_once(raw_path)?;
    // Reject any remaining '%' (double-encoding) or traversal/control/Windows device patterns.
    if decoded_path.contains('%')
        || decoded_path.contains(':')
        || has_forbidden_sub_pattern(&decoded_path)
    {
        return None;
    }
    let parts: Vec<&str> = decoded_path.split('/').collect();
    match parts.as_slice() {
        ["fonts", filename] => {
            let mime = font_mime_for_safe_filename(filename)?;
            Some((
                SubResourceTarget::Font {
                    filename: (*filename).to_owned(),
                },
                mime,
            ))
        }
        ["downloads", opaque_id, filename] => {
            if !is_safe_opaque_id(opaque_id) || is_windows_reserved_device_name(opaque_id) {
                return None;
            }
            let mime = subtitle_mime_for_safe_filename(filename)?;
            Some((
                SubResourceTarget::DownloadSubtitle {
                    opaque_id: (*opaque_id).to_owned(),
                    filename: (*filename).to_owned(),
                },
                mime,
            ))
        }
        _ => None,
    }
}

pub fn is_safe_sub_filename(name: &str, allowed_exts: &[&str]) -> Option<&'static str> {
    if name.is_empty() || name.len() > 128 || name == "." || name == ".." {
        return None;
    }
    if name.contains('/')
        || name.contains('\\')
        || name.contains(':')
        || name.contains('%')
        || name.contains('\0')
    {
        return None;
    }
    if is_windows_reserved_device_name(name) {
        return None;
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return None;
    }
    if name.starts_with('.') || name.contains("..") {
        return None;
    }
    let (stem, ext) = name.rsplit_once('.')?;
    if stem.is_empty() {
        return None;
    }
    let lower_ext = ext.to_ascii_lowercase();
    allowed_exts
        .iter()
        .copied()
        .find(|&allowed| allowed == lower_ext)
        .map(|_| match lower_ext.as_str() {
            "ttf" => "font/ttf",
            "otf" => "font/otf",
            "woff2" => "font/woff2",
            "vtt" => "text/vtt; charset=utf-8",
            "srt" | "ass" | "ssa" => "text/plain; charset=utf-8",
            "json" => "application/json; charset=utf-8",
            _ => "application/octet-stream",
        })
}

fn font_mime_for_safe_filename(name: &str) -> Option<&'static str> {
    is_safe_sub_filename(name, ALLOWED_FONT_EXTENSIONS)
}

fn subtitle_mime_for_safe_filename(name: &str) -> Option<&'static str> {
    is_safe_sub_filename(name, ALLOWED_SUB_EXTENSIONS)
}

pub fn ensure_not_symlink_or_reparse(path: &Path) -> Result<(), AppError> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Err(AppError::InvalidPath("refusing symlink path".to_owned()));
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(AppError::InvalidPath(
                "refusing NTFS reparse point".to_owned(),
            ));
        }
    }
    Ok(())
}

/// Resolves and canonicalizes a `SubResourceTarget` strictly inside its allowed root directory,
/// checking symlink/reparse-point status on every ancestor directory component and the final file.
pub fn resolve_sub_file_path(
    fonts_dir: &Path,
    downloads_dir: &Path,
    target: &SubResourceTarget,
) -> Result<PathBuf, AppError> {
    let (ancestors, root, candidate): (Vec<PathBuf>, PathBuf, PathBuf) = match target {
        SubResourceTarget::Font { filename } => {
            if font_mime_for_safe_filename(filename).is_none() {
                return Err(AppError::InvalidPath("disallowed font filename".to_owned()));
            }
            (
                vec![fonts_dir.to_path_buf()],
                fonts_dir.to_path_buf(),
                fonts_dir.join(filename),
            )
        }
        SubResourceTarget::DownloadSubtitle {
            opaque_id,
            filename,
        } => {
            if !is_safe_opaque_id(opaque_id)
                || is_windows_reserved_device_name(opaque_id)
                || subtitle_mime_for_safe_filename(filename).is_none()
            {
                return Err(AppError::InvalidPath(
                    "disallowed download subtitle path".to_owned(),
                ));
            }
            let item_dir = downloads_dir.join(opaque_id);
            let item_subs = item_dir.join(".subtitles");
            (
                vec![downloads_dir.to_path_buf(), item_dir, item_subs.clone()],
                item_subs.clone(),
                item_subs.join(filename),
            )
        }
    };
    for ancestor in &ancestors {
        if !ancestor.exists() {
            return Err(AppError::NotFound("subtitle resource not found".to_owned()));
        }
        ensure_not_symlink_or_reparse(ancestor)?;
        if !ancestor.is_dir() {
            return Err(AppError::InvalidPath(
                "subtitle ancestor is not a directory".to_owned(),
            ));
        }
    }
    if !candidate.exists() {
        return Err(AppError::NotFound("subtitle resource not found".to_owned()));
    }
    ensure_not_symlink_or_reparse(&candidate)?;
    if !candidate.is_file() {
        return Err(AppError::NotFound("subtitle resource not found".to_owned()));
    }
    let canon_root = fs::canonicalize(&root)?;
    let canon_file = fs::canonicalize(&candidate)?;
    if !canon_file.starts_with(&canon_root) || canon_file == canon_root {
        return Err(AppError::InvalidPath(
            "resolved subtitle path escapes root".to_owned(),
        ));
    }
    Ok(canon_file)
}

fn sanitize_font_filename(source_path: &Path) -> Result<String, AppError> {
    let ext = source_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .filter(|s| matches!(s.as_str(), "ttf" | "otf"))
        .ok_or_else(|| AppError::InvalidArgument("only .ttf and .otf fonts can be imported".to_owned()))?;
    let raw_stem = source_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("font");
    let clean_stem: String = raw_stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .take(80)
        .collect();
    let stem = clean_stem.trim_matches('_');
    let stem = if stem.is_empty() { "font" } else { stem };
    let candidate = format!("{stem}.{ext}");
    if font_mime_for_safe_filename(&candidate).is_none() {
        return Err(AppError::InvalidArgument("invalid font filename".to_owned()));
    }
    Ok(candidate)
}

fn sanitize_subtitle_style(mut style: SubtitleStyle) -> SubtitleStyle {
    style.outline_size = if style.outline_size.is_finite() {
        style.outline_size.clamp(0.0, 8.0)
    } else {
        2.0
    };
    style.font_size_sp = if style.font_size_sp.is_finite() {
        style.font_size_sp.clamp(6.0, 40.0)
    } else {
        18.0
    };
    style.bottom_offset = if style.bottom_offset.is_finite() {
        style.bottom_offset.clamp(0.0, 100.0)
    } else {
        10.0
    };
    style.shadow_offset = if style.shadow_offset.is_finite() {
        style.shadow_offset.clamp(0.0, 10.0)
    } else {
        1.0
    };
    style.shadow_blur = if style.shadow_blur.is_finite() {
        style.shadow_blur.clamp(0.0, 10.0)
    } else {
        0.0
    };
    style
}

fn introdb_vault_key(profile_index: i64) -> String {
    format!("p{profile_index}:introdb:api_key")
}

pub fn validate_custom_executable_path(raw: &str) -> Result<PathBuf, AppError> {
    if raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(AppError::InvalidArgument(
            "custom player path contains forbidden control characters".to_owned(),
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::InvalidArgument(
            "custom player path is empty".to_owned(),
        ));
    }
    let path = PathBuf::from(trimmed);
    if is_disallowed_script_executable(&path) {
        return Err(AppError::InvalidArgument(
            "script executables and alternate data streams are not allowed as custom external players"
                .to_owned(),
        ));
    }
    if !path.exists() {
        return Err(AppError::NotFound(format!(
            "custom player executable not found: {}",
            path.display()
        )));
    }
    ensure_not_symlink_or_reparse(&path)?;
    if !path.is_file() {
        return Err(AppError::InvalidArgument(
            "custom player path must point to a file".to_owned(),
        ));
    }
    Ok(path)
}

fn load_custom_player_path(facade: &AppFacade) -> Option<PathBuf> {
    let raw = facade
        .storage
        .get_kv(KV_EXTERNAL_PLAYER_CUSTOM)
        .ok()
        .flatten()?;
    let decoded = serde_json::from_str::<String>(&raw).unwrap_or(raw);
    let trimmed = decoded.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return None;
    }
    let p = PathBuf::from(trimmed);
    if is_disallowed_script_executable(&p) {
        return None;
    }
    Some(p)
}

// ---- `AppFacade` Phase 5 methods ----

fn is_remote_http_url(raw: &str) -> bool {
    nuvio_core::validate_url_for_ssrf(raw, false).is_ok()
}

fn sanitize_subtitle_hash_headers(raw: Option<&BTreeMap<String, String>>) -> Vec<(String, String)> {
    let Some(map) = raw else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(map.len());
    for (k, v) in map {
        let key = k.trim();
        let val = v.trim();
        if key.is_empty()
            || val.is_empty()
            || key.eq_ignore_ascii_case("range")
            || key.eq_ignore_ascii_case("host")
            || key.eq_ignore_ascii_case("content-length")
            || key.eq_ignore_ascii_case("transfer-encoding")
            || key.eq_ignore_ascii_case("accept-encoding")
        {
            continue;
        }
        out.push((key.to_owned(), val.to_owned()));
    }
    out
}

fn merge_missing_headers(target: &mut Vec<(String, String)>, defaults: Vec<(String, String)>) {
    for (k, v) in defaults {
        if !target.iter().any(|(existing, _)| existing.eq_ignore_ascii_case(&k)) {
            target.push((k, v));
        }
    }
}

impl AppFacade {
    fn media_server_auth_headers_for_connection(
        &self,
        profile_index: i64,
        conn: &nuvio_streams::servers::ServerConnection,
    ) -> Vec<(String, String)> {
        let Ok((Some(token), _)) = self.media_server_store.load_tokens(profile_index, &conn.id) else {
            return Vec::new();
        };
        if token.trim().is_empty() {
            return Vec::new();
        }
        match conn.provider_id.as_str() {
            nuvio_streams::servers::PLEX_ID => {
                vec![(nuvio_streams::servers::PLEX_TOKEN_HEADER.to_owned(), token)]
            }
            nuvio_streams::servers::JELLYFIN_ID => self
                .jellyfin_provider
                .authorization_headers(&token)
                .into_iter()
                .collect(),
            nuvio_streams::servers::EMBY_ID => self
                .emby_provider
                .authorization_headers(&token)
                .into_iter()
                .collect(),
            nuvio_streams::servers::SILO_ID => match nuvio_streams::servers::parse_credential(&token)
            {
                Ok(cred) => {
                    let mut headers = vec![
                        ("Authorization".to_owned(), format!("Bearer {}", cred.access)),
                        ("X-Profile-Id".to_owned(), cred.profile_id),
                    ];
                    if let Some(pt) = cred.profile_token {
                        headers.push(("X-Profile-Token".to_owned(), pt));
                    }
                    headers
                }
                Err(_) => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    /// Resolves `(allow_private_network, same_origin_headers)` for OpenSubtitles byte hashing.
    /// Grants `allow_private_network = true` strictly for the active P2P loopback stream, active
    /// Usenet sidecar loopback stream, or an enabled configured media-server origin.
    async fn resolve_subtitle_hash_target(
        &self,
        profile_index: i64,
        video_url: &str,
        request_headers: Option<&BTreeMap<String, String>>,
    ) -> Option<(bool, Vec<(String, String)>)> {
        let trimmed = video_url.trim();
        let parsed = url::Url::parse(trimmed).ok()?;
        if !matches!(parsed.scheme(), "http" | "https")
            || parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
        {
            return None;
        }
        let is_public = is_remote_http_url(trimmed);
        let target_origin = parsed.origin().ascii_serialization();
        let mut headers = sanitize_subtitle_hash_headers(request_headers);

        if self
            .p2p_backend
            .active_playback_stream_url()
            .await
            .as_deref()
            .is_some_and(|u| u.trim() == trimmed)
        {
            return Some((true, headers));
        }

        if let Some((active_url, usenet_headers)) =
            self.usenet_sidecar.active_playback_context().await
            && active_url.trim() == trimmed
        {
            merge_missing_headers(&mut headers, usenet_headers);
            return Some((true, headers));
        }

        if let Ok(servers) = self.media_server_store.list(profile_index)
            && let Some(conn) = servers.into_iter().find(|c| {
                c.enabled
                    && url::Url::parse(c.address.trim())
                        .ok()
                        .is_some_and(|u| u.origin().ascii_serialization() == target_origin)
            })
        {
            let auth_headers = self.media_server_auth_headers_for_connection(profile_index, &conn);
            merge_missing_headers(&mut headers, auth_headers);
            return Some((!is_public, headers));
        }

        if is_public {
            Some((false, headers))
        } else {
            None
        }
    }
    pub fn subtitle_fonts_dir(&self) -> PathBuf {
        self.storage.paths().cache_dir.join(SUBTITLE_FONTS_DIR_NAME)
    }

    pub fn set_current_stream_clear_key(&self, has_clear_key: bool) {
        self.current_stream_has_clear_key
            .store(has_clear_key, Ordering::Release);
    }

    pub fn current_stream_has_clear_key(&self) -> bool {
        self.current_stream_has_clear_key.load(Ordering::Acquire)
    }

    pub fn trailer_set_muted(&self, muted: bool) {
        self.trailer_muted.store(muted, Ordering::Release);
    }

    pub fn trailer_is_muted(&self) -> bool {
        self.trailer_muted.load(Ordering::Acquire)
    }

    pub async fn wait_trailer_reap_tick() {
        tokio::time::sleep(std::time::Duration::from_secs(10)).await;
    }

    pub fn external_players_list(&self) -> Vec<ExternalPlayerInfoDto> {
        let custom_path = load_custom_player_path(self);
        let discovered = discover_players(custom_path.as_deref());
        let matches_custom = |p: &Path| -> bool {
            custom_path.as_deref().is_some_and(|c| {
                if cfg!(target_os = "windows") {
                    p.to_string_lossy().eq_ignore_ascii_case(&c.to_string_lossy())
                } else {
                    p == c
                }
            })
        };
        let mut has_user_custom = false;
        let mut out: Vec<ExternalPlayerInfoDto> = discovered
            .into_iter()
            .map(|p| {
                let is_user_custom = matches_custom(&p.executable);
                if is_user_custom {
                    has_user_custom = true;
                }
                let id = if is_user_custom {
                    ExternalPlayerKind::Custom.as_id().to_owned()
                } else if p.kind == ExternalPlayerKind::Custom {
                    format!(
                        "discovered-{}",
                        p.name
                            .chars()
                            .map(|c| if c.is_ascii_alphanumeric() {
                                c.to_ascii_lowercase()
                            } else {
                                '-'
                            })
                            .collect::<String>()
                    )
                } else {
                    p.id
                };
                ExternalPlayerInfoDto {
                    id,
                    kind: p.kind,
                    name: p.name,
                    executable_path: Some(p.executable.to_string_lossy().into_owned()),
                    available: true,
                    supports_ipc: p.supports_ipc,
                }
            })
            .collect();
        if !has_user_custom {
            let (executable_path, available) = match custom_path {
                Some(ref p) => (Some(p.to_string_lossy().into_owned()), p.is_file()),
                None => (None, false),
            };
            let name = custom_path
                .as_deref()
                .and_then(|p| p.file_stem())
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("Custom Player")
                .to_owned();
            out.push(ExternalPlayerInfoDto {
                id: ExternalPlayerKind::Custom.as_id().to_owned(),
                kind: ExternalPlayerKind::Custom,
                name,
                executable_path,
                available,
                supports_ipc: false,
            });
        }
        out
    }

    pub fn external_players_set_custom(
        &self,
        path: Option<String>,
    ) -> Result<Vec<ExternalPlayerInfoDto>, AppError> {
        match path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => {
                let valid = validate_custom_executable_path(raw)?;
                let encoded = serde_json::to_string(&valid.to_string_lossy().into_owned())?;
                self.storage.set_kv(KV_EXTERNAL_PLAYER_CUSTOM, &encoded)?;
            }
            None => {
                self.storage.delete_kv(KV_EXTERNAL_PLAYER_CUSTOM)?;
            }
        }
        Ok(self.external_players_list())
    }

    pub fn external_player_build_launch_plan(
        &self,
        req: &ExternalPlayerLaunchInput,
    ) -> Result<(DiscoveredPlayer, ExternalLaunchPlan), AppError> {
        // Watch Party anti-desync guard: external players cannot run during an active room.
        if self.party_active.load(Ordering::Acquire) {
            return Err(AppError::InvalidArgument(
                "External player is disabled while a Watch Party is active".to_owned(),
            ));
        }
        let custom_override = match req
            .custom_executable
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => Some(validate_custom_executable_path(raw)?),
            None => load_custom_player_path(self),
        };
        let players = discover_players(custom_override.as_deref());
        let player = if req.kind == ExternalPlayerKind::Custom {
            let preferred = custom_override.as_deref().and_then(|c| {
                players.iter().find(|p| {
                    if cfg!(target_os = "windows") {
                        p.executable
                            .to_string_lossy()
                            .eq_ignore_ascii_case(&c.to_string_lossy())
                    } else {
                        p.executable == c
                    }
                })
                .cloned()
            });
            preferred
                .or_else(|| players.into_iter().find(|p| p.kind == req.kind))
        } else {
            players.into_iter().find(|p| p.kind == req.kind)
        }
        .ok_or_else(|| {
            AppError::NotFound(format!(
                "external player '{}' not found",
                req.kind.as_id()
            ))
        })?;
        // P1-26: block ClearKey/DRM streams using BOTH caller flag AND active playback state.
        let has_clear_key = req.has_clear_key || self.current_stream_has_clear_key();
        let launch_req = ExternalLaunchRequest {
            source_url: req.source_url.clone(),
            title: req.title.clone(),
            start_position_ms: req.start_position_ms,
            duration_ms: None,
            headers: req.headers.clone(),
            subtitles: req.subtitles.clone(),
            has_clear_key,
        };
        let plan = build_launch_plan(&player, &launch_req)?;
        Ok((player, plan))
    }

    pub fn record_watch_progress(
        &self,
        profile_index: i64,
        content_id: &str,
        content_type: &str,
        season: Option<i32>,
        episode: Option<i32>,
        position_ms: i64,
        duration_ms: i64,
        timestamp_ms: i64,
    ) -> Result<(), AppError> {
        let cid = content_id.trim();
        if cid.is_empty() || duration_ms <= 0 || position_ms < 0 {
            return Ok(());
        }
        let ctype = if content_type.trim().is_empty() {
            if season.is_some() && episode.is_some() {
                "series"
            } else {
                "movie"
            }
        } else {
            content_type.trim()
        };
        let progress_key = match (season, episode) {
            (Some(s), Some(e)) => format!("{cid}:{s}:{e}"),
            _ => cid.to_owned(),
        };
        let video_id = progress_key.clone();
        self.storage.with_conn(|conn| {
            conn.execute(
                "INSERT INTO watch_progress
                    (profile_index, progress_key, content_id, content_type, video_id, season, episode, position_ms, duration_ms, last_watched, dirty)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 1)
                 ON CONFLICT(profile_index, progress_key) DO UPDATE SET
                    position_ms = excluded.position_ms,
                    duration_ms = excluded.duration_ms,
                    last_watched = excluded.last_watched,
                    dirty = 1",
                (
                    profile_index,
                    progress_key,
                    cid,
                    ctype,
                    video_id,
                    season,
                    episode,
                    position_ms.min(duration_ms),
                    duration_ms,
                    timestamp_ms,
                ),
            )?;
            Ok(())
        })?;
        self.invalidate_home_cache();
        Ok(())
    }

    pub async fn trailer_resolve(
        &self,
        url_or_key: &str,
        is_hover: bool,
    ) -> TrailerStartResultDto {
        let _ = extract_youtube_video_id(url_or_key);
        let cancel = CancellationToken::new();
        if is_hover {
            if let Ok(mut guard) = self.trailer_resolve_cancel.lock() {
                if let Some(prev) = guard.replace(cancel.clone()) {
                    prev.cancel();
                }
            }
        }
        match self.trailer_extractor.extract(url_or_key, cancel).await {
            Ok(src) => match src.mode {
                TrailerMode::Html5Direct | TrailerMode::Html5Proxy => TrailerStartResultDto {
                    mode: "html5_video".to_owned(),
                    video_url: Some(src.video_url),
                    audio_url: src.audio_url,
                    mime_type: Some(src.mime_type),
                    reason: None,
                    letterbox_ratio: 16.0 / 9.0,
                },
                // Do not pretend to start headless mpv frames when no BGRA8 software readback producer is active.
                TrailerMode::MpvHeadlessFrames => TrailerStartResultDto::unavailable(
                    "Software frame readback is unavailable for adaptive/VP9/AV1 trailer streams",
                ),
            },
            Err(err) => TrailerStartResultDto::unavailable(err.to_string()),
        }
    }

    pub async fn skip_fetch_intervals(
        &self,
        req: SkipIntervalsQuery,
    ) -> Result<Vec<SkipInterval>, AppError> {
        let media_type = req
            .media_type
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(if req.season.is_some() || req.episode.is_some() {
                "series"
            } else {
                "movie"
            });
        let is_movie = media_type.eq_ignore_ascii_case("movie");
        let duration_secs = req.duration_secs.unwrap_or(0.0);
        let duration_ms = if duration_secs.is_finite() && duration_secs > 0.0 {
            (duration_secs * 1_000.0).round() as i64
        } else {
            0
        };
        let chapter_intervals = req
            .chapters
            .as_deref()
            .map(|ch| ChapterSkipIntervals::from_chapters(ch, duration_ms))
            .unwrap_or_default();

        let imdb_id = req
            .imdb_id
            .as_deref()
            .map(str::trim)
            .filter(|s| s.starts_with("tt"))
            .map(str::to_owned);
        let mal_id = req.mal_id.map(|id| id.to_string());
        let anilist_id = req
            .anilist_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let season = req.season;
        let episode = req.episode;

        let mut introdb_res: Vec<SkipInterval> = Vec::new();
        let mut aniskip_res: Vec<SkipInterval> = Vec::new();
        let mut animeskip_res: Vec<SkipInterval> = Vec::new();

        let mut tasks = JoinSet::new();
        if let Some(imdb) = imdb_id {
            let client = std::sync::Arc::clone(&self.skip_client);
            tasks.spawn(async move {
                let items = if is_movie {
                    client.fetch_introdb_movie_segments(&imdb).await
                } else if let (Some(s), Some(e)) = (season, episode) {
                    client.fetch_introdb_segments(&imdb, s, e).await
                } else {
                    Ok(Vec::new())
                };
                ("introdb", items.unwrap_or_default())
            });
        }
        if let (Some(mal), Some(ep)) = (mal_id, episode.filter(|&e| e > 0)) {
            let client = std::sync::Arc::clone(&self.skip_client);
            tasks.spawn(async move {
                let items = client
                    .fetch_aniskip_times(&mal, ep as u32, duration_secs)
                    .await
                    .unwrap_or_default();
                ("aniskip", items)
            });
        }
        if let (Some(anilist), Some(ep)) = (anilist_id, episode.filter(|&e| e > 0)) {
            let client = std::sync::Arc::clone(&self.skip_client);
            let animeskip_cid = std::env::var("NUVIO_ANIMESKIP_CLIENT_ID").unwrap_or_default();
            if !animeskip_cid.trim().is_empty() {
                tasks.spawn(async move {
                    let s = season.filter(|&v| v > 0).map(|v| v as u32);
                    let items = client
                        .fetch_animeskip_times(&animeskip_cid, &anilist, ep as u32, s)
                        .await
                        .unwrap_or_default();
                    ("animeskip", items)
                });
            }
        }
        while let Some(joined) = tasks.join_next().await {
            if let Ok((name, items)) = joined {
                match name {
                    "introdb" => introdb_res = items,
                    "aniskip" => aniskip_res = items,
                    "animeskip" => animeskip_res = items,
                    _ => {}
                }
            }
        }

        let api_merged = merge_by_priority(&[&introdb_res, &aniskip_res, &animeskip_res]);
        Ok(merge_skip_intervals(&api_merged, &chapter_intervals, is_movie))
    }

    pub async fn skip_submit_intro(&self, req: SubmitIntroRequest) -> Result<(), AppError> {
        validate_submit_intro(&req, None)?;
        let profile_index = self.active_profile_index();
        let api_key = self
            .storage
            .vault()
            .get_secret(&introdb_vault_key(profile_index))?
            .or_else(|| self.storage.vault().get_secret(INTRODB_API_KEY_DEFAULT_KEY).ok().flatten())
            .ok_or_else(|| {
                AppError::Auth("IntroDB API key is not configured.".to_owned())
            })?;
        let ok = self.skip_client.submit_intro(&api_key, &req, None).await?;
        if !ok {
            return Err(AppError::Platform(
                "IntroDB submission endpoint is not configured or rejected the request.".to_owned(),
            ));
        }
        Ok(())
    }

    pub async fn skip_parental_guide(&self, imdb_id: &str) -> Result<ParentalGuideResult, AppError> {
        Ok(self
            .parental_client
            .get_parental_guide(imdb_id)
            .await?
            .unwrap_or_default())
    }

    pub async fn subtitles_fetch_online(
        &self,
        req: OnlineSubtitlesRequestDto,
    ) -> Result<Vec<OnlineSubtitleDto>, AppError> {
        let profile_index = self.active_profile_index();
        let video_id = match (req.season, req.episode) {
            (Some(s), Some(e)) if !req.id.contains(':') => format!("{}:{s}:{e}", req.id.trim()),
            _ => req.id.trim().to_owned(),
        };
        if video_id.is_empty() {
            return Ok(Vec::new());
        }
        let _ = self.addon_repo.hydrate_missing_manifests(profile_index).await;
        let addons = self.addon_repo.list(profile_index)?;
        let sub_addons: Vec<_> = addons
            .into_iter()
            .filter(|a| {
                a.is_active()
                    && a.manifest
                        .as_ref()
                        .is_some_and(|m| m.supports_subtitle_resource(&req.media_type, &video_id))
            })
            .collect();
        if sub_addons.is_empty() {
            return Ok(Vec::new());
        }

        let mut base_extras = SubtitleLookupExtras {
            video_hash: None,
            video_size: req.video_size_bytes,
            filename: req.filename.clone(),
        };
        // Use pooled SSRF-guarded client (`SafeDnsResolver` + `Policy::none()`): allow private
        // network ONLY for active P2P/Usenet loopback streams or configured media-server origins,
        // and forward same-origin headers so authenticated remote/LAN servers can compute hashes.
        if let Some(url) = req.video_url.as_deref()
            && let Some((allow_private, hash_headers)) = self
                .resolve_subtitle_hash_target(profile_index, url, req.headers.as_ref())
                .await
            && let Ok(hash_http) = nuvio_core::shared_ssrf_http_client(allow_private)
            && let Ok(Some((hash, size))) =
                nuvio_streams::subtitles::compute_opensubtitles_hash_http_with_policy(
                    &hash_http,
                    url,
                    &hash_headers,
                    allow_private,
                )
                .await
        {
            base_extras.video_hash = Some(hash);
            if base_extras.video_size.is_none() {
                base_extras.video_size = Some(size);
            }
        }

        let mut tasks = JoinSet::new();
        for addon in sub_addons {
            let client = self.addon_client.clone();
            let manifest_url = addon.manifest_url.clone();
            let source_name = addon
                .user_set_name
                .clone()
                .or_else(|| addon.manifest.as_ref().map(|m| m.name.clone()))
                .unwrap_or_else(|| addon.manifest_url.clone());
            let media_type = req.media_type.clone();
            let vid = video_id.clone();
            let extras = base_extras.clone();
            tasks.spawn(async move {
                let res = fetch_online_subtitles(
                    &client,
                    &manifest_url,
                    &media_type,
                    &vid,
                    None,
                    &[],
                    extras,
                )
                .await;
                (source_name, res.map(|(items, _)| items).unwrap_or_default())
            });
        }

        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut idx = 0usize;
        while let Some(joined) = tasks.join_next().await {
            let Ok((source, items)) = joined else {
                continue;
            };
            for sub in items {
                let dedup = (sub.url.clone(), sub.language.to_ascii_lowercase());
                if !seen.insert(dedup) {
                    continue;
                }
                let raw_label = sub
                    .name
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| sub.language.clone());
                let lower = raw_label.to_ascii_lowercase();
                let is_hi = lower.contains("sdh")
                    || lower.contains("hearing")
                    || lower.contains("[hi]")
                    || lower.contains("(hi)")
                    || lower.contains(" cc");
                out.push(OnlineSubtitleDto {
                    id: format!("sub-{idx}"),
                    url: sub.url,
                    language: sub.language,
                    name: raw_label,
                    addon_name: source.clone(),
                    is_hearing_impaired: is_hi,
                });
                idx += 1;
            }
        }
        Ok(out)
    }

    pub fn subtitles_get_style(&self) -> Result<SubtitleStyle, AppError> {
        let profile_index = self.active_profile_index();
        let mut style = match self
            .storage
            .get_profile_setting(profile_index, NS_SUBTITLE_STYLE)?
        {
            Some(raw) => serde_json::from_str::<SubtitleStyle>(&raw).unwrap_or_default(),
            None => SubtitleStyle::default(),
        };
        if style.fonts_dir.is_none() {
            let dir = self.subtitle_fonts_dir();
            if dir.is_dir() {
                style.fonts_dir = Some(dir.to_string_lossy().into_owned());
            }
        }
        Ok(style)
    }

    pub fn subtitles_set_style(&self, style: SubtitleStyle) -> Result<SubtitleStyle, AppError> {
        let profile_index = self.active_profile_index();
        let sanitized = sanitize_subtitle_style(style);
        let json = serde_json::to_string(&sanitized)?;
        self.storage
            .set_profile_setting(profile_index, NS_SUBTITLE_STYLE, &json)?;
        Ok(sanitized)
    }

    pub fn subtitles_list_fonts(&self) -> Result<Vec<SubtitleFontDto>, AppError> {
        let dir = self.subtitle_fonts_dir();
        if !dir.is_dir() {
            return Ok(Vec::new());
        }
        ensure_not_symlink_or_reparse(&dir)?;
        let mut out = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if ensure_not_symlink_or_reparse(&path).is_err() {
                continue;
            }
            if !path.is_file() {
                continue;
            }
            let Some(filename) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if font_mime_for_safe_filename(filename).is_none() {
                continue;
            }
            let name = match fs::metadata(&path) {
                Ok(m) if m.len() <= MAX_SUBTITLE_FONT_BYTES as u64 => {
                    fs::read(&path)
                        .ok()
                        .and_then(|b| parse_opentype_family_name(&b).ok())
                        .unwrap_or_else(|| {
                            path.file_stem()
                                .and_then(|s| s.to_str())
                                .unwrap_or(filename)
                                .to_owned()
                        })
                }
                _ => continue,
            };
            out.push(SubtitleFontDto {
                id: filename.to_owned(),
                family_name: name,
                file_name: filename.to_owned(),
                url: format!("fonts/{filename}"),
            });
        }
        out.sort_by(|a, b| {
            a.family_name
                .to_ascii_lowercase()
                .cmp(&b.family_name.to_ascii_lowercase())
        });
        Ok(out)
    }

    pub fn subtitles_import_font_from_path(&self, source_path: &Path) -> Result<SubtitleFontDto, AppError> {
        ensure_not_symlink_or_reparse(source_path)?;
        let meta = fs::metadata(source_path)?;
        if !meta.is_file() {
            return Err(AppError::InvalidArgument("selected path is not a file".to_owned()));
        }
        if meta.len() > MAX_SUBTITLE_FONT_BYTES as u64 {
            return Err(AppError::InvalidArgument(format!(
                "font exceeds {MAX_SUBTITLE_FONT_BYTES} byte limit"
            )));
        }
        let bytes = fs::read(source_path)?;
        let family_name = parse_opentype_family_name(&bytes)?;
        let safe_filename = sanitize_font_filename(source_path)?;

        let dir = self.subtitle_fonts_dir();
        fs::create_dir_all(&dir)?;
        ensure_not_symlink_or_reparse(&dir)?;
        let dest = dir.join(&safe_filename);
        static FONT_TMP_SEQ: AtomicU64 = AtomicU64::new(0);
        let nonce = FONT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!("{safe_filename}.{}.{nonce}.tmp", std::process::id()));
        fs::write(&tmp, &bytes)?;
        if let Err(err) = fs::rename(&tmp, &dest) {
            let _ = fs::remove_file(&tmp);
            return Err(err.into());
        }
        Ok(SubtitleFontDto {
            id: safe_filename.clone(),
            family_name,
            file_name: safe_filename.clone(),
            url: format!("fonts/{safe_filename}"),
        })
    }

    pub fn subtitles_remove_font(&self, filename: &str) -> Result<Vec<SubtitleFontDto>, AppError> {
        let trimmed = filename.trim();
        if font_mime_for_safe_filename(trimmed).is_none() {
            return Err(AppError::InvalidPath("invalid subtitle font filename".to_owned()));
        }
        let dir = self.subtitle_fonts_dir();
        if dir.is_dir() {
            ensure_not_symlink_or_reparse(&dir)?;
            let target = dir.join(trimmed);
            if target.exists() {
                ensure_not_symlink_or_reparse(&target)?;
                let canon_dir = fs::canonicalize(&dir)?;
                let canon_target = fs::canonicalize(&target)?;
                if !canon_target.starts_with(&canon_dir) || canon_target == canon_dir {
                    return Err(AppError::InvalidPath("font path escapes root".to_owned()));
                }
                fs::remove_file(&canon_target)?;
            }
        }
        self.subtitles_list_fonts()
    }

    pub fn apply_subtitle_style_action(&self, action: &PlayerAction) -> Result<Option<SubtitleStyle>, AppError> {
        match action {
            PlayerAction::SetSubtitleStyle { style } => Ok(Some(self.subtitles_set_style(style.clone())?)),
            PlayerAction::SubtitleStyleReset => Ok(Some(self.subtitles_set_style(SubtitleStyle::default())?)),
            _ => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use nuvio_core::{AppPaths, AppStorage};
    use nuvio_mpv::ActionLane;

    use crate::host::{AppEvent, BoxFuture, FileDialogSpec, PlayerTelemetry, TrailerFrame, UiHost, WindowAction};

    struct NoopHost;
    impl UiHost for NoopHost {
        fn emit_event(&self, _event: AppEvent) {}
        fn push_telemetry(&self, _frame: PlayerTelemetry) {}
        fn push_trailer_frame(&self, _frame: TrailerFrame) {}
        fn request_window_action(&self, _action: WindowAction) {}
        fn open_file_dialog(&self, _spec: FileDialogSpec) -> BoxFuture<'static, Option<PathBuf>> {
            Box::pin(async { None })
        }
        fn open_external_url(&self, _url: String) -> Result<(), AppError> { Ok(()) }
        fn clipboard_write(&self, _text: String) -> Result<(), AppError> { Ok(()) }
        fn locale_changed(&self, _tag: String, _is_rtl: bool) {}
    }

    fn setup(tag: &str) -> (PathBuf, AppFacade) {
        let root = std::env::temp_dir().join(format!("nuvio-app-p5-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let paths = AppPaths::from_roots(root.join("data"), root.join("cache"), None);
        let storage = AppStorage::open(paths).unwrap();
        let facade = AppFacade::from_storage(storage, Arc::new(NoopHost), None).unwrap();
        (root, facade)
    }

    fn minimal_valid_ttf(family: &str) -> Vec<u8> {
        let utf16: Vec<u8> = family
            .encode_utf16()
            .flat_map(|u| u.to_be_bytes())
            .collect();
        let mut name_table = Vec::new();
        name_table.extend_from_slice(&0u16.to_be_bytes()); // format 0
        name_table.extend_from_slice(&1u16.to_be_bytes()); // count 1
        name_table.extend_from_slice(&18u16.to_be_bytes()); // stringOffset = 6 + 12
        // NameRecord: platformID=3 (Windows), encoding=1, lang=0x0409, nameID=1, len, offset=0
        name_table.extend_from_slice(&3u16.to_be_bytes());
        name_table.extend_from_slice(&1u16.to_be_bytes());
        name_table.extend_from_slice(&0x0409u16.to_be_bytes());
        name_table.extend_from_slice(&1u16.to_be_bytes());
        name_table.extend_from_slice(&(utf16.len() as u16).to_be_bytes());
        name_table.extend_from_slice(&0u16.to_be_bytes());
        name_table.extend_from_slice(&utf16);

        let mut font = Vec::new();
        font.extend_from_slice(&[0x00, 0x01, 0x00, 0x00]); // TTF sfnt
        font.extend_from_slice(&1u16.to_be_bytes()); // numTables
        font.extend_from_slice(&0u16.to_be_bytes());
        font.extend_from_slice(&0u16.to_be_bytes());
        font.extend_from_slice(&0u16.to_be_bytes());
        // Table record for 'name'
        font.extend_from_slice(b"name");
        font.extend_from_slice(&0u32.to_be_bytes()); // checksum
        font.extend_from_slice(&28u32.to_be_bytes()); // offset = 12 + 16
        font.extend_from_slice(&(name_table.len() as u32).to_be_bytes());
        font.extend_from_slice(&name_table);
        font
    }

    #[test]
    fn player_action_routes_all_three_lanes_and_validates() {
        let core = PlayerAction::SeekRelative { delta_secs: 10.0 };
        assert_eq!(core.lane(), ActionLane::MpvCore);
        assert!(core.validate().is_ok());

        let pip = PlayerAction::PictureInPicture;
        assert_eq!(pip.lane(), ActionLane::SurfacePip);
        assert!(pip.validate().is_ok());

        let host = PlayerAction::Sources;
        assert_eq!(host.lane(), ActionLane::AppHost);
        assert!(host.validate().is_ok());

        let bad_chat = PlayerAction::PartyChatSend { text: "   ".to_owned() };
        assert!(bad_chat.validate().is_err());

        let json = serde_json::to_string(&PlayerAction::SetPipLocked { locked: true }).unwrap();
        assert_eq!(json, r#"{"type":"setPipLocked","locked":true}"#);
        let parsed: PlayerAction = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, PlayerAction::SetPipLocked { locked: true });
    }

    #[test]
    fn encode_trailer_frame_has_exact_le_header() {
        let bgra = [1u8, 2, 3, 255];
        let encoded = encode_trailer_frame(42, 16, 9, &bgra);
        assert_eq!(encoded.len(), 16);
        assert_eq!(u32::from_le_bytes(encoded[0..4].try_into().unwrap()), 42);
        assert_eq!(u32::from_le_bytes(encoded[4..8].try_into().unwrap()), 16);
        assert_eq!(u32::from_le_bytes(encoded[8..12].try_into().unwrap()), 9);
        assert_eq!(&encoded[12..], &bgra);
    }

    #[test]
    fn pip_resize_edge_parser_handles_all_8_edges_and_rejects_bad() {
        for edge in [
            "left", "right", "top", "bottom",
            "top_left", "top_right", "bottom_left", "bottom_right",
        ] {
            assert!(parse_pip_resize_edge(edge).is_ok(), "edge={edge}");
        }
        assert!(parse_pip_resize_edge("diagonal").is_err());
    }

    #[test]
    fn subtitle_style_persists_and_clamps_bounds() {
        let (root, facade) = setup("sub-style");
        let style = SubtitleStyle {
            font_size_sp: 999.0,
            outline_size: -5.0,
            bottom_offset: 250.0,
            bold: true,
            ..Default::default()
        };
        let saved = facade.subtitles_set_style(style).unwrap();
        assert_eq!(saved.font_size_sp, 40.0);
        assert_eq!(saved.outline_size, 0.0);
        assert_eq!(saved.bottom_offset, 100.0);
        assert!(saved.bold);

        let loaded = facade.subtitles_get_style().unwrap();
        assert_eq!(loaded.font_size_sp, 40.0);
        assert!(loaded.bold);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn subtitle_fonts_import_list_and_remove_safely() {
        let (root, facade) = setup("sub-fonts");
        let src = root.join("Inter-Test.ttf");
        fs::create_dir_all(&root).unwrap();
        fs::write(&src, minimal_valid_ttf("Inter Test")).unwrap();

        let imported = facade.subtitles_import_font_from_path(&src).unwrap();
        assert_eq!(imported.family_name, "Inter Test");
        assert_eq!(imported.file_name, "Inter-Test.ttf");
        assert_eq!(imported.id, "Inter-Test.ttf");
        assert_eq!(imported.url, "fonts/Inter-Test.ttf");

        let listed = facade.subtitles_list_fonts().unwrap();
        assert_eq!(listed.len(), 1);

        assert!(facade.subtitles_remove_font("../evil.ttf").is_err());
        assert!(facade.subtitles_remove_font("bad%2ffile.ttf").is_err());

        let after = facade.subtitles_remove_font(&imported.file_name).unwrap();
        assert!(after.is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn skip_fetch_intervals_merges_container_chapters() {
        let (root, facade) = setup("skip-chapters");
        let out = facade
            .skip_fetch_intervals(SkipIntervalsQuery {
                media_type: Some("series".to_owned()),
                duration_secs: Some(1500.0),
                chapters: Some(vec![
                    MpvChapter::new(0, "Prologue"),
                    MpvChapter::new(60_000, "Opening"),
                    MpvChapter::new(150_000, "Episode"),
                    MpvChapter::new(1_380_000, "Ending"),
                ]),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].interval_type, "intro");
        assert_eq!(out[1].interval_type, "outro");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn phase5_dto_wire_contracts_round_trip() {
        // ExternalPlayerKind & ExternalPlayerLaunchInput
        for (kind, expected) in [
            (ExternalPlayerKind::Mpv, "\"mpv\""),
            (ExternalPlayerKind::Vlc, "\"vlc\""),
            (ExternalPlayerKind::Iina, "\"iina\""),
            (ExternalPlayerKind::Infuse, "\"infuse\""),
            (ExternalPlayerKind::MpcHc, "\"mpc_hc\""),
            (ExternalPlayerKind::PotPlayer, "\"pot_player\""),
            (ExternalPlayerKind::Custom, "\"custom\""),
        ] {
            assert_eq!(serde_json::to_string(&kind).unwrap(), expected);
        }
        let launch: ExternalPlayerLaunchInput = serde_json::from_str(
            r#"{
                "kind": "mpc_hc",
                "source_url": "https://cdn.example.com/movie.mkv",
                "title": "Movie",
                "start_position_ms": 12000,
                "content_id": "tt1234567",
                "content_type": "movie"
            }"#,
        )
        .unwrap();
        assert_eq!(launch.kind, ExternalPlayerKind::MpcHc);
        assert!(launch.subtitles.is_empty());
        assert!(launch.headers.is_empty());
        assert!(!launch.has_clear_key);
        let launch_val = serde_json::to_value(&launch).unwrap();
        assert_eq!(launch_val["kind"], "mpc_hc");
        assert_eq!(launch_val["source_url"], "https://cdn.example.com/movie.mkv");
        assert_eq!(launch_val["start_position_ms"], 12000);
        assert_eq!(launch_val["has_clear_key"], false);

        // PipStateDto + tagged PipCapabilityDto
        let pip_ok = PipStateDto {
            active: true,
            capability: PipCapabilityDto::Supported,
            aspect_ratio: 16.0 / 9.0,
            width: 480,
            height: 270,
        };
        let pip_ok_v = serde_json::to_value(&pip_ok).unwrap();
        assert_eq!(pip_ok_v["capability"], serde_json::json!({ "status": "supported" }));
        assert_eq!(pip_ok_v["width"], 480);
        assert_eq!(pip_ok_v["height"], 270);
        let pip_no = PipCapabilityDto::Unsupported {
            reason: "wayland".to_owned(),
        };
        assert_eq!(
            serde_json::to_value(&pip_no).unwrap(),
            serde_json::json!({ "status": "unsupported", "reason": "wayland" })
        );
        assert_eq!(serde_json::from_value::<PipStateDto>(pip_ok_v).unwrap(), pip_ok);

        // TrailerStartResultDto
        let tr = TrailerStartResultDto {
            mode: "html5_video".to_owned(),
            video_url: Some("https://cdn.example.com/t.mp4".to_owned()),
            audio_url: None,
            mime_type: Some("video/mp4".to_owned()),
            reason: None,
            letterbox_ratio: 16.0 / 9.0,
        };
        let tr_v = serde_json::to_value(&tr).unwrap();
        assert_eq!(tr_v["mode"], "html5_video");
        assert_eq!(tr_v["video_url"], "https://cdn.example.com/t.mp4");
        assert!(tr_v.get("audio_url").is_some());
        assert!(tr_v.get("mime_type").is_some());
        assert!(tr_v.get("reason").is_some());
        assert!(tr_v.get("letterbox_ratio").is_some());
        assert_eq!(serde_json::from_value::<TrailerStartResultDto>(tr_v).unwrap(), tr);

        // SkipIntervalsQuery (supports duration_sec alias)
        let sq: SkipIntervalsQuery = serde_json::from_str(
            r#"{ "imdb_id": "tt0133093", "tmdb_id": 603, "mal_id": 123, "season": 1, "episode": 2, "duration_sec": 1440.5 }"#,
        )
        .unwrap();
        assert_eq!(sq.duration_secs, Some(1440.5));
        assert_eq!(sq.mal_id, Some(123));
        assert!(sq.media_type.is_none());

        // OnlineSubtitleDto & SubtitleFontDto
        let sub = OnlineSubtitleDto {
            id: "sub-0".to_owned(),
            url: "https://subs.example.com/0.srt".to_owned(),
            language: "eng".to_owned(),
            name: "English SDH".to_owned(),
            addon_name: "OpenSubtitles".to_owned(),
            is_hearing_impaired: true,
        };
        let sub_v = serde_json::to_value(&sub).unwrap();
        for key in ["id", "url", "language", "name", "addon_name", "is_hearing_impaired"] {
            assert!(sub_v.get(key).is_some(), "missing {key}");
        }
        assert_eq!(serde_json::from_value::<OnlineSubtitleDto>(sub_v).unwrap(), sub);

        let font = SubtitleFontDto {
            id: "Inter.ttf".to_owned(),
            family_name: "Inter".to_owned(),
            file_name: "Inter.ttf".to_owned(),
            url: "fonts/Inter.ttf".to_owned(),
        };
        let font_v = serde_json::to_value(&font).unwrap();
        for key in ["id", "family_name", "file_name", "url"] {
            assert!(font_v.get(key).is_some(), "missing {key}");
        }
        assert_eq!(serde_json::from_value::<SubtitleFontDto>(font_v).unwrap(), font);
    }

    #[test]
    fn external_player_custom_persistence_script_block_and_clearkey_gate() {
        let (root, facade) = setup("ext-player");
        let fake_exe = root.join("custom-player.exe");
        let bad_bat = root.join("launch.bat");
        let bad_cmd = root.join("launch.cmd");
        fs::create_dir_all(&root).unwrap();
        fs::write(&fake_exe, b"MZ").unwrap();
        fs::write(&bad_bat, b"@echo off").unwrap();
        fs::write(&bad_cmd, b"@echo off").unwrap();

        // Reject .bat and .cmd scripts
        assert!(facade.external_players_set_custom(Some(bad_bat.to_string_lossy().into_owned())).is_err());
        assert!(facade.external_players_set_custom(Some(bad_cmd.to_string_lossy().into_owned())).is_err());

        // Persist valid custom exe and confirm the explicit `custom` entry reflects it with available=true
        let listed = facade
            .external_players_set_custom(Some(fake_exe.to_string_lossy().into_owned()))
            .unwrap();
        let custom = listed
            .iter()
            .find(|p| p.id == "custom")
            .expect("custom player entry");
        assert!(custom.available);
        assert_eq!(
            custom.executable_path.as_deref(),
            Some(fake_exe.to_string_lossy().as_ref())
        );

        // P1-26: ClearKey blocked via input flag
        let input_flag = ExternalPlayerLaunchInput {
            kind: ExternalPlayerKind::Custom,
            source_url: "https://cdn.example.com/v.mp4".to_owned(),
            title: None,
            start_position_ms: None,
            subtitles: vec![],
            headers: BTreeMap::new(),
            custom_executable: None,
            has_clear_key: true,
            content_id: None,
            content_type: None,
            season: None,
            episode: None,
        };
        assert!(facade.external_player_build_launch_plan(&input_flag).is_err());

        // P1-26: ClearKey blocked via active stream state even when input.has_clear_key == false
        facade.set_current_stream_clear_key(true);
        let mut input_state = input_flag.clone();
        input_state.has_clear_key = false;
        assert!(facade.external_player_build_launch_plan(&input_state).is_err());
        facade.set_current_stream_clear_key(false);
        let (selected, _plan) = facade.external_player_build_launch_plan(&input_state).unwrap();
        assert_eq!(selected.executable, fake_exe);

        // Record watch progress and verify persistence in SQLite
        facade
            .record_watch_progress(
                facade.active_profile_index(),
                "tt0133093",
                "movie",
                None,
                None,
                42_000,
                120_000,
                1_700_000_000_000,
            )
            .unwrap();
        let saved_pos: i64 = facade
            .storage
            .with_conn(|conn| {
                conn.query_row(
                    "SELECT position_ms FROM watch_progress WHERE profile_index = ?1 AND progress_key = 'tt0133093'",
                    [facade.active_profile_index()],
                    |r| r.get(0),
                )
                .map_err(Into::into)
            })
            .unwrap();
        assert_eq!(saved_pos, 42_000);

        // Clear custom path
        let cleared = facade.external_players_set_custom(None).unwrap();
        let custom_after = cleared
            .iter()
            .find(|p| p.id == "custom")
            .expect("custom entry");
        assert!(!custom_after.available);
        assert!(custom_after.executable_path.is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn nuvio_sub_rejects_traversal_double_encode_ads_unc_and_devices() {
        for bad in [
            "nuvio-sub://localhost/fonts/%252e%252e/a.ttf",
            "nuvio-sub://localhost/downloads/abc/..%252fa.vtt",
            "nuvio-sub://localhost/fonts/a%00.ttf",
            "nuvio-sub://localhost/fonts/a.ttf:stream",
            "nuvio-sub://localhost/fonts/a.ttf%3astream",
            "nuvio-sub://localhost/fonts/CON.ttf",
            "nuvio-sub://localhost/downloads/PRN/0.srt",
            "nuvio-sub://localhost/downloads/abc/LPT1.vtt",
            "nuvio-sub://localhost/fonts/\\\\?\\UNC\\srv\\share\\a.ttf",
            "nuvio-sub://localhost/fonts/\\\\.\\COM1.ttf",
            "nuvio-sub://localhost/downloads/abc/0.sub",
        ] {
            assert!(parse_sub_uri(bad).is_none(), "expected reject: {bad}");
        }
        assert!(parse_sub_uri("nuvio-sub://localhost/downloads/abc123/manifest.json").is_some());
    }

    #[test]
    fn loopback_or_unspecified_url_skips_p2p_range_hash() {
        for loopback in [
            "http://127.0.0.1:56293/stream/abc",
            "http://127.0.0.2:8080/video.mkv",
            "http://localhost:9000/video.mkv",
            "http://sub.localhost/video.mkv",
            "http://app.local/video.mkv",
            "http://svc.internal/video.mkv",
            "http://ip6-localhost/video.mkv",
            "http://0.0.0.0:8080/stream/abc",
            "http://[::]:8080/stream/abc",
            "HTTP://127.0.0.1:8080/stream/abc",
        ] {
            assert!(!is_remote_http_url(loopback), "expected skip loopback: {loopback}");
        }
        for private_v4 in [
            "http://10.0.0.5/video.mkv",
            "http://172.16.0.10/video.mkv",
            "http://192.168.1.20/video.mkv",
            "http://100.64.0.1/video.mkv",
        ] {
            assert!(!is_remote_http_url(private_v4), "expected skip private IPv4: {private_v4}");
        }
        assert!(
            !is_remote_http_url("http://169.254.169.254/latest/meta-data/"),
            "expected skip cloud metadata IP"
        );
        for blocked_v6 in [
            "http://[::1]:56293/stream/abc",
            "http://[::ffff:127.0.0.1]:56293/stream/abc",
            "http://[::ffff:169.254.169.254]/latest/meta-data/",
            "http://[::ffff:0.0.0.0]:8080/stream/abc",
            "http://[fc00::1]/video.mkv",
            "http://[fd12:3456::1]/video.mkv",
            "http://[fe80::1]/video.mkv",
            "http://[64:ff9b::127.0.0.1]/video.mkv",
        ] {
            assert!(!is_remote_http_url(blocked_v6), "expected skip IPv6: {blocked_v6}");
        }
        for bad_scheme_or_auth in [
            "https://user:pass@cdn.example.com/movie.mkv",
            "file:///etc/passwd",
            "not-a-url",
        ] {
            assert!(
                !is_remote_http_url(bad_scheme_or_auth),
                "expected skip invalid/userinfo: {bad_scheme_or_auth}"
            );
        }
        assert!(is_remote_http_url("https://cdn.example.com/movie.mkv"));
        assert!(is_remote_http_url("HTTPS://1.1.1.1/movie.mkv"));
    }

    #[tokio::test]
    async fn resolve_subtitle_hash_target_scopes_private_network_and_headers() {
        let (root, facade) = setup("sub-hash-target");
        let pidx = facade.active_profile_index();

        // Untrusted loopback URL is rejected.
        assert!(
            facade
                .resolve_subtitle_hash_target(pidx, "http://127.0.0.1:9999/secret.mkv", None)
                .await
                .is_none()
        );

        // Untrusted public URL keeps allow_private = false and forwards sanitized headers.
        let mut pub_hdrs = BTreeMap::new();
        pub_hdrs.insert("Authorization".to_owned(), "Bearer pub-tok".to_owned());
        pub_hdrs.insert("Range".to_owned(), "bytes=0-1".to_owned());
        let (allow_priv, hdrs) = facade
            .resolve_subtitle_hash_target(
                pidx,
                "https://cdn.example.com/movie.mkv",
                Some(&pub_hdrs),
            )
            .await
            .expect("public url allowed");
        assert!(!allow_priv);
        assert_eq!(
            hdrs,
            vec![("Authorization".to_owned(), "Bearer pub-tok".to_owned())]
        );

        // Configured enabled LAN Jellyfin origin grants allow_private = true and injects auth header.
        let conn = nuvio_streams::servers::ServerConnection {
            id: "jf-lan-1".to_owned(),
            provider_id: nuvio_streams::servers::JELLYFIN_ID.to_owned(),
            name: "Home Jellyfin".to_owned(),
            address: "http://192.168.1.50:8096".to_owned(),
            remote_server_id: "srv-1".to_owned(),
            remote_user_id: "usr-1".to_owned(),
            user_name: "alice".to_owned(),
            credential_ref: "p1:server:jf-lan-1:token".to_owned(),
            libraries: Vec::new(),
            enabled: true,
            use_catalog_metadata: false,
            import_watch_state: false,
        };
        facade
            .media_server_store
            .save(pidx, &conn, "jf-secret-token", None)
            .unwrap();
        let (allow_priv_jf, jf_hdrs) = facade
            .resolve_subtitle_hash_target(pidx, "http://192.168.1.50:8096/Videos/1/stream", None)
            .await
            .expect("configured LAN Jellyfin origin allowed");
        assert!(allow_priv_jf);
        assert!(
            jf_hdrs
                .iter()
                .any(|(k, v)| k.eq_ignore_ascii_case("authorization") && v.contains("jf-secret-token")),
            "expected Jellyfin auth header, got {jf_hdrs:?}"
        );

        // Different LAN port/origin remains rejected.
        assert!(
            facade
                .resolve_subtitle_hash_target(pidx, "http://192.168.1.50:9000/other.mkv", None)
                .await
                .is_none()
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn subtitle_hash_client_does_not_follow_redirect_to_loopback() {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let target = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target_addr = target.local_addr().unwrap();
        let target_hit = Arc::new(AtomicBool::new(false));
        let target_hit_srv = Arc::clone(&target_hit);
        let target_srv = tokio::spawn(async move {
            if let Ok((mut sock, _)) = target.accept().await {
                target_hit_srv.store(true, Ordering::Release);
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                    .await;
            }
        });

        let redirector = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let redirector_addr = redirector.local_addr().unwrap();
        let redirector_hit = Arc::new(AtomicBool::new(false));
        let redirector_hit_srv = Arc::clone(&redirector_hit);
        let redirector_srv = tokio::spawn(async move {
            if let Ok((mut sock, _)) = redirector.accept().await {
                redirector_hit_srv.store(true, Ordering::Release);
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://{target_addr}/secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        // Public policy rejects loopback before connecting.
        let pub_http = nuvio_core::shared_ssrf_http_client(false).unwrap();
        let pub_res = nuvio_streams::subtitles::compute_opensubtitles_hash_http(
            &pub_http,
            &format!("http://{redirector_addr}/video.mkv"),
            &[],
        )
        .await;
        assert_eq!(pub_res.unwrap(), None);
        assert!(!redirector_hit.load(Ordering::Acquire));

        // Private-origin policy genuinely hits the redirector socket and MUST reject the
        // cross-origin 302 redirect to a different loopback origin/port.
        let priv_http = nuvio_core::shared_ssrf_http_client(true).unwrap();
        let priv_res = nuvio_streams::subtitles::compute_opensubtitles_hash_http_with_policy(
            &priv_http,
            &format!("http://{redirector_addr}/video.mkv"),
            &[],
            true,
        )
        .await;
        assert_eq!(priv_res.unwrap(), None);
        assert!(
            redirector_hit.load(Ordering::Acquire),
            "redirector socket must actually be hit to exercise redirect rejection"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(
            !target_hit.load(Ordering::Acquire),
            "redirect target must not be requested"
        );

        redirector_srv.abort();
        target_srv.abort();
    }

    #[test]
    fn validate_custom_executable_path_rejects_scripts_trailing_dots_spaces_and_ads() {
        let root = std::env::temp_dir().join(format!("nuvio-p5-scripts-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        for ext in [
            "bat", "cmd", "ps1", "vbs", "vbe", "js", "jse", "wsf", "wsh", "hta",
        ] {
            let p = root.join(format!("launch.{ext}"));
            fs::write(&p, b"echo test").unwrap();
            let err = validate_custom_executable_path(&p.to_string_lossy()).unwrap_err();
            assert!(
                matches!(err, AppError::InvalidArgument(_)),
                "expected InvalidArgument for .{ext}, got {err:?}"
            );
        }

        for tricky in [
            format!("{}\\launch.ps1.", root.display()),
            format!("{}\\launch.bat ", root.display()),
            format!("{}\\launch.cmd. .", root.display()),
            format!("{}\\player.exe:stream.exe", root.display()),
            format!("{}\\player.exe:ads", root.display()),
        ] {
            let err = validate_custom_executable_path(&tricky).unwrap_err();
            assert!(
                matches!(err, AppError::InvalidArgument(_)),
                "expected InvalidArgument for '{tricky}', got {err:?}"
            );
        }

        let _ = fs::remove_dir_all(&root);
    }
}
