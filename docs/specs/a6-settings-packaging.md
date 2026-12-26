# A6 Audit — NuvioDesktop `0.1.45-beta` Settings Surface, Platform Integrations, Auto-Updater, Diagnostics & Packaging Pipeline

> **Scope:** Implementation-grade audit of `NuvioDesktop-0.1.45-beta` for a 1:1 from-scratch rebuild.
> **Source Root:** `NuvioDesktop@0.1.45-beta`
> **Version:** `VERSION_NAME=0.1.45-beta`, `VERSION_CODE=45` (`composeApp/Configuration/DesktopVersion.properties`)
> **Package / Bundle ID:** `com.nuvio.media.desktop` (macOS, Flatpak, Sentry); MSI UpgradeCode `{395990EE-9B8A-3548-922C-E7A23A495B8D}`
> **Verification note:** All measurements, keys, defaults, and behaviors below come directly from source files in the reference checkout. Items downloaded only during CI/Gradle builds (JDK 25 runtime, `nuvio-usenet`, `sherpa-onnx` native JARs, Maven JARs/Skiko) are explicitly marked **Not materialized in checkout** rather than guessed.

---

## 1. Settings Surface & Complete File Inventory

### 1.1 Source File Counts (Verified)

| Layer | Path | Count |
|---|---|---:|
| `commonMain` | `composeApp/src/commonMain/kotlin/com/nuvio/app/features/settings/` | **98** |
| `fullCommonMain` | `composeApp/src/fullCommonMain/kotlin/com/nuvio/app/features/settings/` | **1** (`PluginsSettingsPage.kt`) |
| `desktopMain` | `composeApp/src/desktopMain/kotlin/com/nuvio/app/features/settings/` | **11** |
| **Total** | | **110** |

#### Desktop Storage Mechanism & Paths
All desktop preferences persist as Java `.properties` files written atomically via `DesktopStorage` (`composeApp/src/desktopMain/kotlin/com/nuvio/app/core/storage/DesktopStorage.kt`).

| OS | `DesktopStorage.rootDir` (App Data) | `DesktopStorage.cacheDir` (Cache) |
|---|---|---|
| macOS | `~/Library/Application Support/Nuvio` | `~/Library/Caches/Nuvio` |
| Windows | `%APPDATA%\Nuvio` (fallback `~/AppData/Roaming/Nuvio`) | `%LOCALAPPDATA%\Nuvio\Cache` (fallback `~/AppData/Local/Nuvio/Cache`) |
| Linux | `$XDG_CONFIG_HOME/nuvio` (fallback `~/.config/nuvio`) | `$XDG_CACHE_HOME/nuvio` (fallback `~/.cache/nuvio`) |

- Profile-scoped keys use `ProfileScopedKey.of(key, profileId)` inside the same `.properties` file.
- Cloud sync runs through `ProfileSettingsSync` (`composeApp/src/commonMain/kotlin/com/nuvio/app/core/sync/ProfileSettingsSync.kt`), calling Supabase RPCs `sync_pull_profile_settings_blob` and `sync_push_profile_settings_blob` with `p_platform = "desktop"` (`DESKTOP_SYNC_PLATFORM` in `SyncPlatform.kt:4`), schema `version = 4`, debounced `500 ms`.
- **Credential Stripping Policy** (`ProfileSettingsCredentialPolicy.kt`): before pushing to cloud, these keys are stripped from the blob; on pull, local values are preserved (except `tmdb_api_key`, which is unconditionally stripped on pull too):
  - `player_settings`: `animeskip_client_id`, `introdb_api_key`
  - `debrid_settings`: `debrid_torbox_api_key`, `debrid_premiumize_api_key`, `debrid_real_debrid_api_key`
  - `tmdb_settings`: `tmdb_api_key` (stripped both directions)
  - `mdblist_settings`: `mdblist_api_key`

---

### 1.2 Desktop Feature Policy Flags

Defined in `composeApp/src/desktopMain/kotlin/com/nuvio/app/core/build/AppFeaturePolicy.desktop.kt` (gates which settings pages/rows render on desktop):

| Flag | Desktop Value | Impact on Settings UI |
|---|---|---|
| `pluginsEnabled` | `true` | Shows Content Discovery → Plugins & auto-play plugin filters |
| `downloadsEnabled` | `true` | Downloads enabled |
| `notificationsEnabled` | `false` | **Hides** `SettingsPage.Notifications` completely |
| `supportersContributorsPageEnabled` | `true` | Shows About → Supporters & Contributors |
| `donationActionsEnabled` | `true` | Enables donate/membership buttons |
| `donationProgressEnabled` | `false` | Hides donation monthly goal progress bar |
| `accountDeletionEnabled` | `false` | **Hides** Account → Delete Account card |
| `personalMediaAddonCopyEnabled` | `false` | Standard addon description copy |
| `p2pEnabled` | `true` | Shows Playback → P2P Streaming |
| `usenetEnabled` | `true` | Shows Integrations → Usenet (+ Sorting/Diagnostics/Stats) |
| `externalPlayerSupported` | `true` | Shows Playback → Player & external player picker |
| `trailerPlaybackMode` | `IN_APP` | Shows Hover Preview trailer section & Meta hero trailer switch |
| `youTubeTrailerPlaybackEnabled` | `true` | Full trailer copy |
| `heroTrailerPlaybackSupported` | `true` | Shows Meta Screen → Hero Trailer Playback |
| `inAppUpdaterEnabled` | `true` | Shows About → Check for Updates (unless Flatpak) |
| `imdbRatingLogoEnabled` | `true` | Shows IMDb logo |
| `mediaPlaybackForegroundServiceEnabled` | `false` | Android-only |
| `downloadForegroundServiceEnabled` | `false` | Android-only |
| `customServerConnectionsEnabled` | `true` | Enables custom Supabase server config |

Additional desktop UI gates in `SettingsScreen.kt:131-141` and `PlaybackSettingsModel.kt:28-36`:
- `SettingsPage.PlaybackBuffer` is **hidden** on desktop (`!isIos && !isDesktop`).
- `PlaybackInterfaceSettings` **hides** `useLegacyPlayerLayout`, `touchGesturesEnabled`, `rememberBrightness` on desktop.
- `PlaybackAudioSettings` **hides** `nightMode` and iOS audio output section on desktop.
- `PlaybackVideoSettings` **hides** Android libmpv options, `mapDV7ToHevc`, `tunnelingEnabled`, and iOS video options; **shows** `nvidiaRtxSuperResolutionEnabled` & `nvidiaRtxHdrEnabled` **only when `isWindows`**.
- `PlaybackSubtitleSettings` **hides** `libassRenderMode` and `libassRenderScale` on desktop (keeps `useLibass` toggle).
- `SettingsPage.HoverPreview` is **desktop-only** (`SettingsSearch.kt:421`).
- `DesktopNavigationLayout` selector & `HomeBackgroundMode` selector are **desktop-only**.
- `DesktopTraySettings` is **Windows-only** (`DesktopHostOs.WINDOWS && SystemTray.isSupported()`).
- `DesktopRendererSettings` (OpenGL toggle) is **Windows non-ARM64 only**.
- `UpdateChannelSettingsRow` is **hidden on desktop** (`AppUpdaterPlatform.hasSingleUpdateChannel = true`).

---

### 1.3 Settings Navigation Tree (`SettingsModels.kt`)

5 top-level `SettingsCategory` groups (`You`, `Look`, `Watch`, `Services`, `System`). Responsive split-pane layout switches at `maxWidth >= 960.dp` (tablet/desktop sidebar+detail) vs `< 960.dp` (single-column stack); `isTabletLayout` flag switches at `maxWidth >= 768.dp`. Desktop enables persistent inline search on Root (`rootSearchVisible = isDesktop`).

- **You**
  - `Account`
  - Action: *Switch Profile* (when `onSwitchProfile != null`)
  - Action: *Watch Party* (when `PartyRepository.available`)
- **Look**
  - `Appearance`
  - `Layout`
    - `Homescreen`
    - `ContinueWatching`
    - `PosterCustomization`
    - `HoverPreview` *(desktop only)*
    - `Streams`
    - `MetaScreen`
- **Watch**
  - `ContentDiscovery`
    - `Addons`
    - `MediaServers` → `MediaServer`
    - `Plugins`
    - `Catalogs`
    - Action: *Collections*
  - `Playback`
    - `PlaybackPlayer` *(visible if `externalPlayerSupported`)*
    - `PlaybackStreamSelection`
    - `PlaybackUpNext`
    - `PlaybackSkipSegments`
    - `PlaybackInterface`
    - `PlaybackAudio`
    - `PlaybackSubtitles`
    - `PlaybackVideo`
    - `PlaybackBuffer` *(hidden on desktop & iOS)*
    - `PlaybackP2p` *(visible if `P2pSettingsRepository.isVisible`)*
- **Services**
  - `Integrations`
    - `TmdbEnrichment`
    - `MdbListRatings`
    - `Debrid`
    - `Usenet` → `UsenetSorting`, `UsenetDiagnostics`, `UsenetStats`
  - `TraktAuthentication` (label: *Tracking*)
- **System**
  - `Notifications` *(hidden on desktop)*
  - `Advanced`
  - `About`
    - `SupportersContributors`
    - `LicensesAttributions`
    - Action: *Privacy Policy* (`https://nuvio.tv/privacy-policy`)
    - Action: *Check for Updates*
    - Action: *Test Update Banner* *(debug builds only)*

*(Note: `SettingsModels.kt:290-296` keeps legacy category aliases: `"Account"→You`, `"General"→Look`, `"About"|"Advanced"→System`.)*

---

### 1.4 Exhaustive Preference Inventory (Every Key, Type, Range, Default, Scope, Sync)

Legend: **Cloud Sync** = included in `ProfileSettingsSync` blob (`version=4`, `p_platform="desktop"`). **Profile** = scoped via `ProfileScopedKey.of(...)` (or `profile_$id`).

#### A. Appearance & Layout — `nuvio_theme_settings`, `nuvio_app_icon`

| UI Page | Store | Key | Type | Valid Options / Range | Default | Scope | Cloud Sync |
|---|---|---|---|---|---|---|---|
| Appearance | `nuvio_theme_settings` | `selected_theme` | String | `AppTheme`: `GOLD`, `JADE`, `ROSE_GOLD`, `ARCTIC_BLUE`, `GRAPHITE`, `CUSTOM`, `CRIMSON`, `OCEAN`, `VIOLET`, `EMERALD`, `AMBER`, `ROSE`, `WHITE` (filtered by member entitlements) | `null` → resolves to `WHITE` | Profile | Yes (`theme_settings`) |
| Appearance | `nuvio_theme_settings` | `custom_theme_colors` | String | Encoded `CustomThemeColors` (gradient gated by member tier) | `CustomThemeColors.Default` | Profile | Yes (`theme_settings`) |
| Appearance | `nuvio_theme_settings` | `amoled_enabled` | Boolean | `true` / `false` | `false` | Profile | Yes (`theme_settings`) |
| Appearance | `nuvio_app_icon` | `selected_icon_key` | String | `original`, `gold` *(entitlement `GOLD_THEME`)*, `arctic_blue`, `emerald`, `rose_gold`, `copper`, `graphite` | `original` | Global | No (Desktop-local) |
| Appearance | `nuvio_app_icon` | `selected_icon` | String? | `null`, `AppIconGold`, `AppIconArcticBlue`, `AppIconEmerald`, `AppIconRoseGold`, `AppIconCopper`, `AppIconGraphite` | `null` | Global | No (Desktop-local) |
| Appearance | `nuvio_theme_settings` | `selected_app_language` | String | 32 `AppLanguage` codes: `device`, `ar`, `bn`, `bg`, `hr`, `cs`, `nl`, `en`, `fr`, `de`, `el`, `he`, `hu`, `id`, `it`, `pl`, `pt-BR`, `pt`, `ro`, `ru`, `sk`, `sl`, `es`, `ta`, `tr`, `uk`, `ur`, `nb`, `ja`, `vi`, `zh`, `zh-Hant` | `DEVICE` (falls back to `Locale.getDefault()`) | Global | **No** *(excluded from `exportToSyncPayload`)* |
| Layout | `nuvio_theme_settings` | `liquid_glass_native_tab_bar_enabled` | Boolean | `true` / `false` *(iOS native tab bar only; synced anyway)* | `false` | Profile | Yes (`theme_settings`) |
| Layout *(desktop)* | `nuvio_theme_settings` | `desktop_navigation_layout` | String | `Sidebar`, `TopBar` *(tablet/wide only; narrow forces TopBar)* | `Sidebar` | Profile | Yes (`theme_settings`) |
| Layout | `nuvio_theme_settings` | `nav_bar_style` | String | `adaptive`, `expanded`, `compact`, `classic` *(desktop exposes only `adaptive`, `expanded`, `compact`)* | `adaptive` | Profile | Yes (`theme_settings`) |
| Layout | `nuvio_theme_settings` | `nav_bar_glow_enabled` | Boolean | `true` / `false` *(mobile floating nav bar only)* | `true` | Profile | Yes (`theme_settings`) |

#### B. Poster Customization, Card Depth, Custom Poster URL & Hover Preview

| UI Page | Store | Key / JSON Field | Type | Valid Options / Range | Default | Scope | Cloud Sync |
|---|---|---|---|---|---|---|---|
| Poster | `nuvio_poster_card_style` | `poster_card_style` → `widthDp` | Int | UI presets: `104, 112, 120, 126, 134, 140` (`heightDp = widthDp * 3 / 2`) | `126` (`heightDp=189`) | Profile | Yes (`poster_card_style_settings_payload`) |
| Poster | `nuvio_poster_card_style` | `cornerRadiusDp` | Int | UI presets: `0, 4, 8, 12, 16` | `12` | Profile | Yes |
| Poster | `nuvio_poster_card_style` | `catalogLandscapeModeEnabled` | Boolean | `true` / `false` | `false` | Profile | Yes |
| Poster | `nuvio_poster_card_style` | `hideLabelsEnabled` | Boolean | `true` / `false` | `false` | Profile | Yes |
| Poster | `nuvio_poster_card_style` | `alwaysShowLandscapeClearlogo` | Boolean | `true` / `false` | `false` | Profile | Yes |
| Poster | `nuvio_poster_card_style` | `animatedArtworkMode` | String | `Always`, `OnHover`, `Off` | `Always` | Profile | Yes |
| Poster | `nuvio_poster_card_style` | `showLibraryBadge` | Boolean | `true` / `false` | `true` | Profile | Yes |
| Hover Preview *(desktop)* | `nuvio_poster_card_style` | `hoverPreviewEnabled` | Boolean | `true` / `false` | `true` | Profile | Yes |
| Hover Preview *(desktop)* | `nuvio_poster_card_style` | `hoverPreviewOpenDelayMillis` | Int | `500..5000` step `500` ms | `2000` | Profile | Yes |
| Hover Preview *(desktop)* | `nuvio_poster_card_style` | `hoverPreviewTrailerEnabled` | Boolean | `true` / `false` | `false` | Profile | Yes |
| Hover Preview *(desktop)* | `nuvio_poster_card_style` | `hoverPreviewTrailerSoundEnabled` | Boolean | `true` / `false` | `false` | Profile | Yes |
| Hover Preview *(desktop)* | `nuvio_poster_card_style` | `hoverPreviewTrailerStartSeconds` | Int | `0..5` step `1` s | `0` | Profile | Yes |
| Hover Preview *(desktop)* | `nuvio_poster_card_style` | `homeHeroTrailerEnabled` | Boolean | `true` / `false` | `false` | Profile | Yes |
| Homescreen *(desktop)* | `nuvio_poster_card_style` | `homeBackgroundMode` | String? | `normal`, `cinematic`, `dominant_color` | `Normal` | Profile | Yes |
| Custom Poster | `nuvio_custom_poster_url` | `custom_poster_url_pattern` | String? | URL template string (blank = disabled) | `""` | Profile | Yes (`custom_poster_url_pattern`) |
| Custom Poster | `nuvio_custom_poster_url` | `custom_poster_enabled_screens` | StringSet | `CustomPosterScreen`: `HOME`, `CONTINUE_WATCHING`, `COLLECTIONS`, `LIBRARY`, `SEARCH`, `DETAILS` | All 6 (`CustomPosterScreen.ALL`) | Profile | Yes (`custom_poster_enabled_screens` CSV) |
| Card Depth | `nuvio_card_depth_style` | `card_depth_style_payload` → `enabled` | Boolean | `true` / `false` | `false` | Profile | Yes (`card_depth_style_settings_payload`) |
| Card Depth | `nuvio_card_depth_style` | `edgeStrength` | Int | Presets `28, 42, 56`; 2D pad `0..70` | `28` | Profile | Yes |
| Card Depth | `nuvio_card_depth_style` | `sheenStrength` | Int | Presets `0, 10, 16`; 2D pad `0..25` | `10` | Profile | Yes |
| Card Depth | `nuvio_card_depth_style` | `edgeCoverage` | Int | Presets `0, 50, 100`; slider `0..100` | `0` | Profile | Yes |
| Card Depth | `nuvio_card_depth_style` | `postersEnabled`, `continueWatchingEnabled`, `episodeCardsEnabled`, `castEnabled`, `trailersEnabled` | Boolean ×5 | `true` / `false` | All `true` | Profile | Yes |

#### C. Homescreen, Continue Watching, Meta Screen & Streams

| UI Page | Store | Key / JSON Field | Type | Valid Options / Range | Default | Scope | Cloud Sync |
|---|---|---|---|---|---|---|---|
| Homescreen | `nuvio_home_catalog_settings` | `home_catalog_settings` → `heroEnabled` | Boolean | `true` / `false` | `true` | Profile | Dedicated `HomeCatalogSettingsSyncService` |
| Homescreen | `nuvio_home_catalog_settings` | `showCatalogType` | Boolean | `true` / `false` | `true` | Profile | Dedicated sync |
| Homescreen | `nuvio_home_catalog_settings` | `hideUnreleasedContent` | Boolean | `true` / `false` | `false` | Profile | Dedicated sync |
| Homescreen | `nuvio_home_catalog_settings` | `followAddonsOrder` | Boolean | `true` / `false` | `false` | Profile | Dedicated sync |
| Homescreen | `nuvio_home_catalog_settings` | `items` (catalog & collection order, `enabled`, `customTitle`, `heroSourceEnabled` max `2`) | List | `HERO_SOURCE_SELECTION_LIMIT = 2` | Addon order | Profile | Dedicated sync |
| Continue Watching | `nuvio_continue_watching_preferences` | `continue_watching_preferences` → `isVisible` | Boolean | `true` / `false` | `true` | Profile | Yes (`continue_watching_settings_payload`) |
| Continue Watching | same | `style` | Enum | `Card`, `Wide`, `Poster` | `Card` | Profile | Yes |
| Continue Watching | same | `upNextFromFurthestEpisode` | Boolean | `true` / `false` | `true` | Profile | Yes |
| Continue Watching | same | `use_episode_thumbnails_in_cw` | Boolean | `true` / `false` | `true` | Profile | Yes |
| Continue Watching | same | `show_unaired_next_up` | Boolean | `true` / `false` | `true` | Profile | Yes |
| Continue Watching | same | `show_premieres_in_cw` | Boolean | `true` / `false` | `true` | Profile | Yes |
| Continue Watching | same | `blur_continue_watching_next_up` | Boolean | `true` / `false` | `false` | Profile | Yes |
| Continue Watching | same | `showResumePromptOnLaunch` | Boolean | `true` / `false` | `true` | Profile | Yes |
| Continue Watching | same | `sort_mode` | Enum | `DEFAULT`, `STREAMING_STYLE`, `SPLIT_UPCOMING` | `DEFAULT` | Profile | Yes |
| Continue Watching | same | `click_action` | Enum | `STREAM`, `DETAILS`, `DETAILS_FOR_UPCOMING` | `STREAM` | Profile | Yes |
| Continue Watching | same | `dismissedNextUpKeys` | Set<String> | Internal keys | `emptySet()` | Profile | Yes |
| Meta Screen | `nuvio_meta_screen_settings` | `meta_screen_settings` → `backgroundMode` | Enum | `normal`, `cinematic`, `dominant_color` | `DominantColor` | Profile | Yes (`meta_screen_settings_payload`) |
| Meta Screen | same | `posterTransitionEnabled` | Boolean | `true` / `false` *(gated by `supportsPosterNavigationMotion`)* | `false` | Profile | Yes |
| Meta Screen | same | `heroTrailerPlayback` | Boolean | `true` / `false` | `false` | Profile | Yes |
| Meta Screen | same | `tabLayout` | Boolean | `true` / `false` | `false` | Profile | Yes |
| Meta Screen | same | `showOverallRatings` | Boolean | `true` / `false` | `true` | Profile | Yes |
| Meta Screen | same | `episodeRatingsVisibility` | Enum | `SHOW_ALL`, `HIDE_EPISODES`, `HIDE_UNWATCHED_EPISODES` | `SHOW_ALL` | Profile | Yes |
| Meta Screen | same | `episodeCardStyle` | Enum | `Horizontal`, `List` | `Horizontal` | Profile | Yes |
| Meta Screen | same | `blurUnwatchedEpisodes` | Boolean | `true` / `false` | `false` | Profile | Yes |
| Meta Screen | same | `items` (`MetaScreenSectionKey`: `ACTIONS`, `OVERVIEW`, `PRODUCTION`, `CAST`, `COMMENTS`, `TRAILERS`, `EPISODES`, `DETAILS`, `COLLECTION`, `MORE_LIKE_THIS` — desktop hides `ACTIONS`/`OVERVIEW` as hero-owned; `tabGroup` `1..3`, max 3 per group) | List | Reorder + toggle + group | Default order | Profile | Yes |
| Meta Screen | `nuvio_episode_shuffle` *(via `EpisodeShuffleRepository`)* | `available` (+ per-show map `shows`) | Boolean | `true` / `false` | `false` | Profile | No |
| Streams | `nuvio_stream_badge_settings` | `show_file_size_badges` | Boolean | `true` / `false` | `true` | Profile | Yes (`stream_badge_settings`) |
| Streams | `nuvio_stream_badge_settings` | `stream_badge_placement` | String | `TOP`, `BOTTOM` | `BOTTOM` | Profile | Yes |
| Streams | `nuvio_stream_badge_settings` | `stream_badge_rules` | String (JSON) | Up to `STREAM_BADGE_IMPORT_LIMIT = 3` HTTP(S) rule URLs + active flag | Empty | Profile | Yes |
| Streams | `nuvio_stream_badge_settings` | `show_badges_in_player` | Boolean | `true` / `false` | `false` | Profile | Yes |
| Streams | `nuvio_stream_badge_settings` | `player_badge_source` | String | URL from imported rules, or `""` ("same as stream list") | `""` | Profile | Yes |
| Streams | `nuvio_stream_badge_settings` | `stream_background_mode` | String | `Normal`, `Cinematic` *(hidden on tablet/wide layout)* | `Normal` | Profile | Yes |
| Streams | `nuvio_stream_badge_settings` | `show_addon_logo` | Boolean | `true` / `false` | `false` | Profile | **No** *(excluded from `exportToSyncPayload`)* |

#### D. Content Discovery (Search, Addons, Media Servers, Plugins, Collections)

| UI Page | Store | Key(s) | Type | Default / Notes | Scope | Cloud Sync |
|---|---|---|---|---|---|---|
| Content Discovery | `nuvio_search_history` | `enabled` (+ history list) | Boolean | `true` | Profile | No |
| Addons | `nuvio_addons` | Addon manifests, enabled flags, order | JSON | Managed by `AddonRepository` | Profile | Separate sync |
| Media Servers | `nuvio_servers` | `ServerConnection` (`id`, `providerId`: `jellyfin`/`emby`/`plex`/`silo`, `name`, `address`, `userName`, `enabled`, `useCatalogMetadata`, `importWatchState`, `libraries[].selected`) | JSON | Empty | Profile | Separate `MediaServerSync` |
| Plugins | `nuvio_plugins` | Plugin repos, scrapers, enabled flags, per-plugin settings | JSON | `fullCommonMain/features/plugins/` | Profile | No |
| Collections | `nuvio_collections`, `nuvio_collection_mobile_settings` | `collection_mobile_settings` JSON payload | JSON | Managed by `CollectionRepository` | Profile | Yes (`collection_mobile_settings_payload`) |

#### E. Playback Settings — `nuvio_player_settings`, `nuvio_autosync_settings`, `audio_sync_settings`, `torrent_settings`, `nuvio_player_runtime`

All keys in `nuvio_player_settings` are profile-scoped. Most are in `syncKeys` (synced via `player_settings` in `ProfileSettingsSync`). Notable **unsynced** desktop keys: `desktop_external_player_enabled`, `desktop_external_player_id`, `desktop_custom_player_path`, `pending_external_playback`, `playback_brightness`, `use_legacy_player_layout`, `show_player_loading_status` *(actually IN `syncKeys`!)*, `introdb_api_key` *(stripped)*, `animeskip_client_id` *(stripped)*.

| Sub-page | Key | Type | Valid Options / Range | Default | Desktop? | Cloud Sync |
|---|---|---|---|---|---|---|
| **Player** | `desktop_external_player_enabled` | Boolean | `true` / `false` | `false` | Yes | **No** |
| Player | `desktop_external_player_id` | String? | Detected player ID (`mpv`, `vlc`, `iina`, custom) | `null` | Yes | **No** |
| Player | `desktop_custom_player_path` | String? | Absolute path (`.exe`/`.app`/bin) | `null` | Yes | **No** |
| Player | `external_player_forward_subtitles` | Boolean | `true` / `false` | `false` | Yes (when player supports options) | Yes |
| Player | `external_player_send_skip_segments` | Boolean | `true` / `false` | `false` | Android only | Yes |
| Player | `android_playback_engine` | String | `ExoPlayer`, `Libmpv`, `Auto` | `ExoPlayer` | Android only | Yes |
| Player | `auto_switch_playback_engine_on_error` | Boolean | `true` / `false` | `true` | Android only | Yes |
| **Stream Selection** | `stream_reuse_last_link_enabled` | Boolean | `true` / `false` | `false` | Yes | Yes |
| Stream Selection | `stream_reuse_last_link_cache_hours` | Int | `1, 2, 3, 6, 12, 24, 48, 72, 168` | `24` | Yes | Yes |
| Stream Selection | `stream_auto_play_mode` | String | `MANUAL`, `FIRST_STREAM`, `REGEX_MATCH` | `MANUAL` | Yes | Yes |
| Stream Selection | `stream_auto_play_regex` | String | Regex pattern | `""` | Yes | Yes |
| Stream Selection | `stream_auto_play_fallback_on_failure` | Boolean | `true` / `false` | `false` | Yes | Yes |
| Stream Selection | `stream_auto_play_fallback_max_sources` | Int | `1..10` step `1` | `3` | Yes | Yes |
| Stream Selection | `stream_auto_play_fallback_startup_timeout_seconds` | Int | `5..45` step `5` s | `15` | Yes | Yes |
| Stream Selection | `stream_auto_play_timeout_seconds` | Int | `0, 1..10, 15, 20, 25, 30, Int.MAX_VALUE` | `3` | Yes | Yes |
| Stream Selection | `stream_auto_play_source` | String | `ALL_SOURCES`, `INSTALLED_ADDONS_ONLY`, `ENABLED_PLUGINS_ONLY` | `ALL_SOURCES` | Yes | Yes |
| Stream Selection | `stream_auto_play_selected_addons` | StringSet | Addon names (incl. built-in Usenet) | `emptySet()` (all) | Yes | Yes |
| Stream Selection | `stream_auto_play_selected_plugins` | StringSet | Enabled plugin scraper names | `emptySet()` (all) | Yes | Yes |
| **Up Next** | `stream_auto_play_next_episode_enabled` | Boolean | `true` / `false` | `false` | Yes | Yes |
| Up Next | `stream_auto_play_next_episode_fallback_enabled` | Boolean | `true` / `false` | `true` | Yes (when `MANUAL`) | Yes |
| Up Next | `still_watching_enabled` | Boolean | `true` / `false` | `false` | Yes | Yes |
| Up Next | `still_watching_episode_threshold` | Int | `2..6` step `1` | `3` | Yes | Yes |
| Up Next | `stream_auto_play_prefer_binge_group` | Boolean | `true` / `false` | `true` | Yes | Yes |
| Up Next | `stream_auto_play_reuse_binge_group` | Boolean | `true` / `false` | `false` | Yes | Yes |
| Up Next | `preload_next_episode_sources` | Boolean | `true` / `false` | `false` | Yes | Yes |
| Up Next | `next_episode_threshold_mode` | String | `PERCENTAGE`, `MINUTES_BEFORE_END` | `PERCENTAGE` | Yes | Yes |
| Up Next | `next_episode_threshold_percent_v2` | Float | `97f..100f` step `0.5f` | `99f` | Yes | Yes |
| Up Next | `next_episode_threshold_minutes_before_end_v2` | Float | `0f..3.5f` step `0.5f` | `2f` | Yes | Yes |
| **Skip Segments** | `skip_intro_enabled` | Boolean | `true` / `false` | `true` | Yes | Yes |
| Skip Segments | `auto_skip_segment_types` | StringSet | `AutoSkipSegmentType`: `INTRO`, `RECAP`, `OUTRO`, `MOVIE_CREDITS` | `emptySet()` | Yes | Yes |
| Skip Segments | `animeskip_enabled` | Boolean | `true` / `false` | `false` | Yes | Yes |
| Skip Segments | `animeskip_client_id` | String | Client ID | `""` | Yes | **Stripped** |
| Skip Segments | `intro_submit_enabled` | Boolean | `true` / `false` | `false` | Yes | Yes |
| Skip Segments | `introdb_api_key` | String | Verified via `SkipIntroRepository.verifyIntroDbApiKey` | `""` | Yes | **Stripped** |
| Skip Segments | `auto_skip_movie_credits` / `auto_skip_post_credits` | Boolean | Legacy/synced flags | `false` | Legacy | Yes |
| **Interface** | `use_legacy_player_layout` | Boolean | `true` / `false` | `false` | Hidden desktop | No |
| Interface | `show_loading_overlay` | Boolean | `true` / `false` | `true` | Yes | Yes |
| Interface | `show_player_loading_status` | Boolean | `true` / `false` | `true` | Yes | Yes |
| Interface | `pause_overlay_enabled` | Boolean | `true` / `false` | `true` | Yes | Yes |
| Interface | `show_parental_guide` | Boolean | `true` / `false` | `true` | Yes | Yes |
| Interface | `touch_gestures_enabled` | Boolean | `true` / `false` | `true` | Hidden desktop | Yes |
| Interface | `remember_brightness` | Boolean | `true` / `false` | `false` | Hidden desktop | Yes |
| Interface | `hold_to_speed_enabled` | Boolean | `true` / `false` | `true` | Yes | Yes |
| Interface | `hold_to_speed_value` | Float | `1.25f, 1.5f, 1.75f, 2f, 2.5f, 3f` | `2f` | Yes | Yes |
| Interface | `android_exo_chapters_enabled` | Boolean | `true` / `false` | `isDesktop` (`true` on desktop) | Yes | Yes |
| Interface | `chapter_title_enabled` | Boolean | `true` / `false` | `true` | Yes | Yes |
| **Audio** | `preferred_audio_language` | String | `DEFAULT`, `DEVICE`, `ORIGINAL`, or ISO code | `DEVICE` | Yes | Yes |
| Audio | `secondary_preferred_audio_language` | String? | `null`, `ORIGINAL`, or ISO code | `null` | Yes | Yes |
| Audio | `night_mode` | String | `off`, `light`, `medium`, `strong` | `OFF` | Hidden desktop | Yes |
| Audio | `remember_audio_delay_per_device` | Boolean | `true` / `false` | `true` | Yes | Yes |
| Audio | `persist_audio_amplification`, `audio_amplification_db`, `center_mix_level_db` | Bool/Int | Stored/synced (`0` dB default) | `false` / `0` / `0` | Synced | Yes |
| Audio | `downmix_enabled` | Boolean | Requires `decoderPriority == 2` | `false` | Yes (gated) | Yes |
| Audio | `audio_output_channels` | String | `2.0, 2.1, 3.0, 3.1, 4.0, 4.1, 5.0, 5.1, 7.0, 7.1` | `2.0` | Yes (gated) | Yes |
| Audio | `maintain_original_audio_on_downmix` | Boolean | `true` / `false` | `true` | Yes (gated) | Yes |
| **Subtitles** | `preferred_subtitle_language` | String | `NONE`, `DEVICE`, `FORCED`, or ISO code | `NONE` | Yes | Yes |
| Subtitles | `secondary_preferred_subtitle_language` | String? | `null`, `FORCED`, or ISO code | `null` | Yes | Yes |
| Subtitles | `subtitle_strip_sdh` | Boolean | `true` / `false` | `false` | Yes | Yes |
| Subtitles | `subtitle_use_forced_subtitles` | Boolean | `true` / `false` | `true` | Yes | Yes |
| Subtitles | `subtitle_show_only_preferred_languages` | Boolean | `true` / `false` | `false` | Yes | Yes |
| Subtitles | `subtitle_appearance` (+ `subtitle_ass_style`) | JSON String | `fontId` (imported `.ttf`/`.otf` or `sans`/`serif`/`mono`/`default`), `backgroundRadius` `0..24` step `2`, `shadowEnabled`, `shadowOpacity` `0..100` step `5`, `shadowSize` `1..8` step `1` | Defaults | Yes | Yes |
| Subtitles | `subtitle_font_size_sp` | Int | `6..40` step `2` (desktop/iOS); `12..60` (Android) | `18` | Yes | Yes |
| Subtitles | `subtitle_bold` | Boolean | `true` / `false` | `false` | Yes | Yes |
| Subtitles | `subtitle_text_color` | Hex String | 10 swatches + alpha `0..100%` step `5` | `Color.White` | Yes | Yes |
| Subtitles | `subtitle_background_color` | Hex String | 10 swatches + alpha `0..100%` step `5` | `Transparent` | Yes | Yes |
| Subtitles | `subtitle_outline_enabled` | Boolean | `true` / `false` | `true` | Yes | Yes |
| Subtitles | `subtitle_outline_color` | Hex String | 10 swatches | `Color.Black` | Yes | Yes |
| Subtitles | `subtitle_outline_width` | Int | `1..5` step `1` | `2` | Yes | Yes |
| Subtitles | `subtitle_bottom_offset` | Int | `0..200` step `5` | `20` | Yes | Yes |
| Subtitles | `use_libass` | Boolean | `true` / `false` | `true` | Yes | Yes |
| Subtitles | `libass_render_mode` / `libass_render_scale` / `libass_render_type` | String | `OVERLAY`/`VIDEO_EFFECT`; `FULL`/`THREE_QUARTER`/`HALF`/`THIRD`/`QUARTER`; `CUES` | `OVERLAY`/`FULL`/`CUES` | Hidden desktop | Yes |
| Subtitles *(AutoSync)* | `nuvio_autosync_settings`: `preferred_subtitle_auto_sync_on_start` | Boolean | `true` / `false` | `true` | Yes | **No** |
| Subtitles *(AutoSync)* | `nuvio_autosync_settings`: `auto_sync_aggressive_mode` | Boolean | `true` (thorough) / `false` (passive) | `true` | Yes | **No** |
| Subtitles *(AutoSync)* | `nuvio_autosync_settings`: `auto_sync_tolerance_ms` | Int | `0, 100, 200, 300, 400, 500` | `300` | Yes | **No** |
| Subtitles *(AudioSync)* | `audio_sync_settings`: `audio_sync_fallback_enabled` | Boolean | `true` / `false` | `false` | Yes | **No** |
| Subtitles *(AudioSync)* | `audio_sync_settings`: `audio_sync_sampling_mode` | String | `OFF`, `LOW`, `HIGH` *(desktop/iOS hide `OFF`, coerce to `LOW`)* | `LOW` | Yes | **No** |
| **Video** | `decoder_priority` | Int | `0` (device only), `1` (prefer device), `2` (prefer app) | `1` | Yes | Yes |
| Video | `nvidia_rtx_super_resolution_enabled` | Boolean | `true` / `false` | `false` | **Windows only** | Yes |
| Video | `nvidia_rtx_hdr_enabled` | Boolean | `true` / `false` | `false` | **Windows only** | Yes |
| Video | `map_dv7_to_hevc`, `tunneling_enabled`, `android_libmpv_*` | Bool/Str | Android-only | `false`/`true`/`GpuNext` | Hidden desktop | Yes |
| Video | `ios_*` (13 keys: preset, tone mapping, primaries, transfer, hw decoder, audio output, EDR, colorspace hint, compute peak, deband, interpolation, brightness/contrast/sat/gamma) | Mixed | iOS-only | See `PlayerSettingsRepository.kt:120-133` | Hidden desktop | Yes |
| **Buffer** *(hidden desktop)* | `exo_native_memory_enabled`, `buffer_engine_enabled`, `min_buffer_ms` (`15000`, `5..120s` heap / `5..1200s` native), `max_buffer_ms` (`45000`), `buffer_for_playback_ms` (`5000`, `1..60s`), `buffer_for_playback_after_rebuffer_ms` (`3000`, `1..120s`), `back_buffer_duration_ms` (`10000`, `0..120s` step `5s`), `target_buffer_size_mb` (`100`, min `50` step `25`), `vod_cache_enabled` (`false`), `vod_cache_size_mode` (`AUTO`/`MANUAL`), `vod_cache_size_mb` (`500`, min `100`, max `65536`) | Mixed | Android ExoPlayer only | See `PlaybackBufferSettings.kt` | **Hidden** | Yes |
| **P2P** | `torrent_settings`: `p2p_enabled` | Boolean | `true` / `false` (requires consent dialog) | `false` | Yes | **No** |
| P2P | `torrent_settings`: `enable_upload` | Boolean | `true` / `false` (not exposed on UI page) | `true` | Stored | **No** |
| P2P | `torrent_settings`: `hide_torrent_stats` | Boolean | `true` / `false` | `false` | Yes | **No** |
| P2P | `torrent_settings`: `torrent_profile` | String | `SOFT`, `BALANCED`, `FAST` | `BALANCED` | Yes | **No** |
| P2P | `torrent_settings`: `cache_size` | String | `MEMORY_ONLY`, `NONE`, `GB_2`, `GB_5`, `GB_10` | `GB_2` | Yes | **No** |
| Runtime | `nuvio_player_runtime`: `volume_level` | Float | Debounced `250 ms` | `1.0f` | Global | **No** |
| Runtime | `nuvio_window_state`: `was_fullscreen`, `was_maximized`, `window_x`, `window_y`, `window_width`, `window_height` | Bool/Float | Min usable size `200f` | `false`/null/`1280×820` | Global | **No** |
| Runtime | `nuvio_player_settings`: `resize_mode` | String | `Fit`, `Fill`, `Zoom`, `Stretch` | `Fit` | Profile | Yes |

#### F. Integrations — TMDB, MDBList, Debrid, Usenet, Tracking

| UI Page | Store | Key(s) | Type | Valid Options / Range | Default | Scope | Cloud Sync |
|---|---|---|---|---|---|---|---|
| **TMDB** | `nuvio_tmdb_settings` | `tmdb_enabled` | Boolean | `true` / `false` | `false` | Profile | Yes |
| TMDB | `nuvio_tmdb_settings` | `tmdb_api_key` | String | Personal API key override | `""` | Profile | **Stripped both ways** |
| TMDB | `nuvio_tmdb_settings` | `tmdb_language` | String | Normalized lang code | `"en"` | Profile | Yes |
| TMDB | `nuvio_tmdb_settings` | 11 module toggles: `tmdb_use_trailers`, `tmdb_use_artwork`, `tmdb_use_basic_info`, `tmdb_use_details`, `tmdb_use_credits`, `tmdb_use_productions`, `tmdb_use_networks`, `tmdb_use_episodes`, `tmdb_use_season_posters`, `tmdb_use_more_like_this`, `tmdb_use_collections` | Boolean ×11 | `true` / `false` | All `true` | Profile | Yes |
| **MDBList** | `nuvio_mdblist_settings` | `mdblist_enabled` | Boolean | `true` / `false` | `false` | Profile | Yes |
| MDBList | `nuvio_mdblist_settings` | `mdblist_api_key` | String | Personal API key override | `""` | Profile | **Stripped** |
| MDBList | `nuvio_mdblist_settings` | `mdblist_show_on_hero` | Boolean | `true` / `false` | `false` | Profile | Yes |
| MDBList | `nuvio_mdblist_settings` | 8 toggles: `mdblist_use_imdb`, `mdblist_use_tmdb`, `mdblist_use_tomatoes`, `mdblist_use_metacritic`, `mdblist_use_trakt`, `mdblist_use_letterboxd`, `mdblist_use_audience`, `mdblist_use_mal` | Boolean ×8 | `true` / `false` | All `true` | Profile | Yes |
| MDBList | `nuvio_mdblist_settings` | `mdblist_rating_order` | String | Reorderable CSV of 8 provider IDs | `PROVIDER_PRIORITY_ORDER` | Profile | Yes |
| **Debrid** | `nuvio_debrid_settings` | `debrid_enabled` | Boolean | `true` / `false` | `false` | Profile | Yes |
| Debrid | `nuvio_debrid_settings` | `debrid_cloud_library_enabled` | Boolean | `true` / `false` | `true` | Profile | Yes |
| Debrid | `nuvio_debrid_settings` | `debrid_preferred_resolver_provider_id` | String | `torbox`, `premiumize`, `realdebrid` | `""` | Profile | Yes |
| Debrid | `nuvio_debrid_settings` | `debrid_torbox_api_key`, `debrid_premiumize_api_key`, `debrid_real_debrid_api_key` *(+ pending device auth)* | String | API key or OAuth device token | `""` | Profile | **Stripped** |
| Debrid | `nuvio_debrid_settings` | `debrid_instant_playback_preparation_limit` | Int | `0..5` (default when turned on: `2`) | `0` | Profile | Yes |
| Debrid | `nuvio_debrid_settings` | `debrid_stream_max_results`, `debrid_stream_sort_mode` (`DEFAULT`/`QUALITY_DESC`/`SIZE_DESC`/`SIZE_ASC`), `debrid_stream_minimum_quality` (`ANY`/`P720`/`P1080`/`P2160`), `debrid_stream_dolby_vision_filter`, `debrid_stream_hdr_filter` (`ANY`/`EXCLUDE`/`ONLY`), `debrid_stream_codec_filter` (`ANY`/`H264`/`HEVC`/`AV1`) | Mixed | Filter/sort settings | `0`/`DEFAULT`/`ANY` | Profile | Yes |
| Debrid | `nuvio_debrid_settings` | `debrid_stream_preferences` | JSON | `maxResults`, `maxPerResolution`, `maxPerQuality`, `sizeMinGb`, `sizeMaxGb`, preferred/required/excluded lists for resolution, quality, visual tag, audio tag, audio channels, encodes, languages, release groups, `sortCriteria` | Default orders | Profile | Yes |
| Debrid | `nuvio_debrid_settings` | `debrid_stream_name_template`, `debrid_stream_description_template`, `debrid_format_server_results` | Str/Str/Bool | Stream formatter templates | `DebridStreamFormatterDefaults.*`, `false` | Profile | Yes |
| **Usenet Sources** | `nuvio_usenet_sources` | `profile_$id` (`UsenetSourceConfiguration` JSON) | JSON | `enabled` (`false`), `firstUseAccepted` (`false`), `providers[]` (`port=563`, `tls=true`, `connections=20`, `priority=1..5`), `indexers[]` (`apiPath="/api"`, `priority=1..5`, `fetchResultsLimit`), `sort` (`QUALITY`/`LARGEST`/`SMALLEST`/`NEWEST`/`INDEXER`), `ranking` (`preset`, `preferredLanguage`, `custom` `StreamRankingProfile`), `minResolution` (`0,480,720,1080,2160`), `maxSizeGb` (`0,2,5,10,20,40,80`), `maxAgeDays` (`0,30,90,365,1000,3000`), `maxResults` (`0,25,50,100,200,500`; def `50`), `indexerResultsLimit` (`0,100,200,500,1000`; def `200`), `excludeLowQuality` (`true`), `excludeFullDisc` (`false`), `indexerFallback` (`false`), `hideDuplicates` (`false`), `showReleaseNames` (`true`), `useStreamFormatter` (`false`), `availableFirst` (`false`), `progressiveResults` (`false`), `addonsAbove` | See left | Profile | **No** (explicitly device-local, contains NNTP creds!) |
| **Usenet Engine** | `nuvio_usenet_performance` | `configuration` (`UsenetConfiguration` JSON) | JSON | `profile` (`low-memory`/`balanced`/`throughput`; def `balanced`), `readAhead` (`0..512`, UI `0,2,4,8,16,24,32,48,64,96,128,256,512`; def `0`), `maxConnections` (`0..4096`, UI `0,10,20,30,50,100`; def `0`), `prewarmOnLaunch` (`false`), `fastMkvStartup` (`true`), `fastNzbFetch` (`true`), `prefetchResults` (`false`), `cacheNzb` (`true`), `allowPrivateNetwork` (`false`), `holeFilling` (`false`), `maxMissingArticles` (`1..50`; def `5`), `maxConsecutiveMissing` (`1..min(10,maxMissing)`; def `2`), `searchUserAgent` (`""`, max 256 ASCII), `downloadUserAgent` (`""`), `fallbackEnabled` (`false`), `fallbackMaxAttempts` (`1..50`; def `5`) | See left | Global | **No** |
| **Usenet State** | `nuvio_usenet_indexer_state`, `nuvio_usenet_unplayable_releases`, `nuvio_usenet_source_stats` | `indexers`, `releases`, `stats` + stats filter prefs (`LAST_7_DAYS`/`LAST_30_DAYS`/`ALL_TIME`, `ALL`/`MOVIES`/`SHOWS`) | JSON | Local diagnostics & stats only (no release names/creds) | Empty | Global | **No** |
| **Tracking** | `nuvio_trakt_settings` | `StoredTraktSettings` JSON: `watchProgressSource` (`TRAKT`/`SIMKL`/`NUVIO_SYNC`/`MDBLIST`; def `TRAKT`), `continueWatchingDaysCap` (`14,30,60,90,180,365,0=all`; def `60`), `librarySourceMode` (`LOCAL`/`TRAKT`/`SIMKL`/`MDBLIST`; def `TRAKT`), `moreLikeThisSource` (`TRAKT`/`TMDB`/`SIMKL`; def `TRAKT`), `simklAnimeIdPreference` (`IMDB`/`MAL`/`KITSU`/`TVDB`; def `IMDB`), `simklRewatchMode` (`OFF`/`SEMI_AUTOMATIC`/`AUTOMATIC`; def `OFF`, Pro/VIP validated), `simklWatchedThresholdPercent` (`80..100`; def `80`), `mdbListWatchedThresholdPercent` (`80..100`; def `80`), `ratingSource` (`null`/`TRAKT`/`SIMKL`/`MDBLIST`; def `null`) | JSON | See left | See left | Profile | Yes (`trakt_settings_payload`) |
| **Trakt Comments** | `nuvio_trakt_comments` | `trakt_comments_enabled` | Boolean | `true` / `false` | `false` | Profile | Yes (`trakt_comments_settings`) |

#### G. System — Advanced, Notifications, Updater, Account

| UI Page | Store | Key | Type | Valid Options / Range | Default | Scope | Cloud Sync |
|---|---|---|---|---|---|---|---|
| Advanced *(Windows tray)* | `nuvio_desktop_tray_settings` | `close_to_tray` | Boolean | `true` / `false` *(Windows + `SystemTray.isSupported()` only)* | `false` | Global | **No** (Desktop-only) |
| Advanced *(Startup)* | `nuvio_profiles` | `rememberLastProfileEnabled` | Boolean | `true` / `false` | `false` | Global | No |
| Advanced *(Windows GPU)* | `nuvio_desktop_renderer` | `open_gl_enabled` | Boolean | `true` (`skiko.renderApi=OPENGL`) / `false` (default Direct3D). Disabled if `SKIKO_RENDER_API` or `skiko.renderApi` env/prop set. Windows non-ARM64 only. | `false` | Global | **No** (Desktop-only) |
| Advanced *(Diagnostics)* | `nuvio_sentry_settings` | `enabled` | Boolean | `true` / `false` (gated on `SentryConfig.DESKTOP_DSN.isNotBlank()`) | **`true`** | Global | **No** (Desktop-only) |
| Advanced *(Discord)* | `nuvio_discord_rich_presence` | `enabled` | Boolean | `true` / `false` | **`false`** | Global | **No** (Desktop-only) |
| Advanced *(Controller)* | `nuvio_controller_input` | `enabled` | Boolean | `true` / `false` | `true` | Global | **No** (Desktop-only) |
| Advanced *(Controller)* | `nuvio_controller_sound` | `enabled` | Boolean | `true` / `false` | See `ControllerSoundSettings` | Global | **No** (Desktop-only) |
| Advanced *(Cache)* | Action | *Clear Continue Watching Cache* | Action | Calls `ContinueWatchingEnrichmentCache.clearAll`, `CalendarRepository.expireAll`, `WatchProgressRepository.clearLocalAndForceSnapshotRefreshFromServer` | N/A | Profile | N/A |
| Notifications *(hidden desktop)* | `nuvio_episode_release_notifications` | `episode_release_alerts_enabled` | Boolean | `true` / `false` | `false` | Profile | Yes (`notifications_settings`) |
| Updater *(About)* | `nuvio_updater` | `ignored_release_tag` | String? | GitHub tag name | `null` | Global | **No** |
| Updater *(About)* | `nuvio_updater` | `update_channel` | String | `stable`, `beta`, `all` *(desktop forces `all` — `hasSingleUpdateChannel = true`)* | `all` (desktop) | Global | **No** |
| Server Config | `server_configuration` | `custom_enabled`, `backend_url`, `publishable_key`, `email_password_auth`, `tv_login`, `watch_party`, `discovery_url` | Mixed | Custom Supabase backend | Official | Global | **No** |

*(Additional non-settings desktop stores present: `nuvio_auth`, `nuvio_sync_client_identity`, `nuvio_avatars`, `nuvio_profile_pin_cache`, `nuvio_calendar`, `nuvio_discover_selection`, `nuvio_downloads`, `nuvio_download_subtitles`, `nuvio_library`, `nuvio_library_display_settings`, `nuvio_mdblist_auth`, `nuvio_mdblist_sync`, `nuvio_member_access`, `nuvio_player_track_preferences`, `nuvio_resume_prompt`, `nuvio_season_view_mode`, `nuvio_simkl_*`, `nuvio_stream_link_cache`, `nuvio_trakt_auth`, `nuvio_trakt_library`, `nuvio_trakt_sync`, `nuvio_trakt_episode_mappings`, `nuvio_watched`, `nuvio_watch_progress`, `nuvio_continue_watching_enrichment`.)*

---

### 1.5 Complete Listing of All 110 Settings Source Files

- **`commonMain/.../features/settings/` (98 files):**
  `AboutSettingsPage.kt`, `AccountSettingsPage.kt`, `AddonsSettingsPage.kt`, `AdvancedSettingsPage.kt`, `AppBrandWordmark.kt`, `AppearanceSettingsPage.kt`, `AppearanceThemePicker.kt`, `AppIconOption.kt`, `AppIconPicker.kt`, `AppIconPlatform.kt`, `AppIconRepository.kt`, `AppIconResources.kt`, `AppLanguage.kt`, `AudioSyncPlaybackSettings.kt`, `AutoSkipSegmentSelectionDialog.kt`, `AutoSyncPlaybackSettings.kt`, `ContentDiscoverySettingsPage.kt`, `ContinueWatchingSettingsPage.kt`, `CustomThemeEditor.kt`, `CustomThemePreview.kt`, `DebridSettingsPage.kt`, `DesktopNavigationLayout.kt`, `DesktopRendererSettings.kt`, `DesktopTraySettings.kt`, `DiscordRichPresenceRepository.kt`, `DiscordRichPresenceStorage.kt`, `HomescreenSettingsPage.kt`, `HoverPreviewSettingsPage.kt`, `IntegrationLogoPainter.kt`, `IntegrationsSettingsPage.kt`, `LayoutSettingsPage.kt`, `LicensesAttributionsPage.kt`, `MdbListLibraryListsPicker.kt`, `MdbListProviderCard.kt`, `MdbListSettingsPage.kt`, `MediaServerSettingsPage.kt`, `MediaServersSettingsPage.kt`, `MemberBrandWordmark.kt`, `MetaScreenSettingsPage.kt`, `NavBarStyle.kt`, `NavigationBarPreview.kt`, `NavigationBarSettingsSheet.kt`, `NotificationsSettingsPage.kt`, `PlaybackAudioSettings.kt`, `PlaybackBufferSettings.kt`, `PlaybackInterfaceSettings.kt`, `PlaybackP2pSettings.kt`, `PlaybackPlayerSettings.kt`, `PlaybackSettingsComponents.kt`, `PlaybackSettingsDialogs.kt`, `PlaybackSettingsModel.kt`, `PlaybackSettingsPage.kt`, `PlaybackSkipSettings.kt`, `PlaybackStreamDialogs.kt`, `PlaybackStreamSettings.kt`, `PlaybackSubtitleSettings.kt`, `PlaybackUpNextSettings.kt`, `PlaybackVideoSettings.kt`, `PlexSignInFlow.kt`, `PlexSignInSheet.kt`, `PluginsSettingsPage.kt`, `PosterCustomizationSettingsPage.kt`, `RatingsSettings.kt`, `SentrySettingsRepository.kt`, `SentrySettingsStorage.kt`, `ServerSignInParts.kt`, `ServerSignInSheet.kt`, `SettingsAttribution.kt`, `SettingsComponents.kt`, `SettingsFullScreenPages.kt`, `SettingsModels.kt`, `SettingsReorder.kt`, `SettingsRootPage.kt`, `SettingsScreen.kt`, `SettingsSearch.kt`, `SettingsSecretTextField.kt`, `SiloSignInFlow.kt`, `SiloSignInSheet.kt`, `SimklRewatchUpgradeDialog.kt`, `SimklSyncInfoDialog.kt`, `StreamsSettingsPage.kt`, `SubtitleAppearanceSettings.kt`, `SupporterMembershipCard.kt`, `SupportersContributorsPage.kt`, `ThemeColorPicker.kt`, `ThemeSettingsRepository.kt`, `ThemeSettingsStorage.kt`, `TmdbSettingsPage.kt`, `TrackingAdaptivePicker.kt`, `TrackingProviderCards.kt`, `TrackingSettingsPage.kt`, `UpdateChannelSettings.kt`, `UsenetDiagnosticsPage.kt`, `UsenetProviderTuneDialog.kt`, `UsenetSettingsPage.kt`, `UsenetSortingPage.kt`, `UsenetSourceSheets.kt`, `UsenetStatsPage.kt`.
- **`fullCommonMain/.../features/settings/` (1 file):** `PluginsSettingsPage.kt` (expect/actual bridge delegating to `PluginsSettingsPageContent`).
- **`desktopMain/.../features/settings/` (11 files):**
  - `AppIconPlatform.desktop.kt` — stores selected icon; calls `WindowsAppShortcutIconUpdater` or `MacAppIconUpdater`, then restarts app after `900 ms` delay (`exitProcess(0)`).
  - `DesktopRendererSettings.desktop.kt` — Windows non-ARM64 `skiko.renderApi=OPENGL` setter invoked before Compose starts in `Main.kt:83`.
  - `DesktopTraySettings.desktop.kt` — Windows-only `close_to_tray` toggle backed by `java.awt.SystemTray.isSupported()`.
  - `DiscordRichPresenceStorage.desktop.kt` — `isSupported = true`, store `nuvio_discord_rich_presence`.
  - `IntegrationLogoPainter.desktop.kt` — maps `Tmdb`, `Trakt`, `Simkl`, `MdbList`, `IntroDb` logos.
  - `MacAppIconUpdater.kt` — copies `icons/app-icon-<key>-transparent.icns` into `Contents/Resources/nuvio-app-icon.icns` and relaunches via `open <App.app>`.
  - `PluginsSettingsPage.desktop.kt` — renders `PluginsSettingsPageContent`.
  - `SentrySettingsStorage.desktop.kt` — `crashReportsSupported = SentryConfig.DESKTOP_DSN.isNotBlank()`, `usesDesktopCopy = true`.
  - `ThemeSettingsStorage.desktop.kt` — persistence + `Locale.setDefault(...)` + sync export/import (omits `selected_app_language`).
  - `WindowIcons.kt` — parses Windows `.ico` directory header directly into `List<BufferedImage>` cached in `ConcurrentHashMap`; PNG on macOS/Linux.
  - `WindowsAppShortcutIconUpdater.kt` — writes `.ico` to `%LOCALAPPDATA%\Nuvio\icons\...`, refreshes legacy PNG-wrapped `.ico` (22-byte header check), updates `.lnk` files via PowerShell `WScript.Shell` COM (`Desktop`, `Programs`, `TaskBar` pinned, `CommonDesktopDirectory`, `CommonPrograms`), elevating via `Start-Process powershell.exe -Verb RunAs` for common folders.

---

## 2. Discord Rich Presence (`desktopMain/.../features/discordrpc/`)

Files: `DiscordActivity.kt`, `DiscordIpcClient.kt`, `DiscordPresenceManager.kt`.

### 2.1 Configuration & App ID
- Generated at build time into `com.nuvio.app.features.discordrpc.DiscordConfig.CLIENT_ID` (`composeApp/build.gradle.kts:143-152`).
- Property: `NUVIO_DISCORD_CLIENT_ID` in `local.properties`.
- **Hardcoded default App ID:** `"1538974392376369212"`.
- Flatpak sandbox grants `--filesystem=xdg-run/discord-ipc-0` and `--filesystem=xdg-run/app/com.discordapp.Discord:create` (`scripts/linux/nuvio-flatpak.yml:40-41`).

### 2.2 IPC Protocol & Transport (`DiscordIpcClient.kt`)
- **Pure stdlib transport (zero Discord SDK dependency):**
  - **Windows:** `RandomAccessFile("\\\\.\\pipe\\discord-ipc-$i", "rw")` for `i in 0..9`.
  - **macOS/Linux:** JDK `SocketChannel.open(StandardProtocolFamily.UNIX)` connecting to `$dir/discord-ipc-$i` (`i in 0..9`) across candidate dirs in order: `$XDG_RUNTIME_DIR`, `$TMPDIR`, `/tmp`, `/var/run`.
- **Wire framing:** 8-byte little-endian header `[opcode: i32][length: i32]` + UTF-8 JSON payload. Rejects frames with `length` outside `0..1_048_576`.
  - `OpcodeHandshake = 0`: sends `{"v":1,"client_id":"<CLIENT_ID>"}`; expects `opcode == 1` and `evt == "READY"`.
  - `OpcodeFrame = 1`: sends `SET_ACTIVITY` command with `explicitNulls = true`:
    ```json
    {"cmd":"SET_ACTIVITY","nonce":"<UUID>","args":{"pid":<pid>,"activity":{...}}}
    ```
  - Checks `response.cmd == "SET_ACTIVITY"` and `response.nonce == command.nonce`. If `evt == "ERROR"`, logs `data.message` and returns `SetActivityResult.Rejected`.

### 2.3 Activity States, Formatting, Artwork & Timestamps (`DiscordPresenceManager.kt`)
- **Always uses `type = 3` (`Watching`)** so Discord displays *"Watching …"* instead of *"Playing …"*.
- **Text sanitization (`toDiscordActivityText`):** trims, truncates to `128` chars on code-point boundary (avoids splitting UTF-16 high surrogates) with trailing `"…"`, then right-pads to minimum length `2` (`padEnd(2)`).
- **Artwork URL (`toDiscordActivityImage`):** only accepts `http://` or `https://` URLs with length `<= 300`; sets `assets.large_image = posterUrl`, `assets.large_text = displayTitle`. No `small_image` or `small_text`.
- **Buttons:** **NONE** (`DiscordActivity` has no `buttons` field).
- **Activity mapping by `PresenceSnapshot`:**

| App State | `type` | `name` | `details` | `state` | `timestamps` | `assets` |
|---|---|---|---|---|---|---|
| Idle / `null` | `3` | `null` | `"Browsing Nuvio"` | `null` | `null` | `null` |
| `Tab` | `3` | `null` | `"Browsing ${tab.name}"` | `null` | `null` | `null` |
| `Details` | `3` | `null` | `"Viewing $title"` (clamped) | `null` | `null` | `null` |
| `Player` (playing) | `3` | `displayTitle` | `displayTitle` | Formatted episode label (`S01, E04: Title` or `S01, E04` parsed via `S(\d+)E(\d+)(?:\s*-\s*(.*))?`) | `start = (nowMs - posMs) / 1000`, `end = start + durationMs / 1000` (if `durationMs > 0`) | `large_image = posterUrl`, `large_text = displayTitle` |
| `Player` (paused) | `3` | `displayTitle` | `displayTitle` | Truncated to `128 - 9` + `" • Paused"`, or `"Paused"` if empty | `null` (hides progress bar) | same as playing |

- **Rejection fallback:** if Discord returns `evt=ERROR` (`Rejected`), retries **once** with `name = null, assets = null` (plain text fields only) and caches it so identical payloads aren't spammed.
- **Deduplication & reconnect:** publishes only when `activity != last`. On disconnect, sleeps `ReconnectDelayMs = 15_000 ms` and retries indefinitely while enabled.
- **Shutdown / Disable:** sends `SET_ACTIVITY` with `activity = null`, waits `300 ms`, closes socket/pipe.
- **Privacy & toggle:** default **`false` (opt-in)**, persisted locally in `nuvio_discord_rich_presence.properties` (`enabled`), never synced to cloud.

---

## 3. OS Media Controls & Desktop Integrations

### 3.1 Integration Matrix Across OSes

| Integration | Linux | macOS | Windows |
|---|---|---|---|
| **OS Media Session** | D-Bus **MPRIS2** (`LinuxMprisPlayer.kt`) | **`MPNowPlayingInfoCenter` + `MPRemoteCommandCenter`** (`player_bridge.mm`) | **NONE** (verified: 0 hits for `SystemMediaTransportControls` / WinRT anywhere in repo) |
| **Hardware Media Keys** | Via MPRIS2 (`Play`/`Pause`/`PlayPause`/`Stop` only) | `MPRemoteCommandCenter` (`togglePlayPause`, `play`, `pause`, `nextTrack`→+10s, `previousTrack`→-10s) + local `NSSystemDefined` (`NX_SUBTYPE_AUX_CONTROL_BUTTONS`) fallback monitor | **NONE** |
| **Sleep / Idle Inhibition** | Dual D-Bus (`org.freedesktop.ScreenSaver` + `org.gnome.SessionManager` flags `4\|8`) **plus** `systemd-inhibit --what=idle:sleep --mode=block cat` subprocess | `/usr/bin/caffeinate -d -i -w <pid>` subprocess | Dedicated thread calling `SetThreadExecutionState(ES_CONTINUOUS \| ES_DISPLAY_REQUIRED \| ES_SYSTEM_REQUIRED)`; resets to `ES_CONTINUOUS` on release |
| **System Tray** | Disabled (`DesktopTraySettings.isSupported = false`) | Disabled | `java.awt.SystemTray` / `TrayIcon` (`DesktopSystemTrayIcon.kt`); menu: `Open`, separator, `Quit`; opt-in `close_to_tray` |
| **Menu Bar / Dock** | In-window title bar | `MacosAppMenuBar` (`File → Close` `Cmd+W`, `Window → Minimize` `Cmd+M`) + `apple.laf.useScreenMenuBar=true` + dark aqua + `apple.awt.fullWindowContent` / `transparentTitleBar` / `windowTitleVisible=false` | In-window title bar + DWM dark chrome (`caption/border #0D0D0D`, `text #F5F7F8`) via `NativePlayerBridge.applyWindowChrome` |
| **Taskbar / Shortcuts** | `.desktop` entry + `StartupWMClass=com-nuvio-app-MainKt` + `x-scheme-handler/nuvio;x-scheme-handler/stremio` | `Info.plist` `CFBundleURLSchemes`: `nuvio`, `stremio`; bundle `.icns` overwrite + relaunch | MSI shortcuts + PowerShell `WScript.Shell` COM `.lnk` icon updater (UAC elevation for `Common*`) |
| **Custom URI Handling** | `java.awt.Desktop.setOpenURIHandler` + CLI `args` (`nuvio://`, `stremio://`) | Same | Same |
| **Native File Dialogs** | `java.awt.FileDialog` (`LOAD`) — custom external player & `.ttf`/`.otf` subtitle font import | Same (`apple.awt.use-file-dialog-packages=true`, initial dir `/Applications`) | Same (`.exe` filter for custom player) |
| **Clipboard** | Compose `LocalClipboardManager` (device auth codes, Usenet sorting JSON import/export) | Same | Same |
| **Proxy / TLS Settings** | **NONE** (no user proxy/TLS config, no `ProxySelector` override, no custom `TrustManager` in `desktopMain`; uses `HttpClient(CIO)` timeouts 30s/15s/30s + `OkHttp` + `DesktopIPv4FirstDns` sorting IPv4 before IPv6) | Same | Same |
| **Debug Log Viewer / Export** | **NONE** in desktop app (`scripts/debug_logs.sh` is Android `adb logcat` only). Only `UsenetDiagnosticsPage` (last startup timings) and `UsenetStatsPage` (per-source counters) exist in UI. | Same | Same |
| **Window / Input Tweaks** | Early `initGtkEarly()` + `-Djdk.gtk.version=0`; `sun.java2d.uiScale` auto-DPI fix before AWT; extended mouse buttons | Titlebar double-click maximize; `NSAppearanceNameDarkAqua` | Touch scroll hook; emulated native fullscreen (`DesktopAppFullscreenController`); OpenGL Skiko fallback |

### 3.2 Linux MPRIS2 Details (`composeApp/src/desktopMain/kotlin/com/nuvio/app/features/player/LinuxMprisPlayer.kt`)
- Library: `com.github.hypfvieh:dbus-java-core:5.2.2` + `dbus-java-transport-native-unixsocket:5.2.2`.
- Bus name: `org.mpris.MediaPlayer2.nuvio` (fallback `org.mpris.MediaPlayer2.nuvio.instance<pid>`).
- Object path: `/org/mpris/MediaPlayer2`; track ID: `/com/nuvio/app/CurrentTrack`.
- Root properties: `Identity="Nuvio"`, `DesktopEntry="nuvio"`, `CanQuit=false`, `CanRaise=false`, `HasTrackList=false`, empty URI/MIME lists.
- Player properties: `PlaybackStatus` (`"Playing"`/`"Paused"`), `Metadata` (`mpris:trackid`, `xesam:title`, `xesam:album`←episode label, `mpris:artUrl`←poster URL), `CanPlay=true`, `CanPause=true`, `CanControl=true`, `CanGoNext=false`, `CanGoPrevious=false`, `CanSeek=false`.
- **Gaps / stubbed behavior in `0.1.45-beta`:** `Position` always returns `0L`, `Volume` always returns `1.0`, `Rate`/`MinimumRate`/`MaximumRate` return `1.0`, `raise()`, `quit()`, `next()`, `previous()`, `seek()`, `setPosition()`, and `openUri()` are all no-ops (`Unit`). Playback state polled every `250 ms` (`PlayerEngine.desktop.kt:348`).

### 3.3 Linux Idle Inhibition Details (`LinuxKeepAwakeController.kt` + `LinuxScreenSaverInhibitor.kt`)
- Acquires **both** session D-Bus interfaces concurrently (3 s call timeout each, unshared connection):
  1. `org.freedesktop.ScreenSaver` (`/org/freedesktop/ScreenSaver`) → `Inhibit("Nuvio", "Media playback")` / `UnInhibit(cookie)`
  2. `org.gnome.SessionManager` (`/org/gnome/SessionManager`) → `Inhibit("Nuvio", 0u, "Media playback", 4u | 8u)` (SUSPEND | IDLE) / `Uninhibit(cookie)`
- Additionally spawns `systemd-inhibit --what=idle:sleep --who=Nuvio --why=Media playback --mode=block cat` and closes stdin on release so EOF terminates it cleanly even if JVM crashes.

### 3.4 macOS Now Playing Details (`composeApp/src/desktopMain/native/macos/player_bridge.mm:3056-3298`)
- `MPNowPlayingInfoCenter`: publishes `MPNowPlayingInfoPropertyMediaType=Video`, `Title`, `Artist` (subtitle/episode), `PlaybackDuration`, `ElapsedPlaybackTime`, `PlaybackRate` (`0.0` paused / `speed` playing), `Artwork` (fetched via `NSURLSession` asynchronously).
- Throttles updates unless state, duration (`>0.5s`), speed (`>0.01`), title, dirty flag, or seek drift (`>3.0s`) changed.
- `MPRemoteCommandCenter`: enables `togglePlayPauseCommand`, `playCommand`, `pauseCommand`, `nextTrackCommand` (mapped to `keyboardSeekForward`, **10 s seek**), `previousTrackCommand` (mapped to `keyboardSeekBack`, **10 s seek**).
- Local `NSEvent` monitor catches `NSEventTypeSystemDefined` (`NX_SUBTYPE_AUX_CONTROL_BUTTONS`) for `NX_KEYTYPE_PLAY`, `NEXT`/`FAST`, `PREVIOUS`/`REWIND` only when `NSApp.isActive` and `_remoteCommandsActive == NO`.

---

## 4. Auto-Updater Architecture & Windows MSI Upgrade Guard

Files: `commonMain/.../features/updater/` (8 files) + `desktopMain/.../updater/` (`AppUpdaterPlatform.desktop.kt`, `UpdateFiles.kt`) + `desktopMain/native/windows/installer/` (`prepare-msi.ps1`, `upgrade.cpp`, `test-upgrade.ps1`).

### 4.1 Release Feed, Channels & Asset Selection
- **Feed URL:** GitHub REST API `https://api.github.com/repos/NuvioMedia/NuvioDesktop/{path}` (`User-Agent: NuvioDesktop`, `Accept: application/vnd.github+json`).
  - `STABLE`: `releases/latest`
  - `BETA`: `releases?per_page=100`
  - `ALL_RELEASES`: `releases?per_page=20` *(takes first non-draft release)*
- **Desktop channel lock:** `AppUpdaterPlatform.hasSingleUpdateChannel = true` forces `UpdateChannel.ALL_RELEASES` on desktop (channel selector row is hidden in About settings).
- **Version comparison (`VersionUtils.kt`):**
  - `ALL_RELEASES` uses `isRemoteNewerLegacy` (strips leading `v`/`V`, splits on `.`, `-`, `_`, parses leading ints per token; falls back to `remote != local` if unparseable).
  - `STABLE`/`BETA` use strict semver (`SemanticVersion`).
- **Asset selection (`DesktopUpdaterOs.assetSelector`):**
  - **Windows:** `.msi`, `.exe`; prefers arch (`x64`/`x86_64`/`amd64` or `arm64`/`aarch64` or `x86`) + `windows`/`win`.
  - **macOS:** `.dmg`, `.pkg`; prefers arch + `macos`/`mac`/`darwin`. *(NO Sparkle framework!)*
  - **Linux:** resolved once by `detectLinuxInstallMethod()` (checked in order):
    1. `$APPIMAGE` env var exists → `APP_IMAGE` → `.AppImage`
    2. `$FLATPAK_ID` set or `/.flatpak-info` exists → `FLATPAK` → **`isSupported = false`** (auto-updater disabled inside Flatpak sandbox)
    3. `rpm -qf <jpackage.app-path>` exits 0 (3 s timeout) → `RPM` → `.rpm`
    4. `dpkg -S <jpackage.app-path>` exits 0 (3 s timeout) → `DEB` → `.deb`
    5. Fallback `UNKNOWN` → `.deb`, `.AppImage` *(note: ignores raw `java` process command to avoid blaming distro JDK package)*.
- **UI flow (`AppUpdaterBanner.kt`):** auto-checks once on launch (disabled in debug builds), skips `ignored_release_tag`, shows collapsible top banner with progress fill, release notes modal (`Info`), `Update` / `Install` / `Retry` / `Close`.

### 4.2 Download Safety & Verification (Gap Alert!)
- Downloads via `java.net.http.HttpClient` (60 s connect timeout, `Redirect.NORMAL`) to `<rootDir>/updates/Nuvio-update-*.part` (`NOFOLLOW_LINKS`, symlink check on `rootDir` and `updates/`).
- Sanitizes filename via `[^a-zA-Z0-9._-]` → `_`, rejects `.` / `..`.
- Validates `downloadedBytes == Content-Length` when header present.
- Cleans prior `Nuvio-*` installers matching current extensions or leftover `.part` files via `clearOldUpdates()`.
- **NO signature or SHA-256 checksum verification in client updater!** Even though CI publishes `SHA256SUMS.txt` on every GitHub Release (`desktop-release.yml:1058-1079`), `AppUpdaterPlatform.desktop.kt` never downloads or verifies it, nor checks Authenticode/codesign/GPG.

### 4.3 In-Place Upgrade Mechanism & Exit
After downloading, `installDownloadedUpdate()` spawns the OS command and calls `exitProcess(0)` after a `500 ms` daemon thread sleep:
- **Windows:** `msiexec /i <file.msi>` (or direct exec if `.exe`).
- **macOS:** `open <file.dmg|.pkg>` (manual drag-to-Applications; **no** Sparkle, **no** silent swap).
- **Linux DEB / RPM / Unknown:** `xdg-open <file>`.
- **Linux AppImage:** spawns `sh -c` helper (`appImageReplaceScript`):
  ```sh
  i=0; while [ $i -lt 100 ] && kill -0 <pid> 2>/dev/null; do sleep 0.1; i=$((i+1)); done;
  if cp -f -- '<downloaded>' '<target>'; then chmod +x -- '<target>'; rm -f -- '<downloaded>'; exec '<target>';
  else xdg-open '<downloaded>'; fi
  ```
  *(Waits up to 10 s for app exit; uses `cp -f` not atomic rename; if non-writable path, falls back to `xdg-open`. Note: `.AppImage.zsync` is generated in CI and embedded via `appimagetool -u` in `publish` mode for external tools like AppImageLauncher/AppImageUpdate, **not** consumed by Nuvio's built-in updater.)*

### 4.4 Windows MSI Post-Processing & Legacy Recursive-Delete Fix
`composeApp/src/desktopMain/native/windows/installer/`:
- **Root bug fixed:** older `jpackage` MSIs (`1.1.1`..`1.1.44`) registered `WixRemoveFoldersEx` with registry value `RM_RF48431AECBD69377EA800D62616352F20` under `HKLM\SOFTWARE\Nuvio Media\Nuvio\<version>`. If a user installed into a shared directory (e.g. `C:\Software` or Steam folder), upgrading wiped unrelated files and followed junctions!
- **`prepare-msi.ps1`** mutates the generated MSI database via `WindowsInstaller.Installer` COM API:
  1. Asserts expected `UpgradeCode` (`{395990EE-9B8A-3548-922C-E7A23A495B8D}`), `WixRemoveFolderEx` property, `WixCA`, and sequence numbers (`InstallInitialize=1500`, `ProcessComponents=1600`).
  2. Strips `WixRemoveFoldersEx` action, `WixCA` binary, `WixRemoveFolderEx` table, `AppSearch`/`RegLocator`/`Registry`/`FeatureComponents`/`Component` rows.
  3. Embeds native DLL `upgrade.dll` as `Binary` stream `UpgradeGuard`.
  4. Inserts deferred/elevated `DisableLegacyCleanup` (`Type=3073`, `Seq=1510`, `NOT Installed`), `InstallExecute` (`Seq=1520`), moves `RemoveExistingProducts` to `Seq=1530` (runs *after* cleanup value deletion).
  5. Inserts `RejectSharedFolder` (`Type=19` abort, `Seq=1390`, condition `NOT Installed AND NOT (INSTALLDIR ~>> "\Nuvio\")`) requiring a dedicated `\Nuvio\` folder.
  6. Post-condition asserts zero `RemoveFoldersEx`, zero `RM_RF*` registry entries, zero non-null `RemoveFile.FileName`.
- **`upgrade.cpp`** (compiled `/MT /O2 /W4 /WX /std:c++17` linking `Msi.lib Advapi32.lib`): enumerates every version subkey under `HKLM\SOFTWARE\Nuvio Media\Nuvio` (`KEY_WOW64_64KEY`), deletes `RM_RF48431AECBD69377EA800D62616352F20`, re-queries to verify `ERROR_FILE_NOT_FOUND`. On any failure, displays error modal and returns `ERROR_INSTALL_FAILURE` (exit `1603`) — **blocking upgrade before `RemoveExistingProducts` can touch disk**.
- **`test-upgrade.ps1`** (CI-only, requires clean GitHub-hosted runner): builds dummy legacy `1.1.1` and `1.1.44` MSIs, verifies shared-folder rejection (`1603`), ACL-denied registry block (`1603` + guard message), locked-file + junction preservation during upgrade, and clean uninstall preserving unrelated files.

---

## 5. Diagnostics & Sentry Setup

Files: `desktopSentry/build.gradle.kts`, `composeApp/src/desktopMain/kotlin/com/nuvio/app/core/diagnostics/{DesktopSentryMetadata,SentryEventSanitizer,SentryInitializer}.kt`, `composeApp/src/commonMain/kotlin/com/nuvio/app/core/build/{AppFeaturePolicy,AppUserAgent,AppVersionPolicy}.kt`, `composeApp/src/desktopMain/kotlin/com/nuvio/app/core/build/{AppFeaturePolicy,AppVersionPolicy}.desktop.kt`.

- **SDK:** `io.sentry:sentry:8.52.0` (JVM); Gradle plugin `io.sentry.jvm.gradle:6.18.0` (`desktopSentry/build.gradle.kts`).
- **Build-time source context (`desktopSentry/build.gradle.kts`):** `org="nuviomedia"`, `projectName="nuvio-desktop"`, `includeSourceContext=true`, `autoUploadSourceContext=(SENTRY_AUTH_TOKEN != null)`, `includeDependenciesReport=false`, `telemetry=false`, `autoInstallation.enabled=false`. Uploads via `:desktopSentry:sentryUploadSourceBundleJava` in CI. Generated resources added to `desktopMain.resources`.
- **DSN & Environment:** generated into `SentryConfig.kt` (`SENTRY_DESKTOP_DSN` from env/local.properties; `ENVIRONMENT` = `"benchmark"` / `"debug"` / `"production"` based on Gradle task names).
- **Metadata (`DesktopSentryMetadata.kt`):**
  - `release = "com.nuvio.media.desktop@$versionName+$versionCode"`
  - `dist = "$versionCode-$platform-$architecture"` (`macos|windows|linux|other`, `arm64|x86_64|x86|...`)
  - Scope tags: `app.package_name`, `app.version_name`, `app.version_code`, `desktop.platform`, `desktop.architecture`.
- **Privacy & `SentryOptions` (`SentryInitializer.kt:85-104`):**
  - Opt-out toggle in Settings → Advanced → Diagnostics (**default `true`** / enabled on first launch; confirmation dialog explains what is/isn't sent). Closing/disabling calls `Sentry.close()`.
  - `isSendDefaultPii = false`
  - `isAttachServerName = false`
  - `isEnableExternalConfiguration = false`
  - `isEnableUncaughtExceptionHandler = true`
  - `isEnableShutdownHook = true`
  - `isEnableEventSizeLimiting = true`
  - `tracesSampleRate = 0.0` (crash-only, zero performance tracing!)
  - `maxBreadcrumbs = 50` (adds 1 info breadcrumb `"Desktop application started"`, category `"app.lifecycle"`)
  - `cacheDirPath = <DesktopStorage.cacheDir>/sentry`
  - `addInAppInclude("com.nuvio.app")`
- **Event sanitizer (`SentryEventSanitizer.kt`):** zeroes `event.request = null`, `event.user = null`, `event.serverName = null`, and drops events whose message/logger/transaction/exception text contains `"Large HTTP payload"` or `"File IO on Main Thread"`.

---

## 6. Build Pipeline, Signing & Release Workflow

Sources: `composeApp/build.gradle.kts` (2,011 lines), `settings.gradle.kts`, `gradle/libs.versions.toml`, `scripts/build-macos-release-dmgs.sh`, `scripts/linux/*.sh`, `scripts/linux/nuvio-flatpak.yml`, `.github/workflows/desktop-release.yml`.

### 6.1 Toolchain & Runtime Flags (`composeApp/build.gradle.kts`)
- **Kotlin:** `2.4.10`, **Compose Multiplatform:** `1.13.0`, **Material3:** `1.13.0`, **Ktor:** `3.4.1`, **Supabase:** `3.4.1`, **Coil:** `3.6.3`, **JNA:** `5.19.1`, **dbus-java:** `5.2.2`, **quickjs-kt:** `1.0.15`, **ProGuard:** **DISABLED** (`isEnabled.set(false)`).
- **JDK:** Temurin **Java 25** (`JavaLanguageVersion.of(25)`), bytecode target `JVM_11`.
- **JVM launch args:**
  - `-Dapple.awt.application.appearance=NSAppearanceNameDarkAqua`
  - `-Djdk.gtk.version=0` (prevents AWT from loading GTK; bridge owns GTK via `initGtkEarly`)
  - 6 `--add-opens=java.desktop/...=ALL-UNNAMED` flags + `--enable-native-access=ALL-UNNAMED`
  - `-Xms256m -Xmx2g -XX:MinHeapFreeRatio=15 -XX:MaxHeapFreeRatio=50 -XX:G1PeriodicGCInterval=15000 -XX:+ExplicitGCInvokesConcurrent`
- **jpackage `modules(...)`:** `java.instrument`, `java.management`, `java.net.http`, `jdk.accessibility`, `jdk.httpserver`, `jdk.management`, `jdk.net`, `jdk.security.auth`, `jdk.unsupported` (+ transitive `java.base`, `java.desktop`, `java.xml`, etc.).
- **Build-time generated secrets/configs (`GenerateRuntimeConfigsTask`):** `SupabaseConfig.kt`, `SentryConfig.kt`, `TmdbConfig.kt`, `TraktConfig.kt`, `SimklConfig.kt`, `DiscordConfig.kt`, `MdbListConfig.kt`, `IntroDbConfig.kt`, `ImdbEpisodeRatingsConfig.kt`, `PremiumizeConfig.kt`, `AppVersionConfig.kt`, `CommunityConfig.kt`.

### 6.2 Release Artifacts (`.github/workflows/desktop-release.yml`)
Triggered manually (`workflow_dispatch`, modes: `build-only` / `dry-run` / `draft` / `publish`; targets: `all` / `windows` / `macos` / `linux`). Enforces version bump is final commit via `scripts/release-metadata.sh`.

| Artifact | Runner | Signing / Verification |
|---|---|---|
| `Nuvio-macOS-arm64-<ver>.dmg` | `macos-15` | `MACOS_NOTARIZATION_ENABLED: 'false'` in current workflow! Unsigned DMG verified with `codesign --display` expected to fail (`desktop-release.yml:301-314`). Keychain signing/notary path (`notarizeReleaseDmgWithKeychain`) exists and is wired in `build-macos-release-dmgs.sh`. |
| `Nuvio-macOS-x86_64-<ver>.dmg` | `macos-15-intel` | Same (`MACOS_NOTARIZATION_ENABLED: 'false'`). Local script uses Rosetta + x86_64 JDK. |
| `Nuvio-Windows-x64-<ver>.msi` | `windows-2022` | Unsigned MSI (`Get-AuthenticodeSignature` logged only). Runs `prepare-msi.ps1` + `upgrade.dll`, administrative extract check (`msiexec /a`), `jar tf` native check, `*-contents.txt` manifest, and `test-upgrade.ps1`. |
| `Nuvio-Linux-x86_64-<ver>.flatpak` | `ubuntu-latest` | `flatpak-builder` on `org.gnome.Platform//50` + VAAPI Intel/Nvidia extensions (`25.08`). |
| `Nuvio-Linux-x86_64-<ver>.deb` | `ubuntu-latest` | `patch-linux-deb.sh` (strips duplicate jpackage `xdg-desktop-menu` entry, injects deps, fixes `StartupWMClass` + `MimeType`, rebuilds `--root-owner-group`) + `verify-linux-deb.sh`. |
| `Nuvio-Linux-x86_64-<ver>.rpm` | `ubuntu-latest` | `patch-linux-rpm.sh` (`rpm2cpio` + `cpio` + `fakeroot rpmbuild`, injects `Requires:`, desktop entry) + `verify-linux-rpm.sh`. |
| `Nuvio-Linux-x86_64-<ver>.AppImage` + `.zsync` | `ubuntu-latest` | `appimagetool` `1.9.1` (SHA-256 pinned), `zsyncmake`. In `publish` mode embeds `gh-releases-zsync\|<owner>\|<repo>\|latest\|Nuvio-Linux-x86_64-*.AppImage.zsync`. |
| `SHA256SUMS.txt` | `ubuntu-latest` | Generated over all 8 assets and attached to GitHub Release (not consumed by client updater). |

*(All `release` artifacts enforce `NUVIO_SUPABASE_URL`, `NUVIO_SUPABASE_ANON_KEY`, `TRAKT_CLIENT_ID`, `TRAKT_CLIENT_SECRET`, `MDBLIST_CLIENT_ID` on win/mac, `SENTRY_AUTH_TOKEN`, `SENTRY_DESKTOP_DSN`.)*

---

## 7. Installer Bloat Breakdown (Why Installers Weigh 157–214 MB) & Native Dependency List

### 7.1 Measured Repo / LFS Payload Sizes vs Unmaterialized Build Inputs

> **Honest measurement boundary:** Git LFS binaries are pointers in this checkout (their exact byte sizes come from the LFS pointer `size` field). Build-time downloads (`nuvio-usenet`, `sherpa-onnx`, JDK 25 runtime, Maven JARs/Skiko) are **not** stored in the repo and have no local `composeApp/build/` output here.

| Component | Windows x64 | macOS arm64 | macOS x86_64 | Linux x64 (DEB/RPM/AppImage) | Source / Status |
|---|---:|---:|---:|---:|---|
| **`libmpv` + FFmpeg/codecs runtime** | **109.98 MB** (1 file: `libmpv-2.dll`, `115,320,296 B`) | **51.99 MB** (69 `.dylib` files, `54,517,696 B`) | **62.38 MB** (71 `.dylib` files, `65,407,504 B`) | **0 MB bundled** in DEB/RPM/AppImage (system `libmpv2`/`mpv-libs`); Flatpak builds `libmpv 0.41.0` + `libplacebo` + `libass` + `uchardet` | **Exact (LFS pointer / build script)** |
| **Top `libmpv` dylibs (macOS)** | Static single DLL | `libavcodec.61` (9.65 MB), `libshaderc_shared.1` (6.62 MB), `libmpv.2` (3.35 MB), `libavfilter.10` (2.97 MB), `libavformat.61` (2.18 MB), `libgnutls.30` (1.78 MB), `libunistring.5` (1.75 MB), `libjxl.0.10` (1.53 MB), `libsamplerate.0` (1.48 MB), `libp11-kit.0` (1.38 MB), `libharfbuzz.0` (1.18 MB), `libglib-2.0.0` (1.14 MB), `libX11.6` (0.98 MB), `libplacebo.338` (0.90 MB) | Same + `libstdc++.6` (3.90 MB), `libgcc_s.1.1`, larger `libavcodec.61` (11.26 MB), `libshaderc_shared.1` (6.92 MB), `libjxl` (2.53 MB), `libdav1d` (2.26 MB) | System packages | **Exact (LFS pointers)** |
| **P2P Torrent Engine (`nuvio_engine`)** | **11.35 MB** (`11,903,488 B`) | **15.98 MB** universal fat Mach-O (`CAFEBABE`, `16,755,200 B` — ships **both** arches inside every DMG!) | **15.98 MB** (same fat binary) | **11.81 MB** (`12,386,864 B`) | **Exact (measured on disk)** |
| **Usenet Go Engine (`nuvio-usenet`)** | `usenet-desktop-7aa1cabcf859a259` (SHA-256 pinned, downloaded at build) | Same (arm64 slice) | Same (x64 slice) | Same (linux-x64 slice) | **Not materialized** (typically tens of MB for Go + yEnc/rar/7z; verify from CI artifact `*-contents.txt`) |
| **ASR Runtime (`sherpa-onnx` 1.13.8)** | JVM JAR + `native-lib-win-x64` JAR | JVM JAR + **BOTH** `native-lib-osx-aarch64` **AND** `native-lib-osx-x64` JARs! (`build.gradle.kts:1143-1152`) | Same (**both** macOS arch JARs bundled in every DMG!) | JVM JAR + `native-lib-linux-x64` JAR | **Not materialized** (ONNX Runtime native lib is a major contributor; actual ASR speech model is downloaded *at runtime* by `DesktopAsrModel`) |
| **QuickJS Native (`quickjs-kt:1.0.15`)** | `jni/windows_x64/libquickjs.dll` | `jni/macos_aarch64/libquickjs.dylib` (+ x64) | Same | `jni/linux_x64/libquickjs.so` | **Not materialized** |
| **Compose Resources (`commonMain`)** | **11.80 MB** (`values*` ~8.8 MB across 32 locales, `files/` 1.76 MB incl. 7 Lottie JSONs 1.26 MB + `silero_vad_v5_16k.bin` 0.46 MB, `drawable*` ~1.11 MB, `font/` 0.25 MB JetBrains Sans) | Same | Same | Same | **Exact (measured on disk)** |
| **Desktop Resources (`desktopMain`)** | **1.77 MB** (`icons/` ~1.43 MB for 7 icon variants × `.ico`/`.icns`/`.png`, `player-ui/` WebView HTML/CSS/JS ~0.33 MB, `controller/audio/*.wav` ~0.02 MB) | Same | Same | Same | **Exact (measured on disk)** |
| **Temurin JDK 25 `jlink` runtime** | Uncompressed `runtime/` w/ `jvm.dll` + 9 explicit modules + transitive `java.desktop`/AWT/Swing/Font/Sound | Same (macOS `.dylib` JVM) | Same | Same | **Not materialized** (major fixed floor of JVM + Compose Desktop apps; verify exact bytes in CI `*-contents.txt`) |
| **JVM Bytecode + Skiko + `materialIconsExtended`** | `ProGuard` **OFF**; includes `compose.materialIconsExtended`, Skiko native (`skiko-awt-runtime-*`), Kotlin stdlib, Compose MP, Supabase, Ktor CIO, OkHttp, Coil, Haze, Sentry, JNA, dbus-java, RE2J, Compottie | Same | Same | Same | **Not materialized** (Skiko native binary + full Material Icons Extended JAR are notable non-video bloat) |
| **OS Glue DLLs / Bridge** | `player_bridge.dll` + `WebView2Loader.dll` + 8 MSVC DLLs (`vcruntime140*`, `msvcp140*`, `concrt140.dll`) + `upgrade.dll` (in MSI Binary table) | `libplayer_bridge.dylib` (`-lswiftCompatibility*`, `-framework MediaPlayer`, WebKit, Metal, OpenGL, IOKit) | Same | `libplayer_bridge.so` (dynamically linked to system GTK3/WebKitGTK/X11/libmpv) | **Not materialized** (compiled during build) |

**Root-cause synthesis of 157–214 MB installer weight:**
1. **Windows MSI bloat driver #1:** A single **109.98 MB** statically linked `libmpv-2.dll` (shipping full FFmpeg codecs + software decoders + shaderc/libplacebo/libjxl/etc.), stacked on top of the **unstripped Temurin JDK 25 runtime**, **Skiko native library**, **ProGuard-off JARs (incl. `materialIconsExtended`)**, **11.35 MB `nuvio_engine.dll`**, **`nuvio-usenet.exe`**, **`sherpa-onnx` + ONNX Runtime**, **8 MSVC DLLs + WebView2Loader**, and **13.57 MB of resources**.
2. **macOS DMG duplicate-arch waste:** Even though DMGs are single-arch, **both** `libnuvio_engine.dylib` (15.98 MB fat Mach-O) **and** `sherpa-onnx` native JARs (both `osx-aarch64` and `osx-x64` unconditionally added in `composeApp/build.gradle.kts:1143-1152`) ship **two architectures inside every DMG**.
3. **Linux packaging contrast:** Linux DEB/RPM offload `libmpv` + `webkit2gtk-4.1` + `gstreamer1.0-*` to the OS package manager, leaving JDK 25 + Skiko + `sherpa-onnx` + `nuvio-usenet` + `libnuvio_engine.so` (11.81 MB) + ProGuard-off JARs + 13.57 MB resources as the installer weight.
4. **Biggest rebuild wins for a lighter stack:** Eliminating JVM/Temurin + Skiko + `materialIconsExtended` immediately removes the entire managed runtime floor; using thin-linked or system/modular `libmpv` (or native OS decoders) slashes the 110 MB Windows DLL; splitting or making `sherpa-onnx` (audio sync) and `nuvio-usenet` / `nuvio_engine` optional/on-demand plugins removes tens of MB of rarely-used native engines from the core installer; stripping unused localizations/Lottie splashes trims ~10 MB; compiling single-arch binaries eliminates macOS fat/dual-JAR waste.

### 7.2 Exact Native & System Dependency List per OS

- **Windows x64** (`composeApp/build.gradle.kts:759-805`):
  - **Bundled:** `libmpv-2.dll`, `player_bridge.dll`, `nuvio_engine.dll`, `nuvio-usenet.exe`, `WebView2Loader.dll`, `libquickjs.dll`, `sherpa-onnx` win-x64 native, `vcruntime140.dll`, `vcruntime140_1.dll`, `msvcp140.dll`, `msvcp140_1.dll`, `msvcp140_2.dll`, `msvcp140_atomic_wait.dll`, `msvcp140_codecvt_ids.dll`, `concrt140.dll`.
  - **Linked system libs (build):** `Ole32.lib`, `User32.lib`, `Gdi32.lib`, `Dwmapi.lib`, `Shell32.lib`, `D3d11.lib`; installer `upgrade.dll`: `Msi.lib`, `Advapi32.lib`.
  - **OS prerequisite:** Microsoft Edge **WebView2 Runtime** (for player controls overlay).
- **macOS (`arm64` / `x86_64`, min OS 12.0)** (`composeApp/build.gradle.kts:657-696`):
  - **Bundled:** 69 (`arm64`) / 71 (`x86_64`) transitive `@rpath` `.dylib`s for `libmpv.2.dylib`, `libplayer_bridge.dylib`, `libnuvio_engine.dylib` (universal fat), `nuvio-usenet`, `libquickjs.dylib`, `sherpa-onnx` (**both** `osx-aarch64` + `osx-x64`!).
  - **Linked Apple frameworks:** `UniformTypeIdentifiers`, `AppKit`, `IOKit`, `OpenGL`, `QuartzCore`, `WebKit`, `Metal`, `Security`, `MediaPlayer`, plus `libswiftCompatibility{56,Concurrency,Packs}` and `libc++`.
  - **Runtime CLI dependency:** `/usr/bin/caffeinate`, `/usr/bin/open`.
- **Linux x64** (`scripts/linux/linux-deb-dependencies.sh`, `linux-rpm-dependencies.sh`, `nuvio-flatpak.yml`, `composeApp/build.gradle.kts:726-733`):
  - **Bundled:** `libplayer_bridge.so`, `libnuvio_engine.so`, `nuvio-usenet`, `libquickjs.so`, `sherpa-onnx` linux-x64 native, JDK 25 runtime, JARs/Skiko/resources.
  - **DEB `Depends:`:** `libmpv2`, `libwebkit2gtk-4.1-0`, `libxcomposite1`, `libxext6`, `gstreamer1.0-plugins-good`, `gstreamer1.0-libav`, `glib-networking`.
  - **RPM `Requires:`:** `mpv-libs`, `webkit2gtk4.1`, `libXcomposite`, `libXext`, `gstreamer1-plugins-good`, `gstreamer1-plugin-libav`, `glib-networking`.
  - **Build-time pkg-config:** `mpv`, `webkit2gtk-4.1`, `gtk+-3.0`, `x11`, `xcomposite`, `xext`, `-lpthread`.
  - **Flatpak runtime & built modules:** `org.gnome.Platform//50`, extensions `codecs-extra//25.08-extra`, `VAAPI.Intel//25.08`, `VAAPI.Nvidia//25.08`; builds `libmpv v0.41.0`, `libXpresent 1.0.2`, `libass 0.17.5`, `uchardet 0.0.8`, `libplacebo v7.360.1`.
  - **Runtime CLI / D-Bus:** `org.mpris.MediaPlayer2.nuvio` (own), `org.freedesktop.ScreenSaver` (talk), `org.gnome.SessionManager` (talk), `systemd-inhibit` (optional), `xdg-open`, `rpm`/`dpkg` (for update-method detection).
