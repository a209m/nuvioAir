pub mod client;
pub mod manifest;
pub mod repository;
pub mod tracking;

pub use client::{
    ADDON_CLIENT_TIMEOUT, ADDON_META_TIMEOUT, ADDON_SUBTITLE_TIMEOUT, AddonClient, StreamParser,
    build_catalog_url, normalize_clear_keys, parse_subtitles_response,
};
pub use manifest::{
    ADDON_LIBRARY_RESOURCE, ADDON_PLAYER_RESOURCE, AddonBehaviorHints, AddonCatalog,
    AddonExtraProperty, AddonManifest, AddonResource, ManagedAddon, addon_transport_base_url,
    build_addon_resource_url, canonical_subtitle_type, encode_addon_path_segment,
    encode_unsafe_http_url_chars, ensure_manifest_suffix, normalize_manifest_url, parse_manifest,
    resolve_against_manifest, to_configure_url,
};
pub use repository::{AddAddonResult, AddonRefreshJobs, AddonRepository};
pub use tracking::{
    AddonEventDispatcher, AddonLibraryAction, AddonPlayerAction, LIBRARY_EVENT_VIDEOS_CHUNK_SIZE,
    TRACKING_EVENT_TIMEOUT, TrackingAddonConsent, build_addon_event_url, is_media_server_id,
    library_video_id_chunks, plan_library_event_urls, plan_library_video_event_urls,
    plan_player_event_urls,
};
