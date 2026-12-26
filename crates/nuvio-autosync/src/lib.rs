//! NuvioAir Phase 7 AutoSync V2 (MKV EBML / MP4 `moov` + banded DP + retimer)
//! and AudioSync (headless `libmpv` PCM + pure-Rust Silero VAD v5 + `rustfft` Pearson
//! + lazy `sherpa-onnx` ASR).

pub mod asr;
pub mod audio_sync;
pub mod mkv;
pub mod mp4;
pub mod range_reader;
pub mod retimer;
pub mod silero_vad;
pub mod types;
pub mod v2;

pub use asr::{
    ASR_DOWNLOAD_MB, ASR_ONNX_VERSION, ASR_ORT_VERSION, AnchorFit, AsrBackend, AsrModelAsset,
    BridgeFit, HeardWord, LEGACY_ONNX_ASSETS, MAX_FALLBACK_REFERENCES, ONNX_RELEASE_BASE_URL,
    OPENSUBTITLES_FALLBACK_URL, OPTIMIZED_ORT_ASSETS, ORT_RELEASE_BASE_URL, SHERPA_ONNX_VERSION,
    SherpaSubprocessBackend, SubtitleBridge, WordAnchorMatcher, asr_ort_pack_specs,
    merge_asr_tokens, sherpa_runner_pack_spec,
};
pub use audio_sync::{
    AudioAlignEstimate, AudioSyncConfig, AudioSyncSamplingMode, AudioSyncSpotRequest,
    AudioSyncSpotResult, AudioSyncTracker, CANDIDATE_FPS_SCALES, DETECTOR_BIAS_MS,
    DialogueSpotPlanner, EDGE_MARGIN_MS, FRAME_DURATION_MS, FRAME_DURATION_US,
    HeadlessMpvPcmReader, MAX_SEEK_MISS_MS, MIN_SAMPLED_FILM_MS, MIN_SPOT_AUDIO_MS,
    PROMINENCE_EXCLUSION_MS, PcmChunk, PcmSpotReader, ProvisionalPolicy, RETIMER_TICK_MS, SPOT_MS,
    SpeechSegment, SpeechTimeline, SubtitleAudioAligner, SubtitleSpeechTrack, SubtitleSyncModel,
    SubtitleSyncSegment, TrackerOutcome, UNMATCHED_REPORT_MS, analyze_pcm_into_timeline,
    is_playlist_url, validate_spot_seek,
};
pub use mkv::{
    EbmlElement, MAX_DECOMPRESSED_SUBTITLE_BYTES, MAX_SEEK_HEAD_HOPS, MkvCompression,
    MkvSubtitleBlock, MkvSubtitleTrack, decompress_subtitle_payload,
    extract_subtitle_blocks_from_cluster, has_ebml_segment, load_mkv_index_from_probe,
    parse_seek_head, parse_subtitle_cue_timelines, parse_subtitle_tracks, parse_timestamp_scale_ns,
    read_ebml_element, vint_length,
};
pub use mp4::{
    Mp4SubtitleCodec, Mp4SubtitleIndex, Mp4SubtitleSampleTable, load_mp4_index_from_probe,
    parse_moov_subtitle_tables,
};
pub use range_reader::{
    BudgetedRangeSource, ContainerIndexCache, ContentRangeHeader, HEAD_BYTES, HttpRangeSource,
    INDEX_CACHE_CAPACITY, MAX_RANGE_REQUESTS, MAX_TOTAL_BYTES, MemoryRangeSource,
    NEGATIVE_CACHE_TTL, REQUEST_TIMEOUT, RangeChunk, RangeSource, TAIL_BYTES,
    load_container_index, load_container_index_cached, parse_content_range,
};
pub use retimer::{
    AffineTimeMapping, AutoSyncSubtitleTextRetimer, ConstantDelayMapping, SubtitleTimeMapping,
    decode_subtitle_bytes, has_ass_events_header, parse_subtitle_cues, parse_timestamp_ms,
};
pub use silero_vad::{
    CHUNK_DURATION_US, CHUNK_SAMPLES, SAMPLE_RATE, SILERO_VAD_MAGIC, SILERO_VAD_TENSOR_COUNT,
    SILERO_VAD_WEIGHTS_BYTES, SileroVad, SileroVadWeights, f16_to_f32,
};
pub use types::{
    AUTOSYNC_TOLERANCE_OPTIONS_MS, AutoSyncAnalysisOutcome, AutoSyncConfig, AutoSyncError,
    AutoSyncState, CueInterval, DEFAULT_AUTOSYNC_AGGRESSIVE, DEFAULT_AUTOSYNC_ON_START,
    DEFAULT_AUTOSYNC_TOLERANCE_MS, IndexedEmbeddedTimeline, ReferenceTrack,
};
pub use v2::{
    ACTIVITY_COARSE_BIN_MS, ACTIVITY_FINE_BIN_MS, ACTIVITY_MAX_SCALE, ACTIVITY_MIN_SCALE,
    ActivityTimeline, AutoSyncAlignmentResult, AutoSyncCacheKey, AutoSyncCueGroup,
    AutoSyncResultCache, AutoSyncRetimedCue, BAND_RADIUS_CUES, DELAY_ONLY_FAST_PATH_MIN_MARGIN,
    DELAY_ONLY_FAST_PATH_MIN_SCORE, DELAY_ONLY_FAST_PATH_REQUIRED_SEGMENTS,
    DELAY_ONLY_MIN_MARGIN, DELAY_ONLY_MIN_SCORE, DelayOnlyAlignment, MIN_CLASSIFICATION_SPAN_MS,
    MIN_FULL_DIALOGUE_CUES, MIN_INDEXED_REFERENCE_SPAN_MS, PreparedActivity, SubtitleDelayState,
    align_subtitles_v2, content_sha256_hex, delay_only_preflight, find_reference_outliers,
};
