# A3 Audit — Discovery, Browsing, Details, Library, Calendar, Shuffle, Collections & Metadata (TMDB / MDBList)

**Reference source root:** `NuvioDesktop@0.1.45-beta`  
**Target:** 1:1 from-scratch rebuild specification (Desktop focus, noting `commonMain`, `desktopMain`, `windowsDesktopMain`, and `nonWindowsDesktopMain` splits).  
**Status:** Every claim below is verified directly against source files in `composeApp/src/`.

> [!IMPORTANT]
> **Key Reality Checks vs. Naive Assumptions**
> 1. **Search is NOT unified across TMDB/People/Collections.** `SearchScreen` queries only addon catalogs declaring `extra.name == "search"` (with no other required extras) plus enabled media server libraries (`ServerCatalog.searchTargets()`). There is no live autocomplete API; only local recent searches (max 10). TMDB company/collection/keyword search exists solely inside the Collection Editor (`TmdbCollectionSourceResolver`).
> 2. **CatalogScreen has NO in-screen filter/sort bar.** Genre/sort/year filtering happens in `SearchScreen` Discover (Type / Catalog / Genre only), `LibraryScreen` Vertical mode (List / Type / Sort / Genre / Year / Watched), and `CollectionEditor` TMDB Discover builder.
> 3. **Calendar is TV-series-only and does NOT call Trakt/Simkl calendar endpoints.** It derives up to 150 tracked series (+ upcoming overflow + up to 50 premiere candidates) from Library/WatchProgress/Watched, fetches episode schedules via `MetaDetailsRepository.fetch()`, and syncs cached schedules via Supabase RPCs. Desktop sets `AppFeaturePolicy.notificationsEnabled = false`.
> 4. **Shuffle is a per-show Episode Shuffle, NOT a cross-library movie/series picker.** There is no wheel/roulette animation; selection uses an instant bottom sheet preview with a non-repeating in-memory bag per `(profileId, contentId, surface, includeWatched)`.
> 5. **TMDB has NO HTTP 429 rate-limiter/backoff and NO cache TTL/eviction** (except `backdropCache` capped at 256 entries FIFO). MDBList, by contrast, has a global `Mutex`, `Retry-After` / `X-RateLimit-*` blocking, 5xx exponential backoff, and 50ms/200-ID ratings batch coalescing.
> 6. **External links (`links`, `website`, `awards`) are NOT rendered on `MetaDetailsScreen`.** `links` is only mined by `MetaDetailsParser` to supplement directors/writers/cast.

---

## Table of Contents

1. [Home Screen Anatomy](#1-home-screen-anatomy)
2. [Catalog & Explore (Discover)](#2-catalog--explore-discover)
3. [Search Architecture](#3-search-architecture)
4. [Details Screen, Person Detail, Entity Browse & Windows/Non-Windows Trailers](#4-details-screen-person-detail-entity-browse--windowsnon-windows-trailers)
5. [Library & Collections](#5-library--collections)
6. [Calendar & Episode Release Notifications](#6-calendar--episode-release-notifications)
7. [Shuffle / Random Episode Picker](#7-shuffle--random-episode-picker)
8. [TMDB API Contracts, Enrichment Pipeline & Caching](#8-tmdb-api-contracts-enrichment-pipeline--caching)
9. [MDBList API Contracts, Ratings, OAuth & Sync Engine](#9-mdblist-api-contracts-ratings-oauth--sync-engine)
10. [Desktop Storage Keys & Sync RPC Inventory](#10-desktop-storage-keys--sync-rpc-inventory)

---

## 1. Home Screen Anatomy

**Files:**
- `commonMain/.../features/home/HomeModels.kt`
- `commonMain/.../features/home/HomeScreen.kt` (2469 lines)
- `commonMain/.../features/home/HomeRepository.kt` (680 lines)
- `commonMain/.../features/home/DesktopHomeRows.kt`
- `commonMain/.../features/home/HomeCatalogDefinitions.kt`
- `commonMain/.../features/home/HomeCatalogEligibility.kt`
- `commonMain/.../features/home/HomeCatalogParser.kt`
- `commonMain/.../features/home/HomeCatalogAddonsOrder.kt`
- `commonMain/.../features/home/HomeCatalogSettingsRepository.kt` (786 lines)
- `commonMain/.../features/home/HomeCatalogSettingsSyncService.kt`
- `commonMain/.../features/home/HomeHeroMetaRepository.kt`
- `commonMain/.../features/home/HomeLibraryPremieres.kt`
- `commonMain/.../features/home/HomeEpisodeShuffle.kt`
- `commonMain/.../features/home/HomeScrollPosition.kt`
- `commonMain/.../features/home/ReleaseInfoUtils.kt`
- `commonMain/.../features/home/components/HomeHeroSection.kt` (1465 lines)
- `commonMain/.../features/home/components/HomeHeroMetaRows.kt`
- `commonMain/.../features/home/components/HomeBackdrop.kt`
- `commonMain/.../features/home/components/HomeContinueWatchingSection.kt` (1353 lines)
- `commonMain/.../features/home/components/HomeCatalogSection.kt`
- `commonMain/.../features/home/components/HomeCollectionRowSection.kt`
- `commonMain/.../features/home/components/HomePosterCard.kt`
- `commonMain/.../features/home/components/HomePosterHoverPreview.kt` (663 lines)
- `commonMain/.../features/home/components/HomePosterHoverTrailer.kt`
- `commonMain/.../features/home/components/HomeSectionLayout.kt`
- `commonMain/.../features/home/components/HomeSkeletonLoading.kt`
- `commonMain/.../features/home/components/PosterGrid.kt`
- `desktopMain/.../features/home/HomePrefetch.desktop.kt`
- `desktopMain/.../features/home/HomeCatalogSettingsStorage.desktop.kt`
- `desktopMain/.../features/home/components/CollectionCardRemoteImage.desktop.kt` (remote/GIF folder cover renderer on desktop)

### 1.1 Vertical Page Composition & State Machine

`HomeScreen` renders inside `NuvioScreen` (a `LazyColumn` with `startPadding = verticalBarWidth()` when `isDesktop && showHeroSlot`, `topPadding = 0.dp` when `showHeroSlot` else `topChromePadding`, and `heroStretchOverscroll(heroStretchState)`).

1. **Prefetch wrapper (desktop):** `ProvideHomePrefetch` (`HomePrefetch.desktop.kt`) provides:
   - `LazyLayoutCacheWindow(ahead = 360.dp, behind = 100.dp, isNonScrollCachingEnabled = true)`
   - Custom `RowPrefetchScheduler` with `PrefetchBudgetNanos = 4_000_000L` (4ms/frame budget) and `MaxDeferredFrames = 24`. High-priority requests enqueue at front, low-priority at back.
2. **Startup initialization** (`HomeScreen.kt:152-165`): on `Dispatchers.Default`, loads `AddonRepository`, `CollectionRepository`, `ContinueWatchingPreferencesRepository`, `HomeCatalogSettingsRepository.snapshot()`, `WatchedRepository`, `WatchProgressRepository`. Starts `WatchProgressSourceCoordinator` if unauthenticated or anonymous.
3. **TopBar scroll signal** (`HomeScreen.kt:212-223`): on desktop emits boolean threshold crossing once (`firstVisibleItemIndex > 0 || firstVisibleItemScrollOffset > 35` → offset `100f` else `0f`).
4. **Offline recovery** (`HomeScreen.kt:232-254`): tracks `observedOfflineState` on `NoInternet`/`ServersUnreachable`; when returning `Online`, forces `HomeRepository.refresh(..., force = true)`.
5. **Hero slot visibility** (`HomeModels.kt:67-72`):
   `heroEnabled && (hasHeroItems || isResolvingHeroSources || hasRenderableHomeRows)`
6. **Initial loading skeleton** (`HomeModels.kt:61-65`):
   `!hasRenderableHomeRows && (addonManifestsLoading || homeCatalogLoading)` → renders `HomeSkeletonHero` (inside `HomeHeroTransition`, 320ms fade on desktop / `Crossfade` on mobile), CW sections (if available), then **3** `HomeSkeletonRow` items.
7. **Empty / Error states** (`HomeScreen.kt:1079-1155`):
   - `showNoSources`: `!hasActiveAddons && !hasServerLibraries && !hasRenderableCollectionRows` → renders CW + offline/error/no-sources card.
   - All empty (no sections, no hero, no CW, no collections) → offline/load-failed/no-rows card.
8. **Loaded order:**
   1. `home_hero` (if `showHeroSlot`)
   2. `home_continue_watching` (if `preferences.isVisible && continueWatchingItems.isNotEmpty()`)
   3. `home_upcoming` (if `preferences.isVisible && upcomingItems.isNotEmpty()`, active under `ContinueWatchingSortMode.SPLIT_UPCOMING`)
   4. Enabled `HomeCatalogSettingsItem` entries in effective order (interleaved `collection` rows and `catalog` rows)
   5. `home_loading_more_catalogs` (`HomeSkeletonRow`) while `homeUiState.isLoading`
9. **Scroll position preservation** (`HomeScrollPosition.kt`): resets scroll to item 0 on profile change or when `showHeroSlot` appears before first user scroll.

### 1.2 Hero Carousel (`HomeHeroSection.kt`, `HomeHeroMetaRepository.kt`, `HomeBackdrop.kt`, `HomeHeroMetaRows.kt`)

| Property | Exact Value / Behavior | Source |
|---|---|---|
| Max hero items | `HOME_HERO_ITEM_LIMIT = 8` | `HomeRepository.kt:658` |
| Source selection | Up to `HERO_SOURCE_SELECTION_LIMIT = 2` enabled catalog rows (`heroSourceEnabled`, collections excluded). Fallback: up to `HOME_COLLECTION_HERO_SOURCE_LIMIT = 6` collection sources × `HOME_COLLECTION_HERO_SOURCE_ITEM_LIMIT = 8` items merged round-robin. | `HomeCatalogSettingsRepository.kt:103`, `HomeRepository.kt:548-660` |
| Randomization | Deterministic seed: `Random((requestKey.hashCode()).absoluteValue + 1)` (catalog) or `+ 7` (collection fallback). Deduplicated by `type:id`. Growing desktop rows pass `keepHeroItems = true` so hero does NOT reshuffle. | `HomeRepository.kt:311-324, 491, 567` |
| Infinite paging | `HorizontalPager` with `pageCount = Int.MAX_VALUE` when `count > 1`, starting at `(Int.MAX_VALUE / 2) - (mid % count)`. `userScrollEnabled = false`; custom `pointerInput` gesture (`HERO_SWIPE_THRESHOLD_FRACTION = 0.16f`, `HERO_SWIPE_VELOCITY_THRESHOLD = 300f`). | `HomeBackdrop.kt:89-99`, `HomeHeroSection.kt:127-128, 232-235` |
| Auto-rotate | `HERO_AUTO_SCROLL_INTERVAL_MS = 8_000L`. **Pauses while:** trailer is loading or playing (`heroTrailerActive`), pager is dragging/scrolling, Home `LazyListState` is scrolling, or `firstVisibleItemIndex > 0` (re-checks every `250ms`). | `HomeHeroSection.kt:129, 186-200` |
| Desktop height | `(maxWidthDp * 0.56f).dp.coerceIn(460.dp, 640.dp)`, linearly interpolated toward `viewportHeightDp * 1f` using `ultrawideViewportProgress(widthDp, heightDp)`. `backdropHeight = maxOf(heroHeight, viewportHeightDp)`. | `HomeHeroSection.kt:1165-1241` |
| Desktop content layout | Left-aligned bottom block: `contentMaxWidth = 760.dp`, `contentWidthFraction = 0.58f`, `contentHorizontalPadding` lerped `standard -> 120.dp` (ultrawide), `contentVerticalPadding` lerped `40.dp -> 192.dp`. | `HomeHeroSection.kt:1165-1195` |
| Parallax & scroll motion | Horizontal page parallax: backdrop `-pageOffset * heroWidthPx * 0.055f`, content `-pageOffset * heroWidthPx * 0.18f`. Mobile base scale `1.14f`, desktop `1f` with `BiasAlignment(0f, DesktopBackdropVerticalBias)`. Scroll motion damped by `1f - ultrawideProgress`. | `HomeHeroSection.kt:122-126, 338-360` |
| Image resolution | Desktop calls `originalTmdbImageUrl(imageUrl)` (rewrites `w1280/` → `original/`). Image source = `item.banner ?: item.poster`. | `HomeHeroSection.kt:308, 332`, `TmdbImageUrls.kt:3-9` |
| Backdrop modes | Uses `posterCardStyle.homeBackgroundMode` (`Normal`, `Cinematic`, `DominantColor`). In `Cinematic`, extracts blurred `ImageBitmap` via `prepareHeroArtwork(..., cinematic = true)` + `prepareArtworkBackdrop(...)` + `featherArtwork`. Otherwise draws dominant blended color + `desktopHeroGradients` + `300.dp` bottom fade. | `HomeBackdrop.kt:35-155`, `HomeHeroSection.kt:135, 760-820` |
| Logo artwork | Desktop slot height: `120.dp` (`>=640.dp`), `112.dp` (`>=520.dp`), `104.dp` (else); width fraction `0.74f` (`0.8f` narrow). On error falls back to `displayLarge` text (`maxLines = 3`). Mobile aspect ratio `2.6f`. | `HomeHeroSection.kt:1032-1155` |
| Hero metadata enrichment | `HomeHeroMetaLoadEffect` waits `LOAD_DEBOUNCE_MS = 400L`, then fetches `MetaDetailsRepository.fetch` (`DETAILS_FETCH_CONCURRENCY = 4`) + optional MDBList ratings (`RATINGS_TIMEOUT_MS = 5_000L`, gated on `mdbListSettings.isActive && mdbListSettings.showOnHero`). Merges `genres`, `imdbRating`, `runtime`, `status`, `ageRating`, `language`, `externalRatings`. | `HomeHeroMetaRepository.kt:42-173` |
| Meta rows & ratings | Row 1: Type · First Genre · Runtime · Formatted Release · IMDb (movies w/o badges). Row 2: `[AgeRating \| STATUS]` badge · IMDb (fallback) · Language (uppercase). Row 3: `RatingsRow` (`maxItems = Int.MAX_VALUE` on desktop, `HERO_RATINGS_LIMIT = 3` on mobile) in `ratingOrder`. Note: IMDb fallback hides when `externalRatings` is non-empty. | `HomeHeroMetaRows.kt:38-140` |
| Description | Desktop shows `bodyLarge`, `maxLines = 4`, `Ellipsis`. | `HomeHeroSection.kt:1084-1097` |
| CTA buttons | Desktop shows **1** primary pill button: `home_view_details` (`height = 48.dp`, `RoundedCornerShape(40.dp)`, `controllerFocusable(id = "home_hero_view_details")`). **No inline Play/Save buttons in Home hero.** Top-right has `HomeHeroTrailerMuteButton` (when playing) + `FullscreenActionButton` (48dp circles). | `HomeHeroSection.kt:854-886, 1099-1135` |
| Page indicators | Clickable dots (`8.dp` height, width lerped `8.dp` → `32.dp`, alpha `0.35f` → `0.92f`). | `HomeHeroSection.kt:909-943` |
| Hero trailer preview | Enabled when `AppFeaturePolicy.trailerPlaybackMode == IN_APP && posterCardStyle.homeHeroTrailerEnabled`. Starts after `HERO_TRAILER_START_DELAY_MS = 800L` when settled (`!isScrollInProgress && currentPage == settledPage && scrollOffset < heroHeightPx * 0.35f`). Muted by default (`rememberSaveable`, toggleable). Pre-resolves `nextItem` trailer while current plays. Cached in memory `HomeHeroTrailerSources` for `30 min`. Stops on page change, scroll >35%, or screen inactive. Uses `HomePosterHoverTrailer` (`480ms` alpha fade). | `HomeHeroSection.kt:130-131, 378-466`, `HomePosterHoverTrailer.kt` |

### 1.3 Continue Watching & Upcoming Rows (`HomeScreen.kt`, `HomeContinueWatchingSection.kt`, `HomeLibraryPremieres.kt`, `HomeEpisodeShuffle.kt`)

- **Data limits & concurrency:**
  - `HomeContinueWatchingMaxRecentProgressItems = 300`
  - `HomeNextUpInitialResolutionLimit = 32` (remainder resolved in a deferred second pass)
  - `NEXT_UP_RESOLUTION_CONCURRENCY = 4`
  - `NEXT_UP_PUBLISH_INTERVAL = 400.milliseconds`
  - `MAX_NEXT_UP_RESOLUTION_RETRIES = 3`, backoff `NEXT_UP_RESOLUTION_RETRY_BASE_DELAY_MS = 1_500L` (`* (1L shl attempt)`)
  - Items with `progressFraction >= 0.995f` (non-next-up) are hidden from CW (`HomeScreen.kt:2112`).
- **Sorting modes (`ContinueWatchingSortMode`):**
  - `DEFAULT`: recency descending, in-progress beats next-up on tie.
  - `SPLIT_UPCOMING`: partitions unaired `isNextUp` (`released > nowEpochMs`) into separate `home_upcoming` shelf sorted soonest air date first (unknown dates last).
  - `STREAMING_STYLE`: released items by recency first, then unreleased next-up sorted soonest date first (unknown dates last).
- **Click action policy (`HomeScreen.kt:1971-1979`):** `STREAM` (direct stream picker), `DETAILS`, or `DETAILS_FOR_UPCOMING`.
- **Rewatch runs (Simkl):** Active `RewatchRunPosition` overrides canonical seed position if `run.markedAtEpochMs >= candidate.markedAtEpochMs`, clears matching series-level dismissals (`withoutLiveRewatchDismissals`), and resolves next offerable episode with `RUN_STEP_NEW_SEASON_WINDOW_DAYS = 7`.
- **Library Premieres (`HomeLibraryPremieres.kt`):**
  - Controlled by `showPremieresInCw` and `showUnairedNextUp`.
  - Window: `PREMIERE_WINDOW_MS = 7 days` after S1E1 air date, or `PREMIERE_LEAD_MS = 7 days` before (if `showUnairedNextUp`).
  - Checks `CalendarRepository.premieres` (delayed `PREMIERE_REFRESH_DELAY_MS = 5_000L`), schedules timer re-check capped at `PREMIERE_RECHECK_MAX_WAIT_MS = 6h` (+`1_000L` margin).
  - Deduplicates against already-shown CW entries by IDs (`parentMetaId`, `videoSeriesId`) or normalized title when namespaces differ (`withoutShownPremieres`).
- **Home Episode Shuffle (`HomeEpisodeShuffle.kt`):** Replaces CW cards of shuffle-enabled series (and seeds completed series) with a shuffled episode pick (`ShuffleSurface.HOME`), preserving active in-progress resume if any, and stamps `shufflePlayback = true` (displays `ShuffleBadge` circle icon at top-start).
- **Disintegration animation:** `ScopedDisintegrationTracker` animates dismissed/removed items out via `DisintegratingContainer`.
- **3 Card Styles (`ContinueWatchingSectionStyle`):**
  1. **`Card` (landscape overlay):** width = `landscapePosterWidth(basePosterWidthDp) * 1.2f`, ratio `PosterLandscapeAspectRatio` (16:9). Gradient bottom fade (`0.45 -> 0.60/0.70 -> 1.0/0.95`), episode code + title + episode title/airDate bottom-left, status badge top-end (`4.dp` radius), progress bar bottom (`3.dp` height, track black 30%).
     - Badge colors: Premiere `#7C3AED`, New Season `#B45309`, New Episode / Release Alert `#1D4ED8`, Default `background.copy(alpha = 0.80f)`.
     - Remaining time badge: `Xh Ym left` / `Xm left` (min 1m), or `X% watched` if `durationMs <= 0`, else `Premiere` / `New Season` / `New Episode` / air date / `Up Next`.
  2. **`Wide` (horizontal split):** Poster strip left + text/progress right. Breakpoints (`rememberContinueWatchingLayout`):
     - `>=1440dp`: `400×160.dp` (strip `100.dp`, gap `20.dp`)
     - `>=1024dp`: `350×140.dp` (strip `90.dp`, gap `18.dp`)
     - `>=768dp`: `320×130.dp` (strip `85.dp`, gap `16.dp`)
     - else: `280×120.dp` (strip `80.dp`, gap `16.dp`)
  3. **`Poster` (portrait):** Desktop uses `aspectRatio(0.675f)` at `desktopCatalogShelfPosterBaseWidthDp(widthDp)`, bottom pill-wrapped progress bar, title + `S#E#` code below.
- **Spoiler blur:** When `blurNextUp && useEpisodeThumbnails && !isWatched` and displayed URL equals `episodeThumbnail` (distinct from backdrop/poster) and item is next-up or `< WatchProgressCompletionPercentThreshold`, applies `Modifier.blur(18.dp)`.

### 1.4 Catalog Rows, Ordering, Pinning, Pagination & Skeletons

- **Row eligibility (`HomeCatalogEligibility.kt`):**
  - Search-only catalogs never show on Home.
  - Explicit `manifest.catalog.showInHome` boolean wins.
  - Otherwise shown iff `canBeRequestedWith(requiredGenreDefault())`.
  - Plus media server definitions from `ServerCatalog.homeDefinitions()`.
- **Settings & Pinning (`HomeCatalogSettingsRepository.kt`):**
  - Toggles: `heroEnabled` (default `true`), `showCatalogType` (default `true`), `hideUnreleasedContent` (default `false`), `followAddonsOrder` (default `false`).
  - Per-row `StoredHomeCatalogPreference`: `key`, `customTitle`, `enabled`, `heroSourceEnabled`, `order`.
  - Collections appear with key `"collection_${collection.id}"`, `heroSourceEnabled = false`.
  - **Pinning:** `collection.pinToTop == true` forces pinned collections to the front via `enforcePinnedCollectionsAtTop()`; pinned rows cannot be dragged/moved past, and nothing can be dropped onto them (`moveInEffectiveOrder`).
  - **Follow Addons Order (`HomeCatalogAddonsOrder.kt`):** Groups addon catalogs by owner (`serverConnectionId ?: manifestUrl`); collections snap to addon block boundaries and dragging a collection jumps entire addon blocks (`moveCollectionAcrossAddonBlock`, `dragCollectionOverAddonBlock`).
  - **Cache key invariance (`HomeCatalogDefinitions.kt`):** Uses FNV-1a 64-bit hash (`CatalogDescriptorSignature`) over `manifestUrl`, manifest fields, and catalog extra descriptors — deliberately excludes display name and refresh state so addon renames don't wipe loaded rows.
- **Fetching & Desktop Multi-Page Continuation (`HomeRepository.kt`, `DesktopHomeRows.kt`):**
  - Concurrency: `HOME_CATALOG_FETCH_BATCH_SIZE = 4` (priority order: enabled or hero-source rows first, then disabled remainder).
  - First batch published together once all 4 finish so top of Home doesn't shift. Subsequent publishes every `4 * HOME_CATALOG_PUBLISH_INTERVAL (2) = 8` completions.
  - Mobile preview limit: `HOME_CATALOG_PREVIEW_FETCH_LIMIT = 18`.
  - **Desktop row limit:** `DESKTOP_HOME_ROW_ITEM_LIMIT = 64`, `DESKTOP_HOME_ROW_MAX_PAGES = 4`. First page renders immediately; `completeDesktopRows()` fetches pages 2–4 in batches of 4 afterwards, preserving initial order (`extendedWith`) and avoiding shrinking rows if a manifest refresh returns page 1 (`continuesWith`).
  - Desktop "View All" appears when `availableItemCount > previewLimit || hasMore`, where `previewLimit = max(18, ceil((availableWidth + 10) / (posterWidth + 10)))`. Clicking row title or pill opens `CatalogScreen` (`onTitleClick = onViewAllClick?.takeIf { isDesktop }`).
  - **Unreleased filter (`ReleaseInfoUtils.kt`):** Drops items whose `rawReleaseDate` or `releaseInfo` parses to a future instant, or whose regex year `\b(19|20)\d{2}\b > currentYear`.
  - **Desktop row image prefetch (`HomeCatalogSection.kt`, `HomeScreen.kt:924-960`):**
    - Vertical scroll: after `80ms` settle, prefetches first 8 items of next 2 off-screen rows.
    - Horizontal scroll: after `60ms` settle, prefetches `DesktopRowPrefetchAheadCount = 6` ahead.
    - Bounded LRU `DesktopPrefetchedKeys` capacity = `200` (smaller than ~370-poster memory cache).
- **Skeleton loaders (`HomeSkeletonLoading.kt`):**
  - `HomeSkeletonHero`: shimmer rectangle matching `homeHeroLayout` + gradients + logo placeholder (`32.dp` height) + metadata bar (`156×10.dp`).
  - `HomeSkeletonRow`: header bar (`128×16.dp`) + `SkeletonPosterRow` respecting landscape/portrait mode, corner radius, and `hideLabelsEnabled`.

### 1.5 Poster Cards & Desktop Hover Preview (`HomePosterCard.kt`, `HomePosterHoverPreview.kt`, `HomePosterHoverTrailer.kt`, `PosterGrid.kt`)

- **Aspect ratios:**
  - Shelf (`HomeCollectionRowSection` / `NuvioPosterCard`): `Poster = 0.675f`, `Square = 1f`, `Landscape = PosterLandscapeAspectRatio` (16:9).
  - Grid (`PosterGrid.kt`, `CatalogScreen.kt`): `Poster = 0.68f`, `Square = 1f`, `Landscape = 1.78f`.
- **Overlays & labels:**
  - Watched checkmark overlay + In-Library bookmark overlay (`NuvioPosterWatchedOverlay`, reading `LocalLibraryMembershipLookup.current`).
  - Landscape mode (`catalogLandscapeModeEnabled`): prefers `landscapePoster` (unless `alwaysShowLandscapeClearlogo`) → `banner` → `poster`, with bottom-left `logo` (or text title fallback when `!hideLabelsEnabled`).
  - Portrait mode: title + formatted `releaseInfo` below (unless `hideLabelsEnabled`).
- **Desktop Hover Preview Popup (`HomePosterHoverPreview.kt`):**
  - Disabled during controller navigation (`rememberIsControllerNavigationActive()`) or while `PosterZoomOverlayCoordinator.isVisible`.
  - Anchor opens non-focusable `Popup` after `posterCardStyle.hoverPreviewOpenDelayMillis`; closes after `HoverPreviewCloseDelayMillis = 120L` exit grace.
  - Enter animation (`260ms`): `fadeIn` + `scaleIn(0.9f)` + `slideInVertically(height / 18)`. Exit (`170ms`): `fadeOut` + `scaleOut(0.97f)` + `slideOutVertically(height / 32)`.
  - Scroll dismisses immediately (`onPointerEvent(PointerEventType.Scroll)`).
  - Card width: `HoverPreviewWidth = 420.dp`, top overlap `24.dp`, edge margin `16.dp`.
  - Content: 16:9 artwork (`banner ?: poster`) + bottom fade + logo (`180×52.dp`) or title + watched overlay + meta line (`Type • Release • IMDb X`) + up to 3 genres (`" • "`) + description (`maxLines = 3`).
  - Actions: Primary `View Details` button (accent), `Mark Watched/Unwatched` icon button, `Add/Remove Library` icon button (supports tracking removal confirmation dialog!).
  - **Hover trailer:** enabled if `IN_APP && posterCardStyle.hoverPreviewTrailerEnabled`. Debounced `HoverTrailerExtractionDebounceMillis = 1_000L` while hovering anchor. Resolves via `MetaDetailsRepository.peek/fetch` → `selectHeroTrailer` → `TrailerPlaybackResolver.resolveFromYouTubeUrl`. Plays with `hoverPreviewTrailerSoundEnabled` and `hoverPreviewTrailerStartSeconds`, fading in over `480ms`.
- **Desktop Grid Tile Hover:** `desktopPosterHoverScale()` on grid tiles in `PosterGrid.kt` and `CatalogScreen.kt`.

---

## 2. Catalog & Explore (Discover)

**Files:**
- `commonMain/.../features/catalog/CatalogModels.kt`
- `commonMain/.../features/catalog/CatalogTarget.kt`
- `commonMain/.../features/catalog/CatalogData.kt`
- `commonMain/.../features/catalog/CatalogRepository.kt`
- `commonMain/.../features/catalog/CatalogScreen.kt` (624 lines)
- `commonMain/.../features/catalog/LibraryCatalogState.kt`
- `commonMain/.../features/search/SearchDiscoverContent.kt`
- `desktopMain/.../features/search/DiscoverSelectionStorage.desktop.kt`

### 2.1 `CatalogTarget` Variants (`CatalogTarget.kt`)

| Variant | Fields | Pagination | Data Source |
|---|---|---|---|
| `Addon` | `manifestUrl`, `contentType`, `catalogId`, `genre?`, `supportsPagination` | Supported if `extra` or `extraRequired` contains `"skip"` (case-insensitive) | `fetchCatalogPage()` (Stremio catalog URL) |
| `Library` | `contentType`, `sectionType`, `sortOption` | `false` | Observes `LibraryRepository.uiState` + provider orders (`LibraryCatalogState.kt`) |
| `Server` | `connectionId`, `libraryId?`, `contentType`, `collectionId?` | `true` | `ServerCatalog.page()` |
| `CollectionSource` | `collectionId`, `folderId`, `sourceKey`, `contentType`, `supportsPagination` | Source-dependent | `TmdbCollectionSourceResolver` or `TraktPublicListSourceResolver` |

### 2.2 Stremio Catalog URL & Pagination (`CatalogData.kt`)

- URL builder (`buildCatalogUrl`): encodes extra path segments in exact order `search=...&genre=...&skip=...` (strict RFC-3986 percent encoding) via `buildAddonResourceUrl(resource = "catalog")`.
- **In-flight HTTP deduplication:** `inflightRequests` map keyed by `CatalogFetchKey(url, forceRefresh)` sharing a `CompletableDeferred<String>`.
- `CATALOG_PAGE_SIZE = 100`.
- **Duplicate-page guard (`nextCatalogPaginationState`):** If a page returns items that yield zero new distinct items, allows up to `DUPLICATE_CATALOG_PAGE_ADVANCE_LIMIT = 3` consecutive duplicate advances before setting `nextSkip = null` to stop infinite scroll loops.
- Dedupe key: `MetaPreview.stableKey()` = `"$type:$id"`.

### 2.3 `CatalogScreen` Layout & Desktop Behavior (`CatalogScreen.kt`)

- **No in-screen filter controls.** Header shows back button (`48.dp` desktop / `40.dp` mobile), `title` (`displaySmall`, max 2 lines), and `subtitle` (addon/source name).
- **Grid sizing:**
  - Desktop: `GridCells.FixedSize(desktopCellWidthDp)` using `posterCardStyle.widthDp` (or `landscapePosterWidth` when `catalogLandscapeModeEnabled`). Computes `effectiveColumns` against `maxWidth - pageHorizontalPadding * 2` and `12.dp` horizontal gap.
  - Mobile fallback breakpoints: `>=1400dp -> 7`, `>=1200dp -> 6`, `>=1000dp -> 5`, `>=840dp -> 4`, else `3`.
  - Vertical gap: `18.dp`, horizontal gap: `12.dp`.
- **Infinite scroll trigger:** Desktop fires `CatalogRepository.loadMore()` when `lastVisible >= totalItemsCount - max(18, effectiveColumns * 3)`; mobile threshold is `6`.
- **Desktop image prefetch:** After `40ms` settle, prefetches `max(18, effectiveColumns * 3)` ahead and `max(6, effectiveColumns)` behind.
- **Scroll position persistence:** `CatalogRepository.scrollPositions` in-memory `linkedMapOf<CatalogRequest, CatalogScrollPosition>` restored per target across back-navigation.
- **Interaction & Focus:** `RegisterControllerVerticalScroll(lazyGridState)`, `nuvioDesktopDragScroll`, `NuvioDesktopVerticalScrollbar`, `HomePosterCard` (with hover preview popup on desktop), `nuvioFocusBorder`.

### 2.4 Explore / Discover View (`SearchDiscoverContent.kt`, `SearchRepository.kt`)

Rendered inside `SearchScreen` whenever `query.isBlank()`:
- **Sources:** Addon catalogs satisfying `supportsDiscover()` (no required `search` extra; no required `genre` with empty options; no other required extras besides `skip`/`search`) **+** non-`MIXED` media server title libraries (`ServerCatalog.titleLibraries()`).
- **Filters (3 horizontal `NuvioDropdownChip` menus, NO sort or year filter):**
  1. **Type** (`movie`, `series`, `anime`, `channel`, `tv`, etc., ordered as discovered)
  2. **Catalog** (filtered by selected Type; persists selection in `DiscoverSelectionStorage` key `discover_catalog_key`)
  3. **Genre** (omits `"All Genres"` option when `genreRequired == true`)
- **Pagination:** Fires `SearchRepository.loadMoreDiscover()` when `lastVisible >= totalItemsCount - 4`. Applies the same `DUPLICATE_CATALOG_PAGE_ADVANCE_LIMIT = 3` guard.
- **Layout:** `PosterGridRow` rows inside `NuvioScreen`'s `LazyColumn`; desktop column count via `posterGridColumnCountForCatalogWidth(maxWidth, posterCardStyle.widthDp)`.

---

## 3. Search Architecture

**Files:**
- `commonMain/.../features/search/SearchModels.kt`
- `commonMain/.../features/search/SearchRepository.kt` (705 lines)
- `commonMain/.../features/search/SearchScreen.kt` (578 lines)
- `commonMain/.../features/search/SearchHistoryRepository.kt`
- `desktopMain/.../features/search/SearchHistoryStorage.desktop.kt`

### 3.1 Actual Scope of Search

| Source | Searched in `SearchScreen`? | Notes |
|---|---|---|
| Addon catalogs (`extra.name == "search"`, no other required extra) | **YES** | Parallel requests per matching catalog; streamed into `SearchUiState.sections` as each resolves (preserving catalog order via indexed array). |
| Connected Media Servers (`ServerCatalog.searchTargets()`) | **YES** | Added after addon requests in `loaders` list; empty sections converted to error so UI hides empty rows. |
| TMDB titles / discover | **NO** | Not wired into `SearchScreen`. |
| People / Cast | **NO** | Only navigated to via Details cast click (`PersonDetailScreen`). |
| Collections | **NO** | Only searched via TMDB inside `CollectionEditorRepository` (`search/company`, `search/collection`, `search/keyword`). |

### 3.2 Debounce, Streaming, Caching & Error Handling

- **Debounce:** `delay(350)` inside `ScreenActivityEffect` (`SearchScreen.kt:173`).
- **Request deduplication:** `requestKey = "${normalizedQuery.lowercase()}|$hideUnreleased|$hasPendingManifests|<catalogs>|<servers>"`. Reuses state when unchanged (`canReuseRequestState`).
- **Streaming results:** Uses unbounded `Channel<IndexedSearchResult>`; updates `_uiState` incrementally as each addon responds while keeping `isLoading = true` until `jobs.joinAll()` closes the channel.
- **Empty-state taxonomy (`SearchEmptyStateReason`):** `NoActiveAddons`, `NoSearchCatalogs`, `NoResults`, `RequestFailed` (only set when **all** loaders fail; partial failures silently drop failing catalogs).
- **Results UI:** Vertical list of `HomeCatalogRowSection` horizontal shelves (one shelf per matching addon catalog or server target). Applies `CustomPosterScreen.SEARCH` pattern override and `hideUnreleasedContent` filter.

### 3.3 Recent Searches & Live Suggestions

- **Live autocomplete/suggestions:** **None.** Only `SearchRecentSection` is shown when `query.isBlank() && isSearchFocused && recentSearches.isNotEmpty()`.
- **Storage & Rules (`SearchHistoryRepository.kt`):**
  - `MAX_RECENT_SEARCHES = 10`
  - Minimum query length: `2` chars (`normalizedQuery.length < 2` ignored)
  - Recorded **only after** search finishes (`!uiState.isLoading && uiState.sections.isNotEmpty() && lastRequestedQuery == normalizedQuery`).
  - Toggleable via `recent_searches_enabled` boolean (default `true`).
  - Move-to-front dedupe (`applySearchHistoryEntry`), per-item `X` remove button.

### 3.4 Keyboard & Controller Navigation

- Sticky header with `NuvioInputField` (`textDirection = TextDirection.Content`), auto-requests focus on desktop (`isDesktop || searchFocusRequestCount > 0`) unless controller navigation is active.
- Controller focusable ID: `"search_input_field"` (`zone = ControllerFocusZone.Content`, `groupKey = "search_header"`, `isTextInput = true`, `onSecondaryAction` clears query on desktop when non-empty).
- Recent rows set `canFocus = !isDesktop` so desktop Tab/keyboard focus skips straight from search input to results.

---

## 4. Details Screen, Person Detail, Entity Browse & Windows/Non-Windows Trailers

**Files:**
- `commonMain/.../features/details/MetaDetailsModels.kt`
- `commonMain/.../features/details/MetaDetailsParser.kt`
- `commonMain/.../features/details/MetaDetailsRepository.kt` (661 lines)
- `commonMain/.../features/details/MetaDetailsScreen.kt` (2960 lines)
- `commonMain/.../features/details/MetaScreenSettingsRepository.kt` (509 lines)
- `commonMain/.../features/details/MetaDetailsReleaseLine.kt`
- `commonMain/.../features/details/SeriesPlaybackResolver.kt`
- `commonMain/.../features/details/SeriesSeasonSupport.kt`
- `commonMain/.../features/details/SeasonViewMode.kt`
- `commonMain/.../features/details/ImdbEpisodeRatingsRepository.kt`
- `commonMain/.../features/details/SeriesGraphApi.kt`
- `commonMain/.../features/details/EpisodeRatingsAlignment.kt`
- `commonMain/.../features/details/EpisodeRatingsVisibility.kt`
- `commonMain/.../features/details/EpisodeRewatchActions.kt`
- `commonMain/.../features/details/HeroTrailerSelector.kt`
- `commonMain/.../features/details/HeroTrailerAudioState.kt`
- `commonMain/.../features/details/PersonDetailScreen.kt` (1302 lines)
- `commonMain/.../features/details/TmdbEntityBrowseScreen.kt` (741 lines)
- `commonMain/.../features/details/components/DesktopDetailHero.kt` (567 lines)
- `commonMain/.../features/details/components/DetailActionButtons.kt`
- `commonMain/.../features/details/components/DetailMetaInfo.kt`
- `commonMain/.../features/details/components/DetailSeriesContent.kt` (1595 lines)
- `commonMain/.../features/details/components/DetailCastSection.kt`
- `commonMain/.../features/details/components/DetailTrailersSection.kt`
- `commonMain/.../features/details/components/DetailProductionSection.kt`
- `commonMain/.../features/details/components/DetailAdditionalInfoSection.kt`
- `commonMain/.../features/details/components/DetailCommentsSection.kt`
- `commonMain/.../features/details/components/EpisodeAvailabilityBadge.kt`
- `commonMain/.../features/details/components/RatingChip.kt`
- `commonMain/.../features/details/components/TrailerPlayerPopup.kt`
- `windowsDesktopMain/.../features/details/components/HeroTrailerPlayerSurface.desktop.kt`
- `nonWindowsDesktopMain/.../features/details/components/HeroTrailerPlayerSurface.desktop.kt`
- `desktopMain/.../features/details/MetaScreenSettingsStorage.desktop.kt`
- `desktopMain/.../features/details/SeasonViewModeStorage.desktop.kt`

### 4.1 Resolution & Enrichment Pipeline (`MetaDetailsRepository.kt`)

```mermaid
flowchart TD
    A["load(type, id)"] --> B{"ServerItemRef.parse(id)?"}
    B -- Yes --> C["ServerCatalog.details(ref) + ServerUserStateProjection"]
    B -- No --> D{"In-memory cachedMetaByRequestKey?"}
    D -- "Hit + matching settings fingerprint" --> E["Publish cachedMeta"]
    D -- Miss --> F["resolveMetaLookupId (tmdb: → IMDb via TmdbService, 5s timeout)"]
    F --> G["findReadyMetaManifests (10s wait for pending addons)"]
    G --> H{"Manifests found?"}
    H -- Yes --> I["resolveMetaFromManifests (for series, merges first meta w/ non-empty episodes)"]
    H -- No / All failed --> J["TmdbMetadataService.fetchStandaloneMeta (5s timeout)"]
    I --> K["MetaDetailsParser.parse + TmdbMetadataService.enrichMeta (5s timeout)"]
    J --> L["Publish baseMeta immediately"]
    K --> L
    L --> M["enrichForMetaScreen (Dispatchers.Default)"]
    M --> N["MdbListMetadataService.enrichMeta (5s timeout)"]
    N --> O["applyMoreLikeThisSource (SIMKL → TRAKT → TMDB)"]
    O --> P["Apply CustomPosterScreen.DETAILS + hideUnreleasedContent filter"]
```

- **Timeouts:** `FETCH_TIMEOUT_MS = 5_000L`, `METADATA_PROVIDER_READY_TIMEOUT_MS = 10_000L`, `TMDB_ENRICH_TIMEOUT_MS = 5_000L`, `MDBLIST_ENRICH_TIMEOUT_MS = 5_000L`.
- **Series multi-addon merge (`resolveMetaFromManifests`):** If the first addon returns series metadata with zero numbered episodes, keeps it as `preferred` and continues querying subsequent manifests until one returns videos, then overlays `videos`, `seasonPosters`, and `hasScheduledVideos` onto `preferred`.
- **Settings fingerprint invalidation:** Includes `mdblist` enabled/apiKey/providers/accountScope, `moreLikeThisSource`, `traktAuthMode`, `tmdb` enabled/useMoreLikeThis/language.
- **Deferred work:** `MetaDetailsScreen` waits `250ms` after `displayedMeta != null` before triggering Trakt comments, SeriesGraph IMDb episode ratings, hero trailer resolution, and dominant color extraction (`deferredMetaWorkAllowed`).
- **Embedded streams:** `MetaDetailsParser.embeddedStreams()` parses `video.streams[]`; `MetaDetailsRepository.findEmbeddedStreams(videoId)` checks direct ID match → `season:episode` match → prefix match → single/flat fallback.
- **Anime numbering support:** `MetaVideo` parses lenient `imdb_id` (`tt\d+`), `imdbSeason`, and `imdbEpisode` fields for anime catalogs that use absolute or custom season numbering.

### 4.2 Desktop Layout & Customizable Sections (`DesktopDetailHero.kt`, `MetaScreenSettingsRepository.kt`)

- Desktop layout activates when `isDesktop && screenMaxWidth >= 1000.dp`.
- **Backdrop modes (`MetaScreenBackgroundMode`):** `Normal`, `Cinematic` (blurred full-height backdrop with `featherArtwork` + scroll parallax), `DominantColor` (**Default** — blends extracted color with theme background via `dominantBackdropBlendColor`, `320ms` `animateColorAsState`).
  - Side fade stops: `0.0 -> solid`, `0.12 -> 0.98`, `0.34 -> overlayHeavy`, `0.62 -> overlayLight`, `0.86 -> subtle`, `1.0 -> Transparent`, plus radial bottom spread when aspect ratio `< 21/9`.
  - Wide viewport framing: if `aspectRatio > StandardDesktopViewportAspectRatio` (non-cinematic), constrains backdrop width via `expandingWideArtworkWidthDp` aligned right (`Crop` if `> WideDesktopViewportAspectRatio`, else `Fit`).
  - Scrolled overlay scrim fades to `maxAlpha = 0.86f` over `0.75 * heroHeightPx`.
- **Hero (`DesktopDetailHero`, `minHeight = 660.dp`, content `maxWidth = 760.dp`):**
  - Logo (`maxWidth = 560.dp`, `height = 120.dp`) or `displayLarge` title (`maxLines = 3`).
  - Meta row: Year line (`formatMetaReleaseLineForDetails`: movie → `YYYY`; ongoing TV → `YYYY -`; ended/cancelled TV → `YYYY - YYYY` or `YYYY`) · season count · runtime · age rating bordered badge · IMDb rating (when `!isMdbListActive && showOverallRatings`) · personal `RatingChip` (when provider rating available).
  - MDBList `DetailRatingsRow` (when `isMdbListActive && externalRatings.isNotEmpty()`, `maxWidth = 520.dp`).
  - Genres: up to 4 joined by `" • "`.
  - Synopsis: `ExpandableDescription` (`collapsedMaxLines = 4`).
  - Action buttons (`DetailActionButtons`, `height = 56.dp`, `maxWidth = 520.dp`): Primary pill (`Play` / `Resume` / `Watch Again` / `S#E#` / `Playback unavailable` / `Choose episodes`), expandable `...` icon menu (240ms rotation/width reveal) holding: Shuffle (pinned outside menu when `shuffleEnabled == true`!), Mark Watched/Unwatched, Add/Remove Library (long-press / right-click opens `TrackingListPickerDialog`). Desktop adds `400ms`-delayed `PlainTooltip` on icon buttons.
  - Top-left: `48.dp` translucent black (`alpha 0.34f`) back button. Top-right: mute button (when hero trailer active) + `FullscreenActionButton`.
- **10 Configurable Sections (`MetaScreenSectionKey`):** `ACTIONS`, `OVERVIEW` (owned by Desktop hero), `EPISODES`, `PRODUCTION`, `CAST`, `COMMENTS`, `TRAILERS`, `DETAILS`, `COLLECTION` (rendered **only** when `!hasEpisodes && hasCollectionSection`, i.e., **movies only**!), `MORE_LIKE_THIS`. Supports enable/disable, drag reorder, and tab grouping (`tabLayout = true`, max 3 sections per group; `EPISODES` in `List` mode cannot be tabbed).

### 4.3 Ratings Badges (`DetailMetaInfo.kt`, `RottenTomatoesRating.kt`, `RatingChip.kt`)

| Source Key | Display Name | Max / Format | Color Hex | Special Badge Logic |
|---|---|---|---|---|
| `imdb` | IMDb | 10.0 / `X.X` | `#F5C518` | Logo gated by `AppFeaturePolicy.imdbRatingLogoEnabled` (`true` on desktop) |
| `tmdb` | TMDB | 100 / whole int | `#01B4E4` | — |
| `tomatoes` | Rotten Tomatoes | 100 / `X%` | `#FA320A` | `isCertified && value >= 70` → `CERTIFIED_FRESH` (24dp icon); `>= 60` → `FRESH`; else `ROTTEN` |
| `audience` | Audience Score | 100 / `X%` | `#FA320A` | `isCertified && value >= 80` → `VERIFIED_HOT` (24dp icon); `>= 60` → `HOT`; else `STALE` |
| `metacritic` | Metacritic | 100 / whole int | `#FFCC33` | — |
| `trakt` | Trakt | 100 / whole int | `#ED1C24` | — |
| `letterboxd` | Letterboxd | 5.0 / `X.X` (`score / 20.0` if present) | `#00E054` | — |
| `mal` | MyAnimeList | 10.0 / `X.X` | `#2E51A2` | — |

- **Personal User Rating (`RatingChip.kt`):** Shows star icon + numeric rating (or `Rate`), animates a 144° twirl + 1.3× pop spring on change, opens `RatingSheet` (shared for series/movies and per-episode rating from action sheets).

### 4.4 Seasons, Episodes, Spoiler Blur, Progress & Episode Ratings (`DetailSeriesContent.kt`, `ImdbEpisodeRatingsRepository.kt`, `SeriesGraphApi.kt`, `EpisodeRatingsAlignment.kt`)

- **Sorting (`SeriesSeasonSupport.kt`):** Regular seasons sorted ascending; specials (`season == null || <= 0`) normalized to `0` and sorted **last** (`Int.MAX_VALUE`).
- **Season selector:** Shown when `seasons.size > 1`. Toggleable between `SeasonViewMode.Posters` (default, persisted in `nuvio_season_view_mode`) and `SeasonViewMode.Text` chips (auto-falls back to text if no season posters exist). Long-press / right-click on season opens `SeasonWatchedActionSheet` (toggle season watched, mark all previous seasons watched).
- **Episode card styles (`MetaEpisodeCardStyle`):**
  - `Horizontal` (default): Horizontal `ShelfRow` of overlay cards (`>=1300dp: 420×256.dp`, `>=1000dp: 384×236.dp`, `>=760dp: 340×212.dp`, else `296×184.dp`).
  - `List`: Lazy vertical rows inside `MetaDetailsScreen`'s `LazyColumn` (`>=1440dp: 200.dp` tall w/ `200.dp` left image, `>=1024dp: 180.dp`, `>=768dp: 160.dp`, else `120.dp`).
- **Episode metadata:** Episode badge (`S#E#` or file badge), localized title, overview, runtime, IMDb episode rating, formatted air date, `EpisodeAvailabilityBadge` (`UNAVAILABLE` brown `#CC5D4037` pill when `!available || isEpisodeReleaseAired == false`), `NuvioAnimatedEpisodeWatchedBadges` (watched checkmark + Simkl rewatch marker).
- **Progress bar:** Shown when `durationMs > 0 && !isCompleted` (`4.dp` height on Horizontal, `5.dp` on List).
- **Spoiler blur:** `isEpisodic && blurUnwatchedEpisodes && !isWatched` → `Modifier.blur(18.dp)` on thumbnail (also applied inside `NuvioPosterZoomActionOverlay`).
- **Watched toggles / Bulk episode actions:** Long-press / right-click on episode opens `NuvioPosterZoomActionOverlay` (or `EpisodeWatchedActionSheet` when no zoom anchor):
  - Mark episode watched / unwatched (hidden while a recorded Simkl rewatch owns the episode)
  - Mark / unmark rewatched (Simkl only, via `EpisodeRewatchActions`)
  - Mark all previous released episodes watched / unwatched
  - Mark entire season watched / unwatched
  - `Play manually` (only when `StreamAutoPlayPolicy.isEffectivelyEnabled`)
- **Episode IMDb Ratings (`SeriesGraphApi.kt`, `ImdbEpisodeRatingsRepository.kt`, `EpisodeRatingsAlignment.kt`):**
  - Endpoint: `GET ${ImdbEpisodeRatingsConfig.IMDB_RATINGS_API_BASE_URL}/api/shows/{tmdbId}/season-ratings` (note: only called when `tmdbId != null`; `imdbId` is used for cache keying if present, otherwise `tmdb:$tmdbId`).
  - Cache TTL: `30 minutes` (`30L * 60L * 1000L`), in-flight deduplication via `Deferred`.
  - Visibility enum (`EpisodeRatingsVisibility`): `SHOW_ALL`, `HIDE_EPISODES`, `HIDE_UNWATCHED_EPISODES`.
  - **Anime/mismatched-season alignment (`alignEpisodeRatings`):** If season sets match → direct `(S, E)` lookup. Else if aired episode counts match → positional zip. Else matches by air date (`day`, `day - 1`, or `day + 1`) when same-day counts match!

### 4.5 Cast, Production, Comments, Related, External Links & Collections

- **Cast (`DetailCastSection.kt`):** Circular avatars (`>=1200dp: 100.dp`, `>=840dp: 90.dp`, `>=600dp: 85.dp`, else `80.dp`), name + character/role below, shared element transition key (`castAvatarSharedTransitionKey`). Clicking opens `PersonDetailScreen` (only if `tmdbId > 0`).
- **Production / Networks (`DetailProductionSection.kt`):** Up to 6 chips (`#E6F5F5F5` light pill bg, dark text `#333333`). Shows `networks` for series (falling back to `productionCompanies`), `productionCompanies` for movies (logo-only filter when any have logos). Clicking opens `TmdbEntityBrowseScreen` if `tmdbId != null`.
- **Comments (`DetailCommentsSection.kt`):** Trakt-only (`commentsEnabled && TraktAuthRepository == CONNECTED` for movies/series, excluding anime). Horizontal cards (`340×210.dp` tablet/desktop), infinite-loads next page at `totalItems - 3`. Spoiler comments display warning text until opened in `CommentDetailSheet`.
- **Additional Info (`DetailAdditionalInfoSection.kt`):** Key/value rows (`maxWidth = 720.dp` on desktop) for Status, Release Info, Runtime, Certification, Origin Country, Original Language (uppercase).
- **Related / More Like This (`MetaDetailsRepository.kt:381-443`):** Priority order: **Simkl** (if selected & authenticated) → **Trakt** (if selected & authenticated) → **TMDB** (if `tmdbSettings.enabled && useMoreLikeThis`). Displays powered-by source label.
- **External links / website / awards:** **NOT rendered in UI.** `MetaDetailsParser.kt` parses `links` strictly to extract cast/director/writer names; `website` and `awards` exist on `MetaDetails` with zero UI consumers in `features/details/`.

### 4.6 Person Detail & Entity Browse Screens

- **`PersonDetailScreen.kt`:**
  - Wide layout (`>= 900.dp`): fixed `392.dp` left identity sidebar (148dp avatar inside 162dp halo, name, born/died/age, place of birth, credits count/since year, expandable bio 12 lines) + 1dp divider + scrollable right pane with 3 `DetailPosterRailSection` rails (**Popular** sorted by `popularity`, **Latest** `rawReleaseDate <= today` desc, **Upcoming** `rawReleaseDate > today` asc).
  - **Bug in reference source (`PersonDetailScreen.kt:1272-1275`):** When `deathday` is null, `calculateAge` uses a hardcoded date (`2026-04-03`) instead of `CurrentDateProvider.todayIsoDate()`. Rebuild should use real current date.
- **`TmdbEntityBrowseScreen.kt`:**
  - Wide layout (`>= 900.dp`): fixed `392.dp` left sidebar (COMPANY/NETWORK uppercase badge, white-backed logo box `184×104.dp` or initials box, country, headquarters, catalog count, description) + scrollable rails (`Popular`, `Top Rated` with `vote_count.gte = 200`, `Recent`, max 20 items per rail; Networks query TV only, Companies query preferred media type first).

### 4.7 Trailers — Inline/Popup & Windows vs. Non-Windows Differences

- **Trailer selection (`HeroTrailerSelector.kt`):** Filters to `url != null || (site == "YouTube" && key.isNotBlank())`, dedupes by `key`, ranks by: `fromTmdb` > `url != null` > priority (`!isSeries && Trailer && official = 70` down to `0`) > `publishedAt` > `size` > `name`.
- **Trailers Section (`DetailTrailersSection.kt`):** Category dropdown (Trailer, Teaser, etc., with counts), horizontal 16:9 cards (`>=1200dp: 280.dp`, YouTube thumbnail `https://img.youtube.com/vi/${key}/hqdefault.jpg` fallback).
- **Popup (`TrailerPlayerPopup.kt`):** Opens `NuvioModalBottomSheet` (`16:9` `TrailerPlayer`) with Close + Fullscreen toggle (releases player cleanly before swapping presentation between sheet and `FullscreenPlayerDialog` / `LockPlayerToLandscape`).
- **Hero inline trailer (`MetaDetailsScreen.kt:790-835`):** Auto-plays when `AppFeaturePolicy.heroTrailerPlaybackSupported && IN_APP && metaScreenSettings.heroTrailerPlayback && deferredMetaWorkAllowed && !isHeroCollapsed`. Muted state shared via `HeroTrailerAudioState` (default `true`).
- **Windows vs. Non-Windows Desktop Surface Split:**

| Aspect | `windowsDesktopMain` | `nonWindowsDesktopMain` |
|---|---|---|
| File | `windowsDesktopMain/.../HeroTrailerPlayerSurface.desktop.kt` | `nonWindowsDesktopMain/.../HeroTrailerPlayerSurface.desktop.kt` |
| Player backend | Custom `NativeMpvSurfacePlayer` (`LibMpv.kt`) | `io.github.kdroidfilter.composemediaplayer.VideoPlayerSurface` (`rememberVideoPlayerState()`) |
| Rendering mechanism | Draws decoded `ImageBitmap` frame directly onto Compose `Canvas`, invalidated via `player.frameTick.intValue` | Native `VideoPlayerSurface` composable |
| Transition / open | `animateFloatAsState` alpha `tween(300)` when `playWhenReady` | Opens with `InitialPlayerState.PAUSE`, waits up to `12_000L` ms for `hasMedia \|\| error != null` |
| Fill-frame crop | Handled inside `NativeMpvSurfacePlayer(..., fillFrame)` | `ContentScale.Crop` + `graphicsLayer { scaleX = 1.35f; scaleY = 1.35f }` (`TrailerFillFrameScale`) |
| Separate audio URI | Passed as `audioUrl` to `NativeMpvSurfacePlayer` | Passed as `audioUri` to `player.openUri(uri, audioUri, ...)` |
| Seeking start pos | `startPositionMillis` passed into constructor | Normalized seek `(startPositionMillis / (duration * 1000)) * 1000f` after open |

### 4.8 Stream Picker Launch Flow (`MetaDetailsScreen.kt:892-1045`)

- Primary button checks `playbackAvailability.canPlay(type, primaryVideoId, parentMetaId, season, episode)`.
- **Movies / single-video items:** `movieLikePlayLabel` returns `Resume` (if unfinished progress), `Watch Again` (if watched), else `Play`. Calls `onPlay(type, meta.id, meta.id, type, name, logo, poster, background, null, null, null, null, description, movieProgress?.lastPositionMs)`.
- **Series:** Resolves target episode via: (1) Shuffle override if `shuffleSettings.enabled`, else (2) `seriesPrimaryAction` (respecting active Simkl `rewatchRun`, `upNextFromFurthestEpisode`, `showUnairedNextUp`, `excludedNextUpSeasons`, `allowRewatch = true`). Uses `video.id` (falling back to `buildPlaybackVideoId`).
- **Manual stream picker:** When `StreamAutoPlayPolicy.isEffectivelyEnabled(playerSettingsUiState)`, long-press / right-click on primary CTA or episode cards (or `"Play manually"` in episode action menu) invokes `onPlayManually(...)` with identical payload to bypass autoplay.

---

## 5. Library & Collections

### 5.1 Library (`features/library/`)

**Files:** `LibraryModels.kt`, `LibraryDisplaySettings.kt`, `LibraryRepository.kt`, `LibraryScreen.kt` (1424 lines), `LibrarySavedContent.kt`, `LibraryStatusTabs.kt`, `LibraryStatusRules.kt`, `LibraryStatusAutomation.kt`, `LibraryListEditor.kt`, `LibraryListManagementDialog.kt`, `sync/SupabaseLibrarySyncAdapter.kt`, `desktopMain/.../LibraryStorage.desktop.kt`, `LibraryDisplaySettingsStorage.desktop.kt`, `LibraryClock.desktop.kt`.

- **Top-level view switch (`LibraryViewMode`):**
  1. **`Saved`** — Local or active remote tracking provider (`LOCAL`, `TRAKT`, `SIMKL`, `MDBLIST`, chosen in tracking settings).
  2. **`Cloud`** — Debrid cloud library (`CloudLibraryRepository`), with Provider dropdown, Type dropdown (`Torrent`, `Usenet`, `WebDownload`, `File`), Refresh button, local filename/title search field, and `CloudLibraryFilePicker` for multi-file items.
  3. **`Servers`** — Shown only when `serversUiState.connections.any { it.enabled }`. Renders media server shelves.
- **Header actions:** Manage Lists (`LibraryListManagementButton` when provider supports `listManager`), Layout toggle (`HORIZONTAL` shelves ↔ `VERTICAL` grid), Calendar button, Downloads button.
- **Local Library Status Tabs (`LibraryStatusTabs.kt`):**
  - `All` (`local:all`, added in Vertical mode for Local only) + 5 `TrackingListStatus` tabs: `WATCHING` (series only), `PLAN_TO_WATCH` (watchlist kind), `ON_HOLD` (series only), `COMPLETED`, `DROPPED`.
  - **Automatic status transitions (`LibraryStatusAutomation.kt`, `LibraryStatusRules.kt`):** Debounced `1_500L` ms across local library + progress + watched + `fullyWatchedSeriesKeys`. Movies move to `COMPLETED` when `lastCompletedAt >= lastPlayedAt`; series move to `COMPLETED` when `isSeriesFullyWatched`, else `WATCHING` on play activity. Only advances if `lastActivityAt > statusUpdatedAt` (or `+1ms` tiebreak for `WATCHING -> COMPLETED`).
- **Sorting (`LibrarySortOption`):**
  - `LOCAL`: `ADDED_DESC`, `ADDED_ASC`, `TITLE_ASC`, `TITLE_DESC` (strips leading `the|an|a `).
  - `TRAKT` / `SIMKL`: adds `DEFAULT` (provider rank order); hides `RELEASED_*`.
  - `MDBLIST`: offers all 7 including `RELEASED_DESC`, `RELEASED_ASC` (server-side order fetched via `MdbListLibrarySorter`).
- **Filtering (`LibrarySavedControls`, Vertical mode only):**
  - Row 1: List/Section dropdown, Type dropdown (with counts: `movie`, `series`, `tv`, `show`, `anime`), Sort dropdown.
  - Row 2 (faceted counts recalculated cross-dimensionally): **Genre**, **Year**, **Watched** (`ALL` / `WATCHED` / `UNWATCHED`).
- **Horizontal mode:** Shelves capped at `LIBRARY_SECTION_PREVIEW_LIMIT = 18`, with `View All` opening `CatalogTarget.Library`. Uses `LibraryDisintegrationHolder` for removal animation.
- **Custom List Management (`LibraryListManagementDialog.kt`, `LibraryListEditor.kt`):** Create / Edit / Delete personal lists (name, optional description if provider supports, privacy radio: `PRIVATE`, `PUBLIC`, `LINK`, `FRIENDS` per provider `capabilities`). MDBList supports `PRIVATE`/`PUBLIC` and no description edits.
- **Sync (`SupabaseLibrarySyncAdapter.kt`):**
  - Snapshot pagination (`sync_pull_library` + `sync_get_library_delta_cursor`), incremental deltas (`sync_pull_library_delta`), push upserts/deletes in batches of `libraryMutationBatchSize = 500` (`sync_push_library_items`, `sync_delete_library_items`) with `500ms` debounce. Server items (`ServerItemRef.isServerId`) are never pushed to Supabase or remote tracking providers.
- **Bulk actions:** **None in `LibraryScreen`** (no multi-select mode). Bulk operations exist only for episodes/seasons inside `MetaDetailsScreen` (mark previous/season watched).

### 5.2 Collections (`features/collection/`)

**Files:** `CollectionModels.kt`, `CollectionRepository.kt`, `CollectionSyncService.kt`, `CollectionManagementScreen.kt`, `CollectionEditorRepository.kt`, `CollectionEditorScreen.kt` (2490 lines), `FolderDetailRepository.kt`, `FolderDetailScreen.kt` (666 lines), `TmdbCollectionSourceResolver.kt` (720 lines).

- **Data model (`CollectionModels.kt`):**
  - `Collection`: `id` (UUID), `title`, `backdropImageUrl?`, `pinToTop` (`Boolean`), `viewMode` (`TABBED_GRID` | `ROWS` | `FOLLOW_LAYOUT`), `showAllTab` (`Boolean = true`), `folders: List<CollectionFolder>`.
  - `CollectionFolder`: `id`, `title`, `coverImageUrl?`, `focusGifUrl?`, `focusGifEnabled`, `@Transient mobileFocusGifEnabled`, `coverEmoji?`, `tileShape` (`poster` | `landscape` / `wide` | `square`), `hideTitle`, `sources: List<CollectionSource>` (legacy `catalogSources` fallback), `heroBackdropUrl?`, `heroVideoUrl?`, `titleLogoUrl?`.
  - `CollectionSource`: `provider` (`"addon"` | `"tmdb"` | `"trakt"`), addon fields (`addonId`, `type`, `catalogId`, `genre`), TMDB fields (`tmdbSourceType`: `LIST|COLLECTION|COMPANY|NETWORK|DISCOVER|PERSON|DIRECTOR`, `tmdbId`, `mediaType`, `sortBy`, `filters: TmdbCollectionFilters`), Trakt fields (`traktListId`, `mediaType`, `sortBy`, `sortHow`).
- **TMDB Collection Discover Filters (`TmdbCollectionFilters`):** `withGenres`, `withoutGenres`, `releaseDateGte`, `releaseDateLte`, `voteAverageGte`, `voteAverageLte`, `voteCountGte`, `withOriginalLanguage`, `withOriginCountry`, `withKeywords`, `withoutKeywords`, `withCompanies`, `withoutCompanies`, `withNetworks`, `year`, `watchRegion` (defaults `"US"` when watch providers set), `withWatchProviders`, `withoutWatchProviders` (auto-adds `with_watch_monetization_types = flatrate|free|ads|rent|buy`).
- **TMDB Presets (`TmdbCollectionSourceResolver.presets()`):** Marvel Studios (420), Walt Disney Pictures (2), Pixar (3), Lucasfilm (1), Warner Bros. (174), Netflix (213), HBO (49), Disney+ (2739), Prime Video (1024), Hulu (453), Apple TV+ (2552).
- **TMDB Search helpers (editor-only):** `search/company`, `search/collection`, `search/keyword`, `genre/movie/list`, `genre/tv/list`.
- **Trakt Public Lists (`CollectionEditorRepository`):** ID/URL import + search + trending/popular lists; sorts: `rank|added|title|released|runtime|popularity|percentage|votes` × `asc|desc`.
- **Folder Detail View (`FolderDetailScreen.kt`, `FolderDetailRepository.kt`):**
  - Desktop renders full-bleed `coverImageUrl` blurred `28.dp` (`alpha = 0.72f`, `scale = 1.06f`) behind vertical gradient scrim (`0.50 -> 0.72 -> 0.88`).
  - `TABBED_GRID`: `ScrollableTabRow` (prepends `"All"` tab doing round-robin merge when `showAllTab && sources.size > 1`), `GridCells.FixedSize(basePosterWidthDp)`, loads more at `totalItemsCount - 6`, desktop hover previews + scrollbar.
  - `ROWS` / `FOLLOW_LAYOUT`: `LazyColumn` of `HomeCatalogRowSection` rows with View All opening `CatalogTarget.CollectionSource` or `CatalogTarget.Addon`.
- **Management & Sync:**
  - Drag-to-reorder collections (`sh.calvin.reorderable`), JSON copy/export & paste/import with validation (`validateImportModel`, preserves unknown JSON fields via `CollectionJsonPreserver`).
  - Synced per profile via Supabase RPCs `sync_pull_collections` / `sync_push_collections` (`PUSH_DEBOUNCE_MS = 1500L` on local change flow, `500ms` on explicit `triggerPush()`).

---

## 6. Calendar & Episode Release Notifications

**Files:**
- `commonMain/.../features/calendar/CalendarModels.kt`
- `commonMain/.../features/calendar/CalendarRepository.kt`
- `commonMain/.../features/calendar/CalendarTargets.kt`
- `commonMain/.../features/calendar/CalendarSchedule.kt`
- `commonMain/.../features/calendar/CalendarPolicy.kt`
- `commonMain/.../features/calendar/CalendarPremieres.kt`
- `commonMain/.../features/calendar/CalendarDays.kt`
- `commonMain/.../features/calendar/CalendarSnapshot.kt`
- `commonMain/.../features/calendar/CalendarSync.kt`
- `commonMain/.../features/calendar/CalendarScreen.kt`
- `commonMain/.../features/calendar/CalendarWideLayout.kt`
- `commonMain/.../features/calendar/CalendarMonthPanel.kt`
- `commonMain/.../features/calendar/CalendarAgendaContent.kt`
- `commonMain/.../features/calendar/CalendarEpisodeCard.kt`
- `commonMain/.../features/calendar/CalendarEpisodeRow.kt`
- `commonMain/.../features/calendar/CalendarDateText.kt`
- `commonMain/.../core/time/EpisodeReleaseDateParser.kt`
- `commonMain/.../features/notifications/EpisodeReleaseNotificationsRepository.kt`
- `desktopMain/.../features/calendar/CalendarStorage.desktop.kt`

### 6.1 Sources & Target Selection (Series Only — NO Movies)

- **Does NOT call Trakt/Simkl calendar endpoints.** Targets come strictly from local/synced `LibraryRepository` + `WatchProgressRepository` + `WatchedRepository` (read-only MDBList dynamic/external/liked lists excluded via `isFollowedList()`; `DROPPED` and `ON_HOLD` shows excluded; server IDs excluded; sibling IDs deduplicated via `WatchProgressRepository.showIdSiblings()`).
- **Priority order (`CalendarTargets.kt`):**
  1. Progress/watch history in last `90 days` (`CALENDAR_RECENT_PROGRESS_MS`), most recent first
  2. Active library series ordered by rank (`WATCHING=0`, unstatused=`1`, `PLAN_TO_WATCH=2`, other=`3`), then `savedAtEpochMs` desc
  3. Older watch history
  4. Completed library series
- **Limits:** `CALENDAR_MAX_TARGETS = 150` + any items past 150 that already have upcoming episodes in snapshot or CW Next Up cache. Plus `CALENDAR_MAX_PREMIERE_CANDIDATES = 50` unwatched library series from `currentYear - 1` or newer for premiere tracking.
- **Schedule fetching (`CalendarSchedule.kt`):** Calls `MetaDetailsRepository.fetch(type = normalizeSeriesType(contentType), id = contentId, cacheResult = false)` (addon meta + TMDB fallback). Keeps only `season > 0 && episode > 0 && released.isNotBlank()`.
- **Concurrency:** `CALENDAR_FETCH_CONCURRENCY = 3`, `CALENDAR_FETCH_BATCH_SIZE = 6`.

### 6.2 Retention, Refresh Policy & Supabase Sync

| Constant | Value | Meaning |
|---|---|---|
| `CALENDAR_MAX_EPISODES` | `60` | Per-series episode cap (balanced: ≥30 upcoming when available) |
| `CALENDAR_PAST_WINDOW_MS` | `62 days` | Trim cutoff before now |
| `CALENDAR_STALE_MS` | `60 days` | Prune untracked series older than 60d |
| `CALENDAR_AFTER_AIR_MS` | `3 hours` | Refresh 3h after next upcoming episode airs |
| `CALENDAR_MAX_WAIT_MS` | `7 days` | Max wait between refreshes for airing/upcoming shows |
| `CALENDAR_AIRING_RECHECK_MS` | `2 days` | Recheck if latest aired within 14d |
| `CALENDAR_IDLE_RECHECK_MS` | `14 days` | No dated episodes |
| `CALENDAR_ENDED_RECHECK_MS` | `30 days` | Only older episodes exist |
| Failure retry | `30 min` → exponential `shl shift` (max `24h`) | Per-series retry backoff |
| `CALENDAR_PULL_OVERLAP_MS` | `120_000L` (2m) | Cursor overlap for `sync_pull_calendar_series` |
| `CALENDAR_PUSH_BATCH_SIZE` | `100` | Batch size for `sync_push_calendar_series` |

### 6.3 Views & Desktop Layouts

- **Date window:** Agenda lists `today - 7 days` (`CALENDAR_PAST_DAYS`) through `today + 120 days` (`CALENDAR_FUTURE_DAYS`). Month navigation spans `currentMonth - 1` through `max(currentMonth + 1, lastDataMonth)`.
- **Deduplication key:** `"${name.lowercase()}|$season|$episode|$released"`.
- **Two view modes (`CalendarViewMode`, persisted in `nuvio_calendar`):**
  1. **`MONTH`:** Wide layout (`min(w, h) >= 600.dp && (landscape || AGENDA)`): Left `MonthPanel` (42-cell 6×7 grid, empty leading/trailing weeks filtered, `firstDayOfWeek()` locale-aware, `background ?: poster` when cell is wide, `+N` overflow pill, Today accent badge) + Right `320.dp` `DayList` panel (`NuvioTokens.Radius.xl`).
  2. **`AGENDA`:** Wide layout renders vertical `LazyColumn` of days, each with `64.dp` `DateBadge` + horizontal `LazyRow` of `CalendarEpisodeCard` (16:9 landscape, spoiler blur if `blurUnwatchedEpisodes && key !in watchedKeys`, status badge: `Premiere` `#7C3AED`, `New Season` `#B45309`, air-date countdown). Phone/compact uses pinned `52.dp` `DateBadge` + `CalendarEpisodeRow`.

### 6.4 Timezone Handling (`EpisodeReleaseDateParser.kt`)

- Plain ISO date (`YYYY-MM-DD`): **no timezone conversion**; preserved as supplied calendar date; epoch instant = **midnight UTC**.
- Zoned ISO datetime (`...Z` or `±HH:MM` / `±HHMM`): exact UTC instant; converted to viewer's **local calendar date** via `EpisodeReleaseDatePlatform.localIsoDateAtEpochMs(epochMs)`.
- Naive local ISO datetime (no zone suffix): interpreted directly in viewer's local timezone via `localDateTimeToEpochMs(...)`; calendar date = first 10 chars.
- Embedded ISO date fallback: regex `(?<!\d)\d{4}-\d{2}-\d{2}(?!\d)` at midnight UTC.
- `calendarToday()` uses viewer's local ISO date (falling back to `nowMs.floorDiv(CALENDAR_DAY_MS)`).

### 6.5 Reminders / Notifications

- `EpisodeReleaseNotificationsRepository` subscribes to `CalendarRepository.refreshOnTargetChanges()` and `CalendarRepository.completedRefreshes` to schedule upcoming episode notifications from `CalendarRepository.series`.
- **On Desktop:** `AppFeaturePolicy.notificationsEnabled = false` (`AppFeaturePolicy.desktop.kt:9`), so OS release notifications are disabled on desktop builds.

---

## 7. Shuffle / Random Episode Picker

**Files:** `commonMain/.../features/shuffle/{EpisodeShuffle,EpisodeShuffleRepository,EpisodeShuffleSheet,RandomEpisodePicker,ShuffleBadge,ShuffleEpisodeState}.kt`, `desktopMain/.../features/shuffle/EpisodeShuffleStorage.desktop.kt`.

- **Scope:** Per-series **Random Episode Picker** only (types: `"series"`, `"tv"`, `"show"`, `"tvshow"`). Feature-gated by `EpisodeShuffleProfile.available` (default `false`, persisted per profile in `episode_shuffle`).
- **Filter Criteria (`RandomEpisodePicker.kt`):**
  1. Regular numbered episodes only: `(season ?: 0) > 0 && (episode ?: 0) > 0 && id.isNotBlank()`.
  2. Excludes unavailable future seasons (`filterUnavailableFutureSeasons(todayIsoDate)`).
  3. Released only (`isReleasedBy(todayIsoDate)`).
  4. Dedupes by `(season, episode)` and `id`.
  5. `includeWatched == false`: excludes any episode in `watchedKeys` or `episodeProgress` where `isEffectivelyCompleted == true`.
  6. Excludes `current` playing episode when advancing.
- **Anti-repeat bag (`EpisodeShuffle.kt`):** LRU cache of up to **96** `Session` entries keyed by `(profileId, contentId, surface: DETAIL|HOME|PLAYBACK, includeWatched)`. Tracks `shownIds` and `lastPickedId`; resets pool when exhausted while avoiding repeating `lastPickedId` if pool size > 1.
- **UX / Animation:** **No shuffle/spin animation.** Opens `EpisodeShuffleSheet` (`fullHeight = true` modal bottom sheet):
  - Step 1: Choose mode — `Unwatched only` (disabled if `unwatchedCount == 0`, shows caught-up text) or `Include watched`.
  - Step 2 (preview): 16:9 thumbnail (hidden with `VisibilityOff` icon + placeholder if `blurUnwatchedEpisodes && !watched`), watched/unwatched badge, `S#E#`, title, overview (`maxLines = 4`).
  - Actions: Primary `Play episode` / `Resume` (or `Starting...` / `Playback unavailable`), `Shuffle again` (if count > 1), `Play manually`, `Start from beginning` (if resumable).
- **Launch & Persistence:** Selecting Play persists `EpisodeShuffleSettings(enabled = true, includeWatched)` per show, clears cached selections across all 3 surfaces, dismisses sheet, and triggers `onPlay` / `onPlayManually` / `onStartFromBeginning`. While enabled, Detail primary button pins an active Shuffle toggle button outside the `...` menu, and Home CW displays the shuffled episode with `ShuffleBadge`.

---

## 8. TMDB API Contracts, Enrichment Pipeline & Caching

**Files:**
- `commonMain/.../features/tmdb/TmdbSettings.kt`
- `commonMain/.../features/tmdb/TmdbSettingsRepository.kt`
- `commonMain/.../features/tmdb/TmdbService.kt`
- `commonMain/.../features/tmdb/TmdbAgeRatings.kt`
- `commonMain/.../features/tmdb/TmdbImages.kt`
- `commonMain/.../features/tmdb/TmdbImageUrls.kt`
- `commonMain/.../features/tmdb/TmdbMetadataService.kt` (2267 lines)
- `commonMain/.../features/collection/TmdbCollectionSourceResolver.kt`
- `desktopMain/.../features/tmdb/TmdbSettingsStorage.desktop.kt`

### 8.1 Configuration & Settings (`TmdbSettings`, `TmdbSettingsRepository`)

- Base URL: `https://api.themoviedb.org/3/` (query auth: `api_key=<effectiveApiKey>`). Image CDN: `https://image.tmdb.org/t/p/{size}{path}`.
- `effectiveApiKey() = snapshot().apiKey.ifBlank { TmdbConfig.API_KEY }` (note: custom `apiKey` is **excluded** from `TmdbSettingsStorage.exportToSyncPayload()`, synced separately via `ProviderCredentialSync`).
- **12 Boolean toggles** (all default `true`, except master `enabled = false`): `useTrailers`, `useArtwork`, `useBasicInfo`, `useDetails`, `useCredits`, `useProductions`, `useNetworks`, `useEpisodes`, `useSeasonPosters`, `useMoreLikeThis`, `useCollections` + `language = "en"` (normalized `xx-YY`, `es-419 -> es-MX`).
- Changing `apiKey` clears `MetaDetailsRepository` and `ContinueWatchingEnrichmentCache`.

### 8.2 Complete TMDB Endpoint Inventory

| Endpoint | Query Params | Consumer | Purpose |
|---|---|---|---|
| `find/{imdbId}` | `external_source=imdb_id` | `TmdbService` | IMDb → TMDB ID lookup |
| `find/{tvdbId}` | `external_source=tvdb_id` | `TmdbMdbListEpisodes` | TVDB → TMDB TV ID lookup |
| `{movie\|tv}/{id}/external_ids` | — | `TmdbService` | TMDB → IMDb ID lookup |
| `{movie\|tv}/{id}` | `language` | `TmdbMetadataService`, `TmdbMdbListEpisodes` | Details, genres, runtime, status, collection ref, `number_of_seasons` |
| `movie/{id}/credits` | `language` (fallback `en-US`) | `TmdbMetadataService` | Cast & crew |
| `tv/{id}/aggregate_credits` | `language` | `TmdbMetadataService` | Aggregate TV cast/crew (first role character, flattened jobs) |
| `{movie\|tv}/{id}/images` | `include_image_language` (`lang,lang-REG,en,null`) | `TmdbMetadataService` | Localized logos (`w500`) & backdrops (`w1280`) |
| `movie/{id}/release_dates` | — | `TmdbMetadataService` | Certification by preferred region (`lang region → US → GB → any`) |
| `tv/{id}/content_ratings` | — | `TmdbMetadataService` | TV rating by preferred region |
| `{movie\|tv}/{id}/recommendations` | `language` | `TmdbMetadataService` | More Like This (capped at `12`) |
| `{movie\|tv}/{id}/videos` | `language` | `TmdbMetadataService` | Primary YouTube trailers |
| `tv/{id}/season/{s}/videos` | `language` | `TmdbMetadataService` | Per-season YouTube trailers (`1..numberOfSeasons`) |
| `tv/{id}/season/{s}` | `language` (`en-US` for mapping) | `TmdbMetadataService`, `TmdbMdbListEpisodes` | Episode titles, overviews, stills (`w500`), runtimes, season poster |
| `collection/{id}` | `language` | `TmdbMetadataService`, `TmdbCollectionSourceResolver` | Franchise collection parts (sorted by `release_date` asc in Details) |
| `list/{id}` | `language`, `page` | `TmdbCollectionSourceResolver` | TMDB list import/resolve |
| `person/{id}` | `language` (fallback `en`) | `TmdbMetadataService`, `TmdbCollectionSourceResolver` | Bio, birthday/deathday, birth place, profile photo (`w500`) |
| `person/{id}/combined_credits` | `language` (fallback `en`) | `TmdbMetadataService`, `TmdbCollectionSourceResolver` | Cast/crew filmography (filters talk show genre `10767` guest appearances unless character matches `(co-?)?host(s|ess)?`) |
| `company/{id}` | — | `TmdbMetadataService`, `TmdbCollectionSourceResolver` | Production company header |
| `network/{id}` | — | `TmdbMetadataService`, `TmdbCollectionSourceResolver` | TV network header |
| `discover/movie`, `discover/tv` | `language`, `page`, `sort_by`, `with_companies`, `with_networks`, `with_genres`, `without_genres`, `vote_count.gte`, `vote_average.*`, `with_original_language`, `with_origin_country`, `with_keywords`, `with_watch_providers`, `watch_region`, `with_watch_monetization_types`, `year`/`first_air_date_year`, date bounds | `TmdbMetadataService`, `TmdbCollectionSourceResolver` | Entity Browse rails (top-rated floor `200`, max `20`) & Collection Discover |
| `search/company`, `search/collection`, `search/keyword` | `query` (+ `language` for collection) | `TmdbCollectionSourceResolver` | Collection Editor pickers only |
| `genre/movie/list`, `genre/tv/list` | `language` | `TmdbCollectionSourceResolver` | Genre ID→name lookup |

### 8.3 Image Sizes, Localization & Enrichment Rules

- **Image sizes:** Logos `w500`, Posters `w500` (fallback backdrop `w780`), Backdrops `w1280` (upgraded to `original` on desktop heroes via `originalTmdbImageUrl`), Company/Network chip logos `w300`, Entity/Person headers `w500`, Episode stills & season posters `w500`.
- **CJK Fallback:** For non-`ja`/`ko`/`zh` UI languages, detects Hiragana/Katakana/CJK/Hangul characters; fetches English person/credits/discover fallback if original name is also CJK or missing.
- **Age rating region defaults (`TmdbAgeRatings.kt`):** Maps 37 language codes to default region (e.g., `ar -> SA`, `fr -> FR`, `pt -> PT`, `de -> DE`), always appending `US` then `GB`.
- **Enrichment precedence (`applyEnrichment`):**
  - Artwork/basicInfo/details/credits overwrite addon fields when TMDB returns non-null (except `imdbRating`, which keeps addon's rating if non-blank!).
  - **Episodes:** Keeps addon `released` date verbatim (`released = video.released`) while replacing title/overview/thumbnail/runtime/seasonPoster!
  - **Writers:** `buildWriters` returns `emptyList()` whenever `directors` (or TV `created_by`) is non-empty.
  - **Trailers:** Prepends TMDB trailers ahead of addon trailers, deduped by `key`.
  - **Collection items:** Uses `PosterShape.Landscape` (`w780` backdrop fallback `w500` poster).

### 8.4 Rate Limits & Caching

- **Rate limiting:** **None** on HTTP client (`httpGetText` directly, no 429 handling, no retry/backoff). Concurrency caps exist only for:
  - `backdropRequests = Semaphore(4)` (`TmdbMetadataService.kt:58`)
  - `TMDB_SEASON_REQUEST_CONCURRENCY = 4` (`MdbListEpisodeMappingService.kt:169`)
- **Caches (all in-memory, NO TTL, NO disk persistence):**
  - `enrichmentCache` (synchronized map, key `tmdbId:mediaType:lang`)
  - `episodeCache` (unbounded, key `tmdbId:sortedSeasons:lang`)
  - `moreLikeThisCache`, `collectionCache`, `trailerCache`, `personCache`, `entityBrowseCache`, `entityHeaderCache`, `entityRailCache` (**unsynchronized** `mutableMapOf` — risk under concurrent coroutines in rebuild, should use Mutex/LRU!)
  - `backdropCache` (`linkedMapOf`, `Mutex`, FIFO cap **256** entries)
  - `TmdbService.imdbToTmdbCache` & `tmdbToImdbCache` (`Mutex`, unbounded)

---

## 9. MDBList API Contracts, Ratings, OAuth & Sync Engine

**Files:** `MdbListSettings.kt`, `MdbListSettingsRepository.kt`, `MdbListMetadataService.kt`, `MdbListRatingsClient.kt`, `MdbListRatingsDecoder.kt`, `MdbListRatingsRepository.kt`, `RottenTomatoesRating.kt`, `MdbListApiClient.kt`, `MdbListHttpClient.kt`, `MdbListHttpModels.kt`, `MdbListNetworkEngine.kt`, `MdbListAuthRepository.kt`, `MdbListAuthModels.kt`, `MdbListLibraryModels.kt`, `MdbListLibraryRemote.kt`, `MdbListLibraryWriter.kt`, `MdbListLibrarySorter.kt`, `MdbListSyncModels.kt`, `MdbListSyncRemote.kt`, `MdbListSyncEngine.kt`, `MdbListSyncRepository.kt`, `MdbListScrobbleService.kt`, `MdbListHistoryService.kt`, `MdbListUserRatings.kt`, `MdbListEpisodeMappingService.kt`, `MdbListTracker.kt`.

### 9.1 Auth Modes & Credentials

1. **API Key mode** (`MdbListRatingsCredential.ApiKey`): Used for ratings enrichment only (`?apikey=...`). Changing API key calls `MdbListMetadataService.clearCache()`.
2. **OAuth Device Flow** (`MdbListAuthRepository.kt`): `https://api.mdblist.com` with `Authorization: Bearer <token>`, `scope = "write"`, verification host strictly locked to `https://mdblist.com:443`.
   - `POST /oauth/device-authorization/` (form: `scope=write`, `client_id`)
   - `POST /oauth/token/` (device polling `urn:ietf:params:oauth:grant-type:device_code`; handles `authorization_pending`, `slow_down` `+5s`, `access_denied`, `expired_token`)
   - `POST /oauth/token/` (`grant_type=refresh_token`, proactively refreshed when `<= 60_000L` ms remaining, reactive single retry on `401`)
   - `POST /oauth/revoke_token/` (disconnect)
- Ratings enrichment supports either API key or connected OAuth account (`apiKey` takes precedence).

### 9.2 Complete MDBList Endpoint Inventory

Base URL: `https://api.mdblist.com` (headers: `Accept: application/json`, `User-Agent: appUserAgent`, `Authorization: Bearer ...` for account calls).

| Method & Path | Query / Body | Purpose |
|---|---|---|
| `GET /user` | — | Account ID, supporter flag, rate limit quota |
| `GET /imdb/{movie\|show}/{imdbId}/` | `append_to_response=keyword` (+ `apikey` if API key mode) | Single title ratings + RT certification keywords |
| `POST /imdb/{movie\|show}/` | `{"ids":[...],"append_to_response":["keyword"]}` | Batch ratings (up to **200** IDs) |
| `GET /lists/user` | `unified=false&sort=ranked` | Personal + dynamic lists |
| `POST /lists/user/add` | `{"name":"...","private":bool}` | Create personal list (no description support) |
| `PUT /lists/{id}` | `{"name":"...","private":bool}` | Rename / change privacy |
| `DELETE /lists/{id}` | — | Delete personal list (`204` or `{success:true,id}`) |
| `GET /external/lists/user` | — | Read-only mirrored external lists |
| `GET /lists/liked` | `limit=100&offset=...` | Read-only liked lists (max 100 pages) |
| `GET /watchlist/items`, `/lists/{id}/items`, `/external/lists/{id}/items` | `limit=1000&unified=true`, either `append_to_response=poster,description,genres` or `sort=added\|released&order=asc\|desc` (+ `cursor`/`offset`) | List items (cursor / `X-Next-Cursor` / offset pagination, max 1000 pages) |
| `POST {listItemsPath}/add`, `{listItemsPath}/remove` | membership body | Add/remove item (watchlist or personal lists only; dynamic/external/liked are read-only) |
| `GET /sync/last_activities` | — | Change watermarks (`watched`, `journal_at`, `paused`, `dropped`, `rated_at`) |
| `GET /sync/watched` | `limit=1000&append_to_response=poster` | Full watched snapshot |
| `GET /sync/journal` | `limit=1000&since=<iso>` | Incremental delta (`409` or `requiresFullSync` → fallback full) |
| `POST /sync/watched` | body (`report_added=true`), chunks of `100` | Add watch history |
| `POST /sync/watched/remove` | body, chunks of `100` | Remove watch history |
| `GET /sync/playback` | — | Active pause/playback progress |
| `GET /sync/dropped`, `/sync/seasons/dropped` | `limit=1000` | Dropped shows / seasons |
| `GET /sync/ratings` | `limit=1000` | User ratings |
| `POST /sync/ratings`, `/sync/ratings/remove` | `movies`/`shows`/`episodes` IDs + optional `rating` | Save/clear user rating |
| `POST /v2/scrobble/{start\|pause\|stop}` | body + `app_name="NuvioMobile"`, `app_version`, query `min_progress=<pct>` | Scrobble (`409` on `stop` treated as completed receipt) |
| `POST /scrobble/clear` | target body (`404` ignored) | Clear playback session |

### 9.3 Ratings Batching, Parsing & Certification Logic

- **Coalescing (`MdbListRatingsRepository.kt`):** Requests enter `pending` map under `SynchronizedObject` lock, wait **`BATCH_WINDOW_MS = 50L`**, group by `(mediaType, credential)`, chunk at **`MAX_BATCH_SIZE = 200`**. Uses `GET` if chunk size == 1, else batch `POST`.
- **Cache:** In-memory `mutableMapOf<RequestKey, List<MetaExternalRating>>` (no TTL; cleared on API key change via `clearCache()`). Failed batches resolve to `emptyList()` (not cached, so subsequent calls retry).
- **Source normalization (`MdbListRatingsDecoder.kt`):**
  - `"popcorn" | "audience" | "tomatoesaudience"` → `audience` (max `100.0`)
  - `"myanimelist" | "mal"` → `mal` (max `10.0`)
  - `imdb` (max `10.0`), `letterboxd` (max `5.0`, uses `rating.score / 20.0` if `score != null`), `tmdb`/`tomatoes`/`metacritic`/`trakt` (max `100.0`).
  - RT certification: parses `keywords[].name.substringAfterLast('.')` for `"certified-fresh"` (`PROVIDER_TOMATOES`) and `"certified-hot"` (`PROVIDER_AUDIENCE`).
- **Default provider priority order:** `imdb, tmdb, tomatoes, metacritic, trakt, letterboxd, audience, mal`.
- **`showOnHero` default:** `false`.

### 9.4 Rate Limiting, Retries & Sync Engine (`MdbListHttpClient.kt`, `MdbListSyncEngine.kt`, `MdbListSyncRepository.kt`)

- **Request serialization:** Single `Mutex` in `MdbListHttpClient` serializes all account requests.
- **Rate-limit enforcement:** Per `limitKey` (`"user:<id>"`, `"profile:<id>:<gen>"`, or `"oauth:<profileId>"`). Sets `blockedUntil[key]` on HTTP `429` or `X-RateLimit-Remaining == 0`, using max of `now + 1s`, `Retry-After` (seconds or HTTP date), `X-RateLimit-Reset * 1000`, or fallback `now + 60s`. Fails fast with `MdbListApiException(429, "rate_limited", reset)` while blocked.
- **Retry policy:** Only `retrySafe` requests (`GET` by default) retry up to **3 attempts** on `IOException` or `500/502/503/504`, backoff `1_000L shl attempt` (aborting immediately if `Retry-After` wait `> 5_000L` ms).
- **Sync cadence (`MdbListSyncRepository.kt`):** `AUTOMATIC_INTERVAL_MS = 15 min`, `ERROR_RETRY_MS = 60s`.
- **Incremental Journal (`MdbListSyncEngine.kt`):** Uses `/sync/journal` while `serverTime - watermark` is within **`JOURNAL_RETENTION_MS = 30 days`**; otherwise performs full `/sync/watched` snapshot.
- **Anime/TMDB episode mapping (`MdbListEpisodeMappingService.kt`):** When addon seasons differ from TMDB seasons, matches episodes by normalized unique title (ignoring `"episode N"` / `"ep N"` / `"e N"`), falling back to global ordinal position.
- **List sort direction quirk (`MdbListLibrarySorter.kt`):** MDBList returns newest items for `order=asc` and oldest for `order=desc`; `observeReleaseOrder` double-checks returned release dates and reverses if needed.

---

## 10. Desktop Storage Keys & Sync RPC Inventory

### 10.1 Desktop Storage Stores (`desktopMain/.../features/*/`)

| Store Name | Key(s) (all `ProfileScopedKey`) | Purpose |
|---|---|---|
| `nuvio_home_catalog_settings` | `home_catalog_settings` | Hero toggle, catalog order, enabled/title overrides, `showCatalogType`, `hideUnreleasedContent`, `followAddonsOrder` |
| `nuvio_discover_selection` | `discover_catalog_key` | Last selected Discover catalog key |
| `nuvio_search_history` | `search_history`, `recent_searches_enabled` | Up to 10 recent search strings + enable flag |
| `nuvio_meta_screen_settings` | `meta_screen_settings` | Section layout/order/tabs, background mode, hero trailer toggle, episode card style, blur, overall/episode ratings visibility |
| `nuvio_season_view_mode` | `season_view_mode` | `posters` \| `text` |
| `nuvio_library` | profile payload | Local library items + delta cursor + pending upsert/delete keys |
| `nuvio_library_display_settings` | payload | Layout mode (`HORIZONTAL`/`VERTICAL`), sort option, selected section/type |
| `nuvio_collections` | payload | Collections + folders + preserved unknown JSON |
| `nuvio_collection_mobile_settings` | payload | Per-folder mobile GIF toggle |
| `nuvio_calendar` | `calendar_payload` (per `profileId`), `calendar_view_mode` | Cached `CalendarSnapshot` + `MONTH`/`AGENDA` mode |
| `episode_shuffle` | `episode_shuffle` (per `profileId`) | `EpisodeShuffleProfile` (`available`, per-show `enabled`/`includeWatched`) |
| `nuvio_tmdb_settings` | `tmdb_enabled`, `tmdb_api_key`, `tmdb_language`, 11 `tmdb_use_*` | TMDB config (`tmdb_api_key` excluded from settings sync) |
| `nuvio_mdblist_settings` | `mdblist_*` | MDBList API key, enabled, 8 provider toggles, `showOnHero`, `ratingOrder` |
| `nuvio_mdblist_auth` / `sync` | per-profile stores | OAuth tokens, user info, device session, `MdbListSyncSnapshot` |

### 10.2 Supabase RPCs Used by These Modules

| Feature | RPC Name | Notes |
|---|---|---|
| Home Catalog Settings | `sync_pull_home_catalog_settings`, `sync_push_home_catalog_settings` | Shared platform blob; preserves `heroSourceEnabled` locally; excludes server catalogs |
| Library | `sync_pull_library`, `sync_get_library_delta_cursor`, `sync_pull_library_delta`, `sync_push_library_items`, `sync_delete_library_items` | Batch size `500`, push debounce `500ms`, skips `ServerItemRef` |
| Collections | `sync_pull_collections`, `sync_push_collections` | Full JSON blob with unknown-field preservation; `1500ms` flow debounce |
| Calendar | `sync_pull_calendar_series`, `sync_push_calendar_series` | Cursor overlap `120s`, batch size `100`, LWW by `fetchedAt` |

### 10.3 Notable Rebuild Improvements / Reference Bugs Flagged

1. **`PersonDetailScreen.calculateAge`** hardcodes `2026-04-03` for living people — replace with `CurrentDateProvider.todayIsoDate()`.
2. **`TmdbMetadataService` caches** (7 of 9 maps) are unsynchronized `mutableMapOf` with zero TTL or eviction — guard with `Mutex` and add bounded LRU + TTL.
3. **`TmdbMetadataService` HTTP calls** lack 429 retry-after handling — add concurrency limiter + backoff parity with MDBList.
4. **`ImdbEpisodeRatingsRepository`** only calls SeriesGraph when `tmdbId != null` (returns empty if only `imdbId` is available and TMDB lookup fails/disabled).
5. **`MetaDetails.website`, `links`, `awards`** are parsed/declared but unrendered — decide whether to render external links or drop dead fields in rebuild.
6. **`HomeCatalogDefinitions.kt` / `MetaScreenSettingsRepository.kt` / `TmdbMetadataService.kt`** use `runBlocking { getString(...) }` inside non-composable helpers — replace with lazy localization keys in rebuild to avoid blocking threads.
