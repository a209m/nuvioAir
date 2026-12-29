pub mod assets;
pub mod facade;
pub mod host;
pub mod ipc;
pub mod phase2;
pub mod phase3;
pub mod phase4;
pub mod phase5;
pub mod phase6;
pub mod phase7;
pub mod phase8;
pub mod state;

pub use assets::{ASSET_ALLOWED_HOSTS, AssetError, AssetTarget, asset_cache_key, parse_asset_path, parse_asset_uri};
pub use facade::AppFacade;
pub use tokio::sync::broadcast::error::RecvError as BroadcastRecvError;
pub use host::{
    AppEvent, BoxFuture, FileDialogSpec, GpuBackend, PlayerTelemetry, TrailerFrame, UiHost,
    VideoSurfaceTarget, WindowAction,
};
pub use ipc::{
    ALL_THEMES, AuthStateDto, AvatarCatalogItemDto, BootstrapState, DEFAULT_CUSTOM_GRADIENT,
    DEFAULT_LAYOUT_MODE, DEFAULT_NAV_BAR_STYLE, DEFAULT_THEME_ID, DeviceLinkPollDto,
    DeviceLinkSessionDto, DiscoveredServerDto, LocaleBundle, LocaleOption, LocaleState,
    MdbListDeviceAuthDto, MdbListDevicePollDto, MdbListSettingsDto, MdbListSettingsPatch,
    MemberAccessDto, PinVerifyResultDto, ProfileBackgroundItemDto, ProfileCreateInput,
    ProfileSummary, ProfileSwitchResult, ProfileUpdateInput, RememberedStartupDto, SecretStatus,
    ServerCapabilitiesDto, ServerStatusDto, ShellPrefs, ShellPrefsPatch, SyncStatusDto,
    ThemeSettings, TmdbSettingsDto, TmdbSettingsPatch, VersionInfo, bundled_icon_png,
    is_valid_theme_id, list_locale_options, mask_hint, splash_data_json, theme_bg_rgb,
    validate_custom_gradient, validate_external_url, validate_hex_rgb, validate_layout_mode,
    validate_nav_bar_style, validate_pin_format,
};
pub use phase3::{
    CalendarStateDto, CatalogAddonSource, CatalogOpenReq, CatalogPageDto,
    CollectionImportResultDto, CollectionModelDto, CustomListDto, DiscoverInitDto,
    DiscoverQueryReq, EntityBrowseDto, EntityBrowseReq, EpisodeDto, FolderDetailDto,
    FolderTabDto, HomeCatalogPrefDto, HomeLoadDto, HomeRowDto, HomeSettingsDto,
    HomeSettingsPatchDto, LibraryFacetOptionDto, LibraryFacetsDto, LibraryHorizontalSectionDto,
    LibraryItemDto, LibraryItemInputDto, LibraryQueryReq, LibraryStateDto, MetaCollectionDto,
    MetaDetailsDto, MetaScreenSettingsDto, MetaScreenSettingsPatchDto, PersonDetailDto,
    SearchSectionEventDto, SearchStartedDto, SeasonGroupDto, ShufflePickDto, ToggleWatchedReq,
};
pub use phase4::{
    AddAddonResultDto, BadgePackSummaryDto, CloudLibraryItemDto, DebridDeviceAuthDto,
    DebridDevicePollDto, DebridProviderStatusDto, DebridResolveDto, DebridResolveReq,
    LocalPluginStreamProvider, ManagedAddonDto, PluginScraperDto, PluginSettingsResponseDto,
    PluginSettingsSaveReq, PluginTestResultDto, PluginsStateDto, StreamGroupDto, StreamItemDto,
    StreamsOpenReq, StreamsSessionDto, StreamsUpdateEventDto,
};
pub use phase5::{
    DispatchOutcomeDto, ExternalLaunchPlanDto, ExternalPlayerInfoDto, ExternalPlayerLaunchInput,
    KV_EXTERNAL_PLAYER_CUSTOM, OnlineSubtitleDto, OnlineSubtitlesRequestDto, PipCapabilityDto,
    PipStateDto, SUBTITLE_FONTS_DIR_NAME, SkipIntervalsQuery, SubResourceTarget, SubtitleFontDto,
    TrailerStartResultDto, encode_trailer_frame, ensure_not_symlink_or_reparse,
    is_windows_reserved_device_name, parse_pip_resize_edge, parse_sub_uri, resolve_sub_file_path,
    validate_custom_executable_path,
};
pub use phase6::{
    DownloadEnqueueInput, DownloadEnqueueOutcomeDto, DownloadProgressEventDto,
    DownloadSubtitleInput, JellyfinEmbySignInInput, P2pStatusDto, PlexPinPollDto, PlexPinStartDto,
    PlexServerCandidateDto, ServerConnectionDto, SiloLoginInput, TuneRecommendationDto,
    UsenetIndexerDto, UsenetIndexerSaveInput, UsenetProviderDto, UsenetProviderSaveInput,
    UsenetSourcesDto, UsenetSourcesSaveInput, UsenetStatusDto, UsenetTestResultDto,
};
pub use phase7::{
    AutoSyncRunRequest, AutoSyncRunResultDto, AutoSyncSettingsDto, AutoSyncSettingsPatch,
    PartyChatMessageDto, PartyCreateMediaInput, PartyMediaDto, PartyMemberDto, PartyPlaybackDto,
    PartyPlayerMediaInfo, PartySharedStreamDto, PartySyncCommandDto, ShareTargetValidationDto,
    WatchPartyStateDto,
};
pub use phase8::{
    FullSettingsDto, LayoutSettingsDto, LayoutSettingsPatch, LicenseNoticeDto, LogEntryDto,
    MembershipOverviewDto, PlaybackSettingsDto, PlaybackSettingsPatch, ResumePromptDto,
    SupporterEntryDto, SystemSettingsDto, SystemSettingsPatch, TrackerAccountDto,
    TrackerAuthPollDto, TrackerDeviceAuthDto, TrackerSyncSettingsDto, TrackerSyncSettingsPatch,
    TrackersStatusDto, UpdateCheckDto, UpdateInstallResultDto,
};
pub use nuvio_mpv::{
    DiscoveredPlayer, ExternalPlayerKind, PipCapability, PipResizeEdge, PipState, PlayerAction,
    PlayerStreamInfo, SubtitleStyle,
};
pub use nuvio_p2p::{
    P2pCacheClearResult, P2pSettings, P2pStatsSnapshot, P2pStreamHandle, P2pStreamRequest,
};
pub use nuvio_streams::downloads::DownloadItem;
pub use nuvio_streams::skip::{ParentalGuideResult, SkipInterval, SubmitIntroRequest};
pub use nuvio_usenet::{UsenetConfiguration, UsenetSort};
#[cfg(target_os = "macos")]
pub use ipc::bundled_icon_icns;
#[cfg(target_os = "windows")]
pub use ipc::bundled_icon_ico;
pub use state::RuntimeInfo;
