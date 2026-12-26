//! Watch Party (Phase 7): Supabase Realtime sync, NTP clock, drift control,
//! buffering coordinator, chat, and `P0-11` stream-sharing leak guard.

pub mod buffering;
pub mod chat;
pub mod clock;
pub mod models;
pub mod security;
pub mod service;
pub mod sync;

pub use buffering::{
    BufferingAction, BufferingCoordinator, COORDINATOR_TICK_MS, INITIAL_LOAD_BUFFER_MS,
    RESUME_GRACE_MS, WAIT_LIMIT_MS,
};
pub use chat::{
    CHAT_CLIENT_ID_ALPHABET, CHAT_CLIENT_ID_LEN, CHAT_FETCH_LIMIT, CHAT_MAX_HISTORY,
    CHAT_SEND_EVENT_PREFIX, MAX_CHAT_CHARS, PartyChatMerge, PartyChatMessage, PartyChatStatus,
    PartyChatStore, decode_party_chat_send, encode_party_chat_send, generate_client_id,
    merge_party_chat, sanitize_chat_body,
};
pub use clock::{
    CLOCK_SAMPLE_COUNT, CLOCK_SAMPLE_INTERVAL_MS, MAX_SLEW_MS_PER_SEC, MAX_VALID_RTT_MS,
    PartyClock, run_clock_sync_samples,
};
pub use models::{
    ActiveParty, DEFAULT_MAX_PARTY_MEMBERS, DEFAULT_PARTY_NAME, HEARTBEAT_INTERVAL_MS,
    PARTY_AVATAR_URL_MAX_LEN, PARTY_CODE_ALPHABET, PARTY_CODE_LENGTH,
    PARTY_DISPLAY_NAME_MAX_CHARS, PARTY_MEDIA_DESCRIPTION_MAX_CHARS, PLAYBACK_UPDATE_DEBOUNCE_MS,
    PartyAction, PartyError, PartyEvent, PartyMemberStatus, PartyNotice, PartyPresence,
    PartyUiState, format_party_code, generate_party_code, is_valid_party_code,
    normalize_party_code, party_invite_link, party_media_key,
};
pub use security::{
    PartyStream, SENSITIVE_QUERY_PARAMS, ShareRejectReason, ShareableTarget, StreamShareCandidate,
    is_sensitive_header_name, redact_party_log_str, strip_sensitive_headers,
    validate_shareable_url,
};
pub use service::{WatchPartyService, parse_presence_map};
pub use sync::{
    ActionOrigin, BEHIND_STEP_MS, DRIFT_EVAL_INTERVAL_MS, DriftController, DriftEvalInput,
    MAX_PLAYBACK_RATE, MAX_SEEK_LEAD_MS, MIN_PLAYBACK_RATE, OWN_SEEK_GAP_MS, OwnSeek,
    PAUSED_SEEK_THRESHOLD_MS, PLAYING_HARD_SEEK_THRESHOLD_MS, PartyAutoTriggerPolicy,
    PartyCorrection, SEEK_NOTICE_THRESHOLD_MS, SEEK_SETTLE_WINDOW_MS, SPEED_NUDGE_FACTOR,
    SPEED_NUDGE_START_MS, SPEED_NUDGE_STOP_MS, STATE_MISMATCH_THRESHOLD_MS, SYNC_LOOP_INTERVAL_MS,
    SyncCommand, action_of, clamp_rate, classify_own_seek, compute_correction,
    expected_position_ms, is_newer_playback, is_newer_state, reported_gap_ms, should_rejoin,
    state_seq_of,
};
