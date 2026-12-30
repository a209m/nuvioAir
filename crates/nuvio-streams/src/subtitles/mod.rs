//! Phase 5B Subtitles styling, ASS override matrix, OpenType font parser, OpenSubtitles 64-bit hash, charset & Ktuvit Hebrew repair.

pub mod charset;
pub mod delay;
pub mod font_parser;
pub mod opensubtitles;
pub mod styling;

pub use charset::{SubtitleCharsetDetector, repair_ktuvit_hebrew_if_needed, strip_sdh};
pub use delay::{
    SUBTITLE_AUTO_SYNC_REACTION_COMPENSATION_MS, SUBTITLE_DELAY_MAX_MS, SUBTITLE_DELAY_MIN_MS,
    SUBTITLE_DELAY_STEP_MS, SubtitleDelayController, SubtitleDelayUpdate, capture_cue_offset,
};
pub use font_parser::{MAX_SUBTITLE_FONT_BYTES, parse_opentype_family_name};
pub use opensubtitles::{
    OPENSUBTITLES_HASH_CHUNK_SIZE, OPENSUBTITLES_HASH_TIMEOUT, OPENSUBTITLES_MIN_FILE_SIZE,
    SubtitleLookupExtras, compute_opensubtitles_hash_from_slices, compute_opensubtitles_hash_http,
    compute_opensubtitles_hash_http_with_policy, fetch_online_subtitles,
    fetch_online_subtitles_with_policy,
};
pub use styling::{
    ASS_DEFAULT_MPV_FONT_SIZE, ASS_SCALE_EPSILON, AssOverrideMode, MpvSubtitleProperties,
    OUTLINED_SHADOW_OPACITY_SCALE, SUBTITLE_FONT_SIZE_MAX_MPV, SUBTITLE_FONT_SIZE_MIN_MPV,
    SUBTITLE_OUTLINE_SIZE_MAX_MPV, SUBTITLE_OUTLINE_SIZE_MIN_MPV, SUBTITLE_POS_MAX_MPV,
    SUBTITLE_POS_MIN_MPV, SubtitleColor, SubtitleStyleSettings,
};
