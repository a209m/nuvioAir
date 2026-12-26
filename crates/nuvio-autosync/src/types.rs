//! Shared error and domain types for `nuvio-autosync`.

use std::collections::HashSet;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Default AutoSync V2 preferences matching `AutoSyncPreferencesDesktop.kt`.
pub const DEFAULT_AUTOSYNC_ON_START: bool = true;
pub const DEFAULT_AUTOSYNC_AGGRESSIVE: bool = true;
pub const DEFAULT_AUTOSYNC_TOLERANCE_MS: i64 = 300;
pub const AUTOSYNC_TOLERANCE_OPTIONS_MS: [i64; 6] = [0, 100, 200, 300, 400, 500];

/// Errors produced by container indexing, range fetching, alignment, retiming, VAD, and ASR.
#[derive(Debug, Error)]
pub enum AutoSyncError {
    #[error("range request requires HTTP 206 Partial Content, got HTTP {status}")]
    RangeNotSupported { status: u16 },

    #[error("resource identity changed mid-read: {0}")]
    ResourceChanged(String),

    #[error("invalid Content-Range header: {0}")]
    InvalidContentRange(String),

    #[error("range budget exceeded: {0}")]
    BudgetExceeded(String),

    #[error("range operation timed out after {0:?}")]
    Timeout(Duration),

    #[error("invalid container data: {0}")]
    InvalidContainer(String),

    #[error("SeekHead exceeded maximum {max_hops} hops")]
    SeekHeadLimit { max_hops: usize },

    #[error("decompressed subtitle block exceeded {limit_bytes}-byte limit")]
    DecompressionLimit { limit_bytes: usize },

    #[error("MP4 table allocation rejected (anti-OOM): {0}")]
    AllocationRejected(String),

    #[error("ephemeral subtitle key rejected for caching: {0}")]
    EphemeralCacheKey(String),

    #[error("invalid Silero VAD weights: {0}")]
    InvalidVadWeights(String),

    #[error("invalid audio input: {0}")]
    InvalidAudio(String),

    #[error("playlist or unseekable stream rejected: {0}")]
    UnseekableStream(String),

    #[error("ASR backend error: {0}")]
    Asr(String),

    #[error("cancelled")]
    Cancelled,

    #[error("core error: {0}")]
    Core(#[from] nuvio_core::AppError),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// A single subtitle cue interval in milliseconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CueInterval {
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
}

impl CueInterval {
    pub fn new(start_ms: i64, end_ms: i64, text: impl Into<String>) -> Self {
        Self {
            start_ms,
            end_ms,
            text: text.into(),
        }
    }

    pub fn duration_ms(&self) -> i64 {
        self.end_ms.saturating_sub(self.start_ms)
    }
}

/// Normalized embedded reference subtitle track extracted from MKV/WebM or MP4.
#[derive(Debug, Clone)]
pub struct ReferenceTrack {
    pub key: String,
    pub language: Option<String>,
    pub label: String,
    pub codec_id: Option<String>,
    pub forced: bool,
    pub hearing_impaired: bool,
    pub visual_impaired: bool,
    pub commentary: bool,
    pub cues: Vec<CueInterval>,
    /// Start times (ms) whose cue end was estimated rather than explicitly stored.
    pub estimated_end_starts_ms: HashSet<i64>,
}

/// Result of indexing subtitle reference timelines from a seekable container.
#[derive(Debug, Clone)]
pub struct IndexedEmbeddedTimeline {
    pub tracks: Vec<ReferenceTrack>,
    pub source: String,
    pub bytes_downloaded: u64,
    pub range_requests: usize,
    pub load_ms: u64,
    pub no_subtitle_tracks: bool,
}

/// Subtitle sync outcome state surfaced to the player UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoSyncState {
    Idle,
    InProgress,
    Synced,
    NotNeeded,
    NoFit,
    NoReference,
    Failed,
    Disabled,
}

/// Analysis outcome used by coordinators to decide whether AudioSync fallback should take over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoSyncAnalysisOutcome {
    Matched,
    SubtitleUnavailable,
    NoSubtitleTracks,
    NoUsableReference,
    NoFit,
    Cancelled,
}

/// AutoSync V2 runtime preferences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoSyncConfig {
    pub on_start: bool,
    pub aggressive: bool,
    pub tolerance_ms: i64,
}

impl Default for AutoSyncConfig {
    fn default() -> Self {
        Self {
            on_start: DEFAULT_AUTOSYNC_ON_START,
            aggressive: DEFAULT_AUTOSYNC_AGGRESSIVE,
            tolerance_ms: DEFAULT_AUTOSYNC_TOLERANCE_MS,
        }
    }
}
