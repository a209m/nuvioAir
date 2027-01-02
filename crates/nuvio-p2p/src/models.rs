use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Stream mode passed to `nuvio_engine_prepare_stream` (`NuvioStreamMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum P2pStreamMode {
    #[default]
    Streaming,
    Download,
}

impl P2pStreamMode {
    pub const fn native_flags(self) -> u32 {
        match self {
            Self::Streaming => 0,
            Self::Download => 1,
        }
    }
}

/// Request to open a torrent playback or download stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct P2pStreamRequest {
    pub info_hash: String,
    pub file_idx: Option<i32>,
    pub filename: Option<String>,
    #[serde(default)]
    pub trackers: Vec<String>,
}

/// Active stream handle backed by a local HTTP endpoint from the P2P engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct P2pStreamHandle {
    pub stream_id: String,
    pub torrent_id: String,
    pub url: String,
    pub file_index: i32,
    pub file_size: u64,
    pub mode: P2pStreamMode,
}

/// Single file entry inside torrent metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct P2pTorrentFile {
    pub index: i32,
    pub offset: u64,
    pub size: u64,
    pub path: String,
    pub path_truncated: bool,
}

/// Native event types emitted by `nuvio_engine_poll_event` (`NuvioEventType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(i32)]
pub enum P2pEventType {
    TorrentAdded = 1,
    TorrentMetadataReady = 2,
    TorrentError = 3,
    StreamPrepared = 4,
    TorrentRemoved = 5,
    StreamStopped = 6,
    DiskCacheReclaimed = 7,
}

impl P2pEventType {
    pub const fn from_native(value: i32) -> Option<Self> {
        match value {
            1 => Some(Self::TorrentAdded),
            2 => Some(Self::TorrentMetadataReady),
            3 => Some(Self::TorrentError),
            4 => Some(Self::StreamPrepared),
            5 => Some(Self::TorrentRemoved),
            6 => Some(Self::StreamStopped),
            7 => Some(Self::DiskCacheReclaimed),
            _ => None,
        }
    }
}

/// Owned event copied out of `NativeEvent`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct P2pEvent {
    pub event_type: Option<P2pEventType>,
    pub raw_type: i32,
    pub sequence: u64,
    pub request_id: u64,
    pub dropped_events: u64,
    pub torrent_id: String,
    pub message: String,
    pub file_index: i32,
    pub file_size: u64,
    pub stream_id: String,
    pub stream_url: String,
}

/// Aggregate engine telemetry matching `NuvioEngineStats`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct P2pEngineStats {
    pub active_torrents: u32,
    pub active_streams: u32,
    pub active_http_requests: u32,
    pub connected_peers: u32,
    pub connected_seeds: u32,
    pub pending_piece_reads: u32,
    pub download_rate_bps: u64,
    pub upload_rate_bps: u64,
    pub total_payload_download_bytes: u64,
    pub total_payload_upload_bytes: u64,
    pub memory_cache_capacity_bytes: u64,
    pub memory_cache_used_bytes: u64,
    pub memory_cache_hits: u64,
    pub memory_cache_misses: u64,
    pub memory_cache_evictions: u64,
    pub memory_cache_entries: u64,
    pub warm_torrents: u32,
    pub quiesced_torrents: u32,
    pub disk_cache_capacity_bytes: u64,
    pub disk_cache_used_bytes: u64,
    pub disk_cache_protected_bytes: u64,
    pub disk_cache_evictions: u64,
    pub disk_cache_reclaimed_bytes: u64,
    pub disk_cache_over_budget: bool,
    pub known_peers: u32,
    pub connect_candidates: u32,
    pub interested_peers: u32,
    pub unchoked_peers: u32,
    pub downloading_peers: u32,
    pub snubbed_peers: u32,
    pub pending_block_requests: u32,
    pub target_block_requests: u32,
    pub timed_out_block_requests: u32,
    pub connecting_peers: u32,
    pub handshaking_peers: u32,
    pub target_piece_peers: u32,
    pub target_piece_unchoked_peers: u32,
    pub target_piece_downloading_peers: u32,
    pub off_target_downloading_peers: u32,
    pub tracker_reply_events: u32,
    pub tracker_error_events: u32,
    pub dht_reply_events: u32,
    pub tracker_peers_returned: u64,
    pub dht_peers_returned: u64,
    pub peer_connect_events: u64,
    pub peer_disconnect_events: u64,
    pub peer_disconnect_timeouts: u64,
    pub peer_disconnect_connect_failures: u64,
    pub peer_disconnect_redundant: u64,
    pub peer_disconnect_turnover: u64,
    pub peer_disconnect_other: u64,
    pub torrent_finished_events: u64,
}

/// Per-stream telemetry matching `NuvioStreamStats`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct P2pStreamStats {
    pub file_index: i32,
    pub file_size: u64,
    pub contiguous_ready_bytes: u64,
    pub verified_file_bytes: u64,
    pub delivered_bytes: u64,
    pub active_demands: u32,
    pub scheduled_pieces: u32,
    pub blocking_pieces: u32,
    pub primary_blocking_piece: i32,
    pub secondary_blocking_piece: i32,
    pub last_ready_piece: i32,
    pub primary_demand_start: u64,
    pub primary_demand_end: u64,
    pub secondary_demand_start: u64,
    pub secondary_demand_end: u64,
    pub schedule_revision: u64,
    pub connected_peers: u32,
    pub connected_seeds: u32,
    pub download_rate_bps: u64,
}

impl P2pStreamStats {
    pub fn buffer_ratio(&self) -> f32 {
        ratio(self.contiguous_ready_bytes, self.file_size)
    }

    pub fn file_ratio(&self) -> f32 {
        ratio(self.verified_file_bytes, self.file_size)
    }
}

/// High-level streaming state emitted to UI/player layers.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum P2pStreamingState {
    #[default]
    Idle,
    Connecting {
        phase: String,
    },
    Streaming {
        local_url: String,
    },
    Error {
        message: String,
    },
}

/// 250 ms polling snapshot reported by `P2pBackend::poll_stats`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct P2pStatsSnapshot {
    pub download_bps: u64,
    pub upload_bps: u64,
    pub peers: u32,
    pub seeds: u32,
    /// Contiguous buffer completion percentage (`0.0..=100.0`).
    pub buffer_pct: f32,
    /// Total verified file completion percentage (`0.0..=100.0`).
    pub total_pct: f32,
    pub downloaded: u64,
    pub verified: u64,
    pub delivered: u64,
    pub state: P2pStreamingState,
}

impl P2pStatsSnapshot {
    pub fn from_engine_and_stream(
        engine: &P2pEngineStats,
        stream: &P2pStreamStats,
        payload_download_baseline: u64,
        state: P2pStreamingState,
    ) -> Self {
        Self {
            download_bps: engine.download_rate_bps,
            upload_bps: engine.upload_rate_bps,
            peers: engine.connected_peers,
            seeds: engine.connected_seeds,
            buffer_pct: stream.buffer_ratio() * 100.0,
            total_pct: stream.file_ratio() * 100.0,
            downloaded: engine
                .total_payload_download_bytes
                .saturating_sub(payload_download_baseline),
            verified: stream.verified_file_bytes,
            delivered: stream.delivered_bytes,
            state,
        }
    }
}

/// Result of a disk cache reclaim operation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct P2pCacheClearResult {
    pub reclaimed_bytes: u64,
    pub remaining_bytes: u64,
    pub protected_bytes: u64,
}

/// Current disk cache measurement exposed to settings UI.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct P2pCacheState {
    pub used_bytes: u64,
    pub protected_bytes: u64,
    pub is_clearing: bool,
    pub has_measurement: bool,
}

/// Live progress snapshot emitted while opening a P2P playback stream.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct P2pOpenProgress {
    pub info_hash: String,
    pub phase: String,
    pub elapsed_ms: u64,
    pub timeout_ms: u64,
    pub known_peers: u32,
    pub connecting_peers: u32,
    pub connected_peers: u32,
    pub connected_seeds: u32,
    pub tracker_replies: u32,
    pub dht_replies: u32,
    #[serde(default)]
    pub download_rate_bps: u64,
}

/// Snapshot of backend installation and runtime health.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct P2pStatus {
    pub installed: bool,
    pub loaded: bool,
    pub engine_path: Option<PathBuf>,
    pub api_version: Option<u32>,
    pub engine_version: Option<String>,
    pub backend_version: Option<String>,
    pub active_torrents: u32,
    pub active_streams: u32,
    pub disk_cache_used_bytes: u64,
    pub disk_cache_protected_bytes: u64,
}

fn ratio(numerator: u64, denominator: u64) -> f32 {
    if denominator == 0 {
        0.0
    } else {
        (numerator as f64 / denominator as f64).clamp(0.0, 1.0) as f32
    }
}
