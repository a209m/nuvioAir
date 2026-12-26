//! Lazy verified Go `nuvio-usenet` sidecar host, anti-XXE Newznab (`P0-13`), linear-time regex ranker, and `ring`-TLS NNTP tester/tuner.

pub mod fallback;
pub mod job_object;
pub mod models;
pub mod newznab;
pub mod nntp;
pub mod ranker;
pub mod sidecar;
pub mod unplayable;

pub use fallback::{
    FALLBACK_BUDGET_MS, FALLBACK_FIRST_ALLOWANCE_MS, FALLBACK_MAX_ATTEMPTS_CAP,
    FALLBACK_NEXT_ALLOWANCE_MS, FallbackBudgets, UsenetFallback, UsenetFallbackHandoff,
};
pub use job_object::{KillOnCloseJob, attach_kill_on_close, attach_kill_on_close_tokio};
pub use models::{
    DEFAULT_API_PATH, DEFAULT_INDEXER_RESULTS, MAX_INDEXER_RESULTS, MAX_INDEXERS,
    MAX_LISTED_RESULTS, MAX_PRIORITY, MAX_PROVIDERS, MAX_TOTAL_CONNECTIONS, MIN_PRIORITY,
    UsenetConfiguration, UsenetEngineUrls, UsenetFailureCode, UsenetFailureScope, UsenetIndexer,
    UsenetKeptLinks, UsenetMemoryProfile, UsenetPreparationError, UsenetProvider, UsenetSort,
    UsenetSourceConfiguration, UsenetStreamItem, UsenetSubtitle, encode_path_segment,
    encode_url_component, hydrate_indexer_api_key, hydrate_provider_credentials,
    indexer_api_key_vault_key, is_valid_host, is_valid_session_id, is_valid_user_agent,
    provider_password_vault_key, provider_username_vault_key, redact_urls, server_address,
    store_indexer_api_key, store_provider_credentials,
};
pub use newznab::{
    CAPS_TTL_MS, EXHAUSTED_MS, LEFT_TTL_MS, MAX_SEASONS, MAX_THROTTLE_MS, MAX_XML_BYTES,
    MemoryNewznabStateStore, NewznabCapabilities, NewznabClient, NewznabError,
    NewznabIndexerState, NewznabPage, NewznabStateStore, QUOTA_MS, SEASON_TTL_MS,
    SqliteNewznabStateStore, THROTTLE_MS, UsenetIndexerProblem, UsenetIndexerStatus,
    UsenetRelease, UsenetSearchRequest, XmlElement, build_api_url, build_search_url,
    episode_template, pack_seasons, parse_capabilities_xml, parse_newznab_date,
    parse_releases_xml, parse_xml_anti_xxe, require_search_answer_xml,
};
pub use nntp::{
    NntpTestReport, NntpTestResult, NntpTester, TunePlan, TuneReading, TuneRecommendation,
    build_webpki_tls_config, is_nntp_ip_allowed, read_line_unbuffered, skip_nntp_body,
};
pub use ranker::{
    GIB, MAX_CONDITIONS_PER_RULE, MAX_PATTERN_LEN, MAX_RULES, MAX_TIERS, StreamRankingAction,
    StreamRankingCandidate, StreamRankingCondition, StreamRankingEngine,
    StreamRankingEngineCache, StreamRankingFacts, StreamRankingField, StreamRankingKey,
    StreamRankingOperator, StreamRankingPreset, StreamRankingPresets, StreamRankingProfile,
    StreamRankingResult, StreamRankingRule, StreamRankingSettings, StreamRankingSort,
    StreamRankingTier, StreamReleaseQuality, is_valid_ranking_pattern,
};
pub use sidecar::{
    CONTROL_TIMEOUT, DELETE_TIMEOUT, DIAGNOSTICS_TIMEOUT, IDLE_STOP_AFTER_PREWARM,
    IDLE_STOP_AFTER_SESSION, MAX_CONTROL_RESPONSE_BYTES, NZB_CACHE_DIR_NAME, OpenSessionRequest,
    OpenSessionResponse, RunningSidecar, SIDECAR_PROTOCOL_VERSION, SessionEngineConfig,
    SessionSubtitleDto, SidecarBootstrap, SidecarHttpClient, SidecarPackInstaller,
    SidecarProcessConfig, SidecarReadyRecord, STARTUP_TIMEOUT, USENET_PACK_NAME, UsenetSidecar,
    generate_bearer_token, playback_headers, redact_sidecar_line,
};
pub use unplayable::{
    EPISODE_INTERVAL_MS, FAILURE_RETENTION_MS, MAX_UNPLAYABLE_ENTRIES, MemoryUnplayableStore,
    PLAYED_RETENTION_MS, POSTING_SLACK_MS, REPLAYED_THROTTLE_MS, ReleaseOutcome, SiblingOutcome,
    SqliteUnplayableStore, UnplayableEntry, UnplayableReleases, UnplayableStore,
};
