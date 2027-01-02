use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use chrono::{Datelike, NaiveDate};
use nuvio_catalog::discovery::{
    apply_episode_ratings_with_anime_alignment, apply_rewatch_override,
    apply_search_history_entry, apply_shuffle_badge, apply_top_rated_vote_floor,
    blend_dominant_color, build_catalog_hero_items, build_catalog_url, build_collection_hero_items,
    build_continue_watching_items, build_discover_catalog_options, build_discover_state,
    build_entity_discover_filters, build_person_detail_view, build_person_detail_view_on,
    calculate_age, calculate_age_on, complete_desktop_rows, desktop_row_continuation,
    drag_collection_over_addon_block, encode_catalog_extra, enforce_pinned_collections_at_top,
    filter_released_items, fnv1a_64, follow_addons_order_keys, format_catalog_extra_segment,
    format_meta_release_line, grouped_episodes_for_display, home_catalog_cache_key,
    library_premiere_items, list_watched_episodes, load_meta_screen_settings,
    load_recent_searches, load_season_view_mode, mark_previous_watched, mark_season_watched,
    merge_addon_metas, merge_non_shrinking_row, move_collection_across_addon_block,
    move_in_effective_order, next_catalog_pagination_state, next_premiere_recheck_delay_ms,
    next_up_dismiss_key, read_home_row_cache, record_recent_search, remove_recent_search,
    resolve_next_up_batch, save_meta_screen_settings, save_season_view_mode,
    season_display_order, select_hero_backdrop_url, select_more_like_this, set_recent_searches_enabled,
    spoiler_blur_dp_for_cw, stream_search, today_iso_date, wide_card_dimensions,
    without_live_rewatch_dismissals, without_shown_premieres, write_home_row_cache,
    AddonCatalogSource, AddonMetaPayload, AddonVideoEpisode, BoxFuture,
    CalendarSeriesPremiereSource, CatalogDescriptor, CatalogExtraProperty, CatalogExtraValue,
    CatalogItemPreview, CatalogScrollCache, CatalogScrollPosition, CatalogTarget,
    ContinueWatchingClickAction, ContinueWatchingItem, ContinueWatchingSortMode,
    DesktopPrefetchTracker, DiscoverFilters, EntityBrowseTarget, EpisodeAvailabilityBadge,
    HeroBackgroundMode, HeroCarouselConfig, HeroPauseState, HomeCatalogSection,
    MetaEpisodeCardStyle, MetaScreenBackgroundMode, MetaScreenSectionKey, MetaScreenSettings,
    PremiereEpisodeInfo, RewatchRunPosition, SearchEmptyStateReason, SeasonViewMode,
    ServerSearchTarget, CW_COMPLETION_HIDE_RATIO, DESKTOP_HOME_ROW_ITEM_LIMIT,
    DESKTOP_PREFETCH_LRU_CAPACITY, DUPLICATE_CATALOG_PAGE_ADVANCE_LIMIT,
    ENTITY_TOP_RATED_MIN_VOTES, HERO_AUTO_SCROLL_INTERVAL_MS, HERO_DOMINANT_COLOR_BLEND_ALPHA,
    HOME_HERO_ITEM_LIMIT, INITIAL_NEXT_UP, MAX_RECENT_SEARCHES, PREMIERE_RECHECK_MARGIN_MS,
    PREMIERE_RECHECK_MAX_WAIT_MS, PREMIERE_WINDOW_MS, SPOILER_BLUR_DP,
};
use nuvio_catalog::models::{
    CatalogPage, MetaPreview, MoreLikeThisSource, PersonDetail, PosterShape,
};
use nuvio_catalog::seriesgraph::ExternalEpisodeRating;
use nuvio_catalog::tmdb::{TmdbEntityKind, TmdbEntityMediaType, TmdbEntityRailType};
use nuvio_core::{AppError, AppPaths, AppStorage, MasterKeyProvider};
use tokio::sync::mpsc;

// ─── Test Helpers ───

struct TestKeyProvider(std::sync::Mutex<Option<[u8; 32]>>);

impl MasterKeyProvider for TestKeyProvider {
    fn get_key(&self) -> Result<Option<[u8; 32]>, AppError> {
        Ok(*self.0.lock().unwrap())
    }
    fn set_key(&self, key: &[u8; 32]) -> Result<(), AppError> {
        *self.0.lock().unwrap() = Some(*key);
        Ok(())
    }
    fn delete_key(&self) -> Result<(), AppError> {
        *self.0.lock().unwrap() = None;
        Ok(())
    }
}

struct TempStorage {
    dir: PathBuf,
    storage: AppStorage,
}

impl TempStorage {
    fn new(label: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "nuvio_golden_disc_{label}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let paths = AppPaths::from_roots(dir.join("data"), dir.join("cache"), None);
        let storage = AppStorage::open_with_key_provider(
            paths,
            Arc::new(TestKeyProvider(std::sync::Mutex::new(None))),
        )
        .unwrap();
        Self { dir, storage }
    }
}

impl Drop for TempStorage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn preview(id: &str, content_type: &str, name: &str) -> MetaPreview {
    MetaPreview {
        id: id.to_owned(),
        content_type: content_type.to_owned(),
        name: name.to_owned(),
        poster: Some(format!("https://image.tmdb.org/t/p/w500/{id}.jpg")),
        banner: Some(format!("https://image.tmdb.org/t/p/w1280/{id}_bg.jpg")),
        ..Default::default()
    }
}

fn cw_item(id: &str, is_next_up: bool, pos_ms: i64, dur_ms: i64, updated_ms: i64) -> ContinueWatchingItem {
    ContinueWatchingItem {
        parent_meta_id: id.to_owned(),
        parent_meta_type: "series".to_owned(),
        video_id: format!("{id}:1:1"),
        title: format!("Show {id}"),
        subtitle: Some("S1E1".to_owned()),
        image_url: None,
        logo: None,
        poster: Some(format!("https://img/{id}_p.jpg")),
        background: Some(format!("https://img/{id}_bg.jpg")),
        season_number: Some(1),
        episode_number: Some(1),
        episode_title: Some("Ep 1".to_owned()),
        episode_thumbnail: Some(format!("https://img/{id}_ep.jpg")),
        released: None,
        is_next_up,
        next_up_seed_season: None,
        next_up_seed_episode: None,
        resume_position_ms: pos_ms,
        duration_ms: dur_ms,
        last_updated_epoch_ms: updated_ms,
        is_release_alert: false,
        is_premiere: false,
        shuffle_playback: false,
        is_rewatch: false,
    }
}

fn base_descriptor(addon_id: &str, addon_name: &str, content_type: &str, catalog_id: &str) -> CatalogDescriptor {
    CatalogDescriptor {
        addon_id: addon_id.to_owned(),
        addon_name: addon_name.to_owned(),
        manifest_url: format!("https://{addon_id}.example/manifest.json"),
        manifest_version: "1.0.0".to_owned(),
        manifest_description: Some("desc".to_owned()),
        manifest_logo_url: None,
        manifest_types: vec![content_type.to_owned()],
        manifest_id_prefixes: vec!["tt".to_owned()],
        content_type: content_type.to_owned(),
        catalog_id: catalog_id.to_owned(),
        name: "Top".to_owned(),
        show_in_home: None,
        extra: vec![CatalogExtraProperty {
            name: "skip".to_owned(),
            is_required: false,
            options: Vec::new(),
            options_limit: None,
            default_value: None,
        }],
        extra_required: Vec::new(),
        server_connection_id: None,
        configurable: false,
        configuration_required: false,
        adult: false,
        p2p: false,
    }
}

// ─── Fake AddonCatalogSource ───

struct FakeCatalogSource {
    descriptors: Vec<CatalogDescriptor>,
    pages: HashMap<(String, u32), Result<CatalogPage, String>>,
    server_targets: Vec<ServerSearchTarget>,
    server_results: HashMap<String, Result<Vec<CatalogItemPreview>, String>>,
    delay_ms: HashMap<String, u64>,
    fetch_calls: AtomicUsize,
}

impl AddonCatalogSource for FakeCatalogSource {
    fn list_catalog_descriptors(&self) -> BoxFuture<'_, Result<Vec<CatalogDescriptor>, AppError>> {
        let d = self.descriptors.clone();
        Box::pin(async move { Ok(d) })
    }

    fn fetch_catalog_page(
        &self,
        descriptor: &CatalogDescriptor,
        extra: &[CatalogExtraValue],
    ) -> BoxFuture<'_, Result<CatalogPage, AppError>> {
        self.fetch_calls.fetch_add(1, Ordering::SeqCst);
        let skip = extra
            .iter()
            .find(|e| e.name == "skip")
            .and_then(|e| e.value.parse::<u32>().ok())
            .unwrap_or(0);
        let key = descriptor.key();
        let delay = self.delay_ms.get(&key).copied().unwrap_or(0);
        let res = self
            .pages
            .get(&(key, skip))
            .cloned()
            .unwrap_or_else(|| Ok(CatalogPage {
                items: Vec::new(),
                raw_item_count: 0,
                next_skip: None,
            }));
        Box::pin(async move {
            if delay > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
            res.map_err(AppError::Network)
        })
    }

    fn fetch_meta_from_addons(
        &self,
        _content_type: &str,
        _id: &str,
    ) -> BoxFuture<'_, Result<Vec<AddonMetaPayload>, AppError>> {
        Box::pin(async move { Ok(Vec::new()) })
    }

    fn list_search_targets(&self) -> BoxFuture<'_, Result<Vec<ServerSearchTarget>, AppError>> {
        let t = self.server_targets.clone();
        Box::pin(async move { Ok(t) })
    }

    fn fetch_server_search(
        &self,
        target: &ServerSearchTarget,
        _query: &str,
    ) -> BoxFuture<'_, Result<Vec<CatalogItemPreview>, AppError>> {
        let delay = self.delay_ms.get(&target.connection_id).copied().unwrap_or(0);
        let res = self
            .server_results
            .get(&target.connection_id)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()));
        Box::pin(async move {
            if delay > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
            res.map_err(AppError::Network)
        })
    }
}

// ─── 1. Hero Carousel Tests ───

#[test]
fn hero_carousel_deterministic_seed_cap_keep_and_pause() {
    let cfg = HeroCarouselConfig::default();
    assert_eq!(cfg.max_items, HOME_HERO_ITEM_LIMIT);
    assert_eq!(cfg.auto_rotate_interval_ms, HERO_AUTO_SCROLL_INTERVAL_MS);
    assert_eq!(cfg.auto_rotate_interval_ms, 8_000);
    assert_eq!(cfg.background_mode, HeroBackgroundMode::DominantColor);
    assert!((cfg.dominant_color_blend - HERO_DOMINANT_COLOR_BLEND_ALPHA).abs() < f32::EPSILON);

    let s1: Vec<MetaPreview> = (0..10).map(|i| preview(&format!("m{i}"), "movie", &format!("M{i}"))).collect();
    let s2: Vec<MetaPreview> = (5..15).map(|i| preview(&format!("m{i}"), "movie", &format!("M{i}"))).collect();
    let s3_ignored: Vec<MetaPreview> = (90..95).map(|i| preview(&format!("x{i}"), "movie", &format!("X{i}"))).collect();

    let h1 = build_catalog_hero_items(&[s1.clone(), s2.clone(), s3_ignored], "req-alpha", &[], false);
    let h2 = build_catalog_hero_items(&[s1, s2], "req-alpha", &[], false);
    assert_eq!(h1.len(), 8);
    assert_eq!(h1, h2, "same request key must yield deterministic shuffle order");
    assert!(h1.iter().all(|i| !i.id.starts_with('x')), "only first 2 catalog sources allowed");

    let kept = build_catalog_hero_items(&[], "req-beta", &h1, true);
    assert_eq!(kept, h1, "keep_hero_items must preserve previous hero list");

    // Collection fallback: 6 sources x 8 items merged round-robin, capped at 8.
    let col_sources: Vec<Vec<MetaPreview>> = (0..8)
        .map(|src| {
            (0..12)
                .map(|j| preview(&format!("c{src}_{j}"), "movie", &format!("C{src}_{j}")))
                .collect()
        })
        .collect();
    let c_hero1 = build_collection_hero_items(&col_sources, "col-key", &[], false);
    let c_hero2 = build_collection_hero_items(&col_sources, "col-key", &[], false);
    assert_eq!(c_hero1.len(), 8);
    assert_eq!(c_hero1, c_hero2);
    assert!(
        c_hero1.iter().all(|i| {
            let parts: Vec<&str> = i.id.strip_prefix('c').unwrap().split('_').collect();
            let src_idx: usize = parts[0].parse().unwrap();
            let item_idx: usize = parts[1].parse().unwrap();
            src_idx < 6 && item_idx < 8
        }),
        "collection fallback strictly capped at 6 sources x 8 items"
    );

    // Pause evaluator.
    assert!(!HeroPauseState::default().should_pause());
    assert!(HeroPauseState { trailer_active: true, ..Default::default() }.should_pause());
    assert!(HeroPauseState { pager_dragging: true, ..Default::default() }.should_pause());
    assert!(HeroPauseState { list_scrolling: true, ..Default::default() }.should_pause());
    assert!(HeroPauseState { first_visible_item_index: 1, ..Default::default() }.should_pause());

    // Backdrop upgrades w1280/ -> original/.
    let p = preview("dune", "movie", "Dune");
    assert_eq!(
        select_hero_backdrop_url(&p).as_deref(),
        Some("https://image.tmdb.org/t/p/original/dune_bg.jpg")
    );
    // 42% blend check: 0 -> 100 at 0.42 = 42.
    assert_eq!(blend_dominant_color([0, 0, 0], [100, 200, 255]), [42, 84, 107]);
}

// ─── 2. Desktop Home Rows, Pinning, FNV-1a Cache & HideUnreleased ───

#[tokio::test]
async fn complete_desktop_rows_non_shrinking_four_pages_cap_64() {
    let desc = base_descriptor("cinemeta", "Cinemeta", "movie", "top");
    let key = desc.key();
    let make_page = |start: usize, count: usize, next_skip: Option<u32>| CatalogPage {
        items: (start..start + count)
            .map(|i| preview(&format!("id{i}"), "movie", &format!("Item {i}")))
            .collect(),
        raw_item_count: count,
        next_skip,
    };

    let mut pages = HashMap::new();
    pages.insert((key.clone(), 20), Ok(make_page(20, 20, Some(40))));
    pages.insert((key.clone(), 40), Ok(make_page(40, 20, Some(60))));
    pages.insert((key.clone(), 60), Ok(make_page(60, 20, Some(80))));
    pages.insert((key.clone(), 80), Ok(make_page(80, 20, Some(100))));

    let source = Arc::new(FakeCatalogSource {
        descriptors: vec![desc.clone()],
        pages,
        server_targets: Vec::new(),
        server_results: HashMap::new(),
        delay_ms: HashMap::new(),
        fetch_calls: AtomicUsize::new(0),
    });

    let first_page = make_page(0, 20, Some(20));
    let cont = desktop_row_continuation(true, &first_page, 20).unwrap();
    let mut rows = vec![HomeCatalogSection {
        key: key.clone(),
        title: "Top - movie".to_owned(),
        addon_name: "Cinemeta".to_owned(),
        owner_key: desc.owner_key().to_owned(),
        target: CatalogTarget::Addon {
            manifest_url: desc.manifest_url.clone(),
            content_type: "movie".to_owned(),
            catalog_id: "top".to_owned(),
            genre: None,
            supports_pagination: true,
        },
        items: first_page.items.clone(),
        available_item_count: 20,
        has_more: true,
        is_collection: false,
        is_pinned_to_top: false,
    }];
    let mut descriptors_by_key = HashMap::new();
    descriptors_by_key.insert(key.clone(), desc);
    let mut continuations = HashMap::new();
    continuations.insert(key.clone(), cont);

    complete_desktop_rows(
        source.clone(),
        &mut rows,
        &descriptors_by_key,
        &continuations,
        false,
        NaiveDate::from_ymd_opt(2026, 6, 1).unwrap(),
        1_780_000_000_000,
    )
    .await;

    assert_eq!(rows[0].items.len(), DESKTOP_HOME_ROW_ITEM_LIMIT);
    assert_eq!(rows[0].items.len(), 64);
    assert_eq!(rows[0].items[0].id, "id0");
    assert_eq!(rows[0].items[63].id, "id63");
    assert!(source.fetch_calls.load(Ordering::SeqCst) <= 3, "page 1 + 3 pages = max 4 pages");

    // Non-shrinking merge: fresh page-1 prefix must NOT shrink already-expanded 64-item row.
    let mut fresh_page_1 = rows[0].clone();
    fresh_page_1.items = first_page.items;
    assert!(rows[0].continues_with(&fresh_page_1));
    let merged = merge_non_shrinking_row(&rows[0], fresh_page_1);
    assert_eq!(merged.items.len(), 64);
}

#[test]
fn pinned_collections_follow_addons_order_fnv1a_unreleased_and_prefetch_lru() {
    let order = vec![
        "a:movie:1".to_owned(),
        "collection_pin".to_owned(),
        "a:movie:2".to_owned(),
        "collection_free".to_owned(),
        "b:series:1".to_owned(),
    ];
    let pinned: HashSet<String> = ["collection_pin".to_owned()].into_iter().collect();
    let enforced = enforce_pinned_collections_at_top(&order, &pinned);
    assert_eq!(enforced[0], "collection_pin");
    assert_eq!(
        enforced,
        vec![
            "collection_pin",
            "a:movie:1",
            "a:movie:2",
            "collection_free",
            "b:series:1"
        ]
    );
    // Pinned rows immovable; dropping onto pinned row rejected.
    assert!(move_in_effective_order(&enforced, "collection_pin", "b:series:1", &pinned).is_none());
    assert!(move_in_effective_order(&enforced, "b:series:1", "collection_pin", &pinned).is_none());
    let moved = move_in_effective_order(&enforced, "b:series:1", "a:movie:1", &pinned).unwrap();
    assert_eq!(moved[0], "collection_pin");
    assert_eq!(moved[1], "b:series:1");

    // FollowAddonsOrder block drag.
    let addon_keys = vec![
        "a:1".to_owned(),
        "a:2".to_owned(),
        "b:1".to_owned(),
        "b:2".to_owned(),
    ];
    let col_keys = vec!["col_x".to_owned()];
    let col_set: HashSet<String> = col_keys.iter().cloned().collect();
    let empty_pin = HashSet::new();
    let owner_of = |k: &str| {
        if k.starts_with("a:") {
            Some("addon_a")
        } else if k.starts_with("b:") {
            Some("addon_b")
        } else {
            None
        }
    };
    let ref_order = vec![
        "a:1".to_owned(),
        "col_x".to_owned(),
        "a:2".to_owned(),
        "b:1".to_owned(),
        "b:2".to_owned(),
    ];
    let snapped = follow_addons_order_keys(&addon_keys, &col_keys, &ref_order, &owner_of);
    assert_eq!(snapped, vec!["a:1", "a:2", "col_x", "b:1", "b:2"]);
    let dragged = move_collection_across_addon_block(&snapped, "col_x", 1, &col_set, &empty_pin, &owner_of).unwrap();
    assert_eq!(dragged, vec!["a:1", "a:2", "b:1", "b:2", "col_x"]);
    let dragged_back = drag_collection_over_addon_block(&dragged, "col_x", "b:1", &col_set, &empty_pin, &owner_of).unwrap();
    assert_eq!(dragged_back, vec!["a:1", "a:2", "col_x", "b:1", "b:2"]);

    // FNV-1a 64-bit invariance across addon renames + SQLite cache round-trip.
    assert_eq!(fnv1a_64(b"foobar"), 0x85944171f73967e8);
    let d1 = base_descriptor("cinemeta", "Old Name", "movie", "top");
    let d2 = base_descriptor("cinemeta", "Brand New Name", "movie", "top");
    assert_eq!(home_catalog_cache_key(&d1), home_catalog_cache_key(&d2));
    let mut d3 = d1.clone();
    d3.catalog_id = "popular".to_owned();
    assert_ne!(home_catalog_cache_key(&d1), home_catalog_cache_key(&d3));

    let tmp = TempStorage::new("home_cache");
    let sec = HomeCatalogSection {
        key: d1.key(),
        title: "Top - movie".to_owned(),
        addon_name: d1.addon_name.clone(),
        owner_key: d1.owner_key().to_owned(),
        target: CatalogTarget::Addon {
            manifest_url: d1.manifest_url.clone(),
            content_type: "movie".to_owned(),
            catalog_id: "top".to_owned(),
            genre: None,
            supports_pagination: true,
        },
        items: vec![preview("tt1", "movie", "Cached")],
        available_item_count: 1,
        has_more: false,
        is_collection: false,
        is_pinned_to_top: false,
    };
    let ck = home_catalog_cache_key(&d1);
    write_home_row_cache(&tmp.storage, &ck, &sec).unwrap();
    assert_eq!(read_home_row_cache(&tmp.storage, &ck).unwrap(), Some(sec));

    // HideUnreleased filter.
    let today = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap();
    let now_ms = 1_781_481_600_000; // 2026-06-15T00:00:00Z
    let mut past = preview("p1", "movie", "Released");
    past.raw_release_date = Some("2025-12-01".to_owned());
    let mut future = preview("f1", "movie", "Future");
    future.raw_release_date = Some("2027-01-10".to_owned());
    let mut future_year_only = preview("fy", "movie", "YearOnly");
    future_year_only.release_info = Some("2028".to_owned());
    let filtered = filter_released_items(vec![past, future, future_year_only], today, now_ms);
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].id, "p1");

    // Bounded 200-key LRU prefetch tracker.
    let tracker = DesktopPrefetchTracker::default();
    assert_eq!(DESKTOP_PREFETCH_LRU_CAPACITY, 200);
    for i in 0..250 {
        assert!(tracker.mark_if_new(format!("poster-{i}")));
    }
    assert_eq!(tracker.len(), 200);
    assert!(!tracker.contains("poster-0"));
    assert!(tracker.contains("poster-249"));
    assert!(!tracker.mark_if_new("poster-249".to_owned()));
}

// ─── 3. Continue Watching, Upcoming, Premieres & Simkl Rewatch ───

#[tokio::test]
async fn continue_watching_sort_modes_hide_rule_premiere_dedup_and_rewatch() {
    assert!((CW_COMPLETION_HIDE_RATIO - 0.995).abs() < f64::EPSILON);
    // 0.995 completion hide rule.
    assert!(!cw_item("done", false, 995, 1000, 100).should_display());
    assert!(cw_item("almost", false, 994, 1000, 100).should_display());
    assert!(cw_item("nextup", true, 1000, 1000, 100).should_display());

    let today = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap();
    let now_ms = 1_781_481_600_000; // 2026-06-15T00:00:00Z

    let in_prog = vec![
        cw_item("active", false, 500, 1000, 5_000),
        cw_item("completed", false, 996, 1000, 9_000), // hidden by 0.995 rule
    ];
    let mut next_up = HashMap::new();
    let mut rel_next = cw_item("rel_next", true, 0, 0, 4_000);
    rel_next.released = Some("2026-06-10".to_owned());
    let mut up_far = cw_item("up_far", true, 0, 0, 8_000);
    up_far.released = Some("2026-07-20".to_owned());
    let mut up_soon = cw_item("up_soon", true, 0, 0, 2_000);
    up_soon.released = Some("2026-06-20".to_owned());
    let mut up_unknown = cw_item("up_unknown", true, 0, 0, 1_000);
    up_unknown.released = None;
    next_up.insert("rel_next".to_owned(), (4_000, rel_next));
    next_up.insert("up_far".to_owned(), (8_000, up_far.clone()));
    next_up.insert("up_soon".to_owned(), (2_000, up_soon));
    next_up.insert("up_unknown".to_owned(), (1_000, up_unknown));

    let suppressed = HashSet::new();

    // DEFAULT: recency desc (up_far=8000, active=5000, rel_next=4000, up_soon=2000, up_unknown=1000).
    let def = build_continue_watching_items(&in_prog, &next_up, &suppressed, ContinueWatchingSortMode::Default, today, now_ms);
    let def_ids: Vec<&str> = def.main.iter().map(|i| i.parent_meta_id.as_str()).collect();
    assert_eq!(def_ids, vec!["up_far", "active", "rel_next", "up_soon", "up_unknown"]);
    assert!(def.upcoming.is_empty());

    // SPLIT_UPCOMING: upcoming partitioned & sorted soonest air date first.
    let split = build_continue_watching_items(&in_prog, &next_up, &suppressed, ContinueWatchingSortMode::SplitUpcoming, today, now_ms);
    assert_eq!(
        split.main.iter().map(|i| i.parent_meta_id.as_str()).collect::<Vec<_>>(),
        vec!["active", "rel_next", "up_unknown"]
    );
    assert_eq!(
        split.upcoming.iter().map(|i| i.parent_meta_id.as_str()).collect::<Vec<_>>(),
        vec!["up_soon", "up_far"]
    );
    assert!(ContinueWatchingClickAction::DetailsForUpcoming.opens_details(&up_far, now_ms));
    assert!(!ContinueWatchingClickAction::Stream.opens_details(&up_far, now_ms));

    // STREAMING_STYLE: released by recency first, then unreleased soonest first.
    let stream = build_continue_watching_items(&in_prog, &next_up, &suppressed, ContinueWatchingSortMode::StreamingStyle, today, now_ms);
    assert_eq!(
        stream.main.iter().map(|i| i.parent_meta_id.as_str()).collect::<Vec<_>>(),
        vec!["active", "rel_next", "up_unknown", "up_soon", "up_far"]
    );

    // 7d premiere window + 6h recheck cap + dedup.
    let day_ms = 86_400_000i64;
    let sources = vec![
        CalendarSeriesPremiereSource {
            content_id: "tt900".to_owned(),
            content_type: "series".to_owned(),
            name: "New: Show!".to_owned(),
            logo: None,
            poster: None,
            background: None,
            premiere_episode: Some(PremiereEpisodeInfo {
                video_id: "tt900:1:1".to_owned(),
                title: Some("Pilot".to_owned()),
                released: "2026-06-12".to_owned(), // 3d ago -> inside 7d window
                thumbnail: None,
            }),
        },
        CalendarSeriesPremiereSource {
            content_id: "tt901".to_owned(),
            content_type: "series".to_owned(),
            name: "Old Show".to_owned(),
            logo: None,
            poster: None,
            background: None,
            premiere_episode: Some(PremiereEpisodeInfo {
                video_id: "tt901:1:1".to_owned(),
                title: Some("Pilot".to_owned()),
                released: "2026-06-01".to_owned(), // 14d ago -> outside 7d window
                thumbnail: None,
            }),
        },
    ];
    let prem = library_premiere_items(&sources, now_ms, &HashSet::new(), false);
    assert!(prem.contains_key("tt900"));
    assert!(!prem.contains_key("tt901"));
    assert_eq!(PREMIERE_WINDOW_MS, 7 * day_ms);

    let recheck = next_premiere_recheck_delay_ms(&sources, now_ms).unwrap();
    assert_eq!(recheck, PREMIERE_RECHECK_MAX_WAIT_MS + PREMIERE_RECHECK_MARGIN_MS);

    let mut existing = cw_item("tmdb:55", false, 100, 1000, 5000);
    existing.title = "New Show".to_owned();
    let prem_item = prem.get("tt900").unwrap().1.clone();
    let deduped = without_shown_premieres(vec![existing, prem_item]);
    assert_eq!(deduped.len(), 1, "premiere with matching normalized title across namespaces must dedupe");
    assert_eq!(deduped[0].parent_meta_id, "tmdb:55");

    // Simkl rewatch override + dismissal clear.
    let run = RewatchRunPosition {
        content_id: "tt123".to_owned(),
        season_number: 1,
        episode_number: 2,
        marked_at_epoch_ms: 5000,
    };
    let (s, e, ts, overridden) = apply_rewatch_override(3, 5, 4000, Some(&run));
    assert_eq!((s, e, ts, overridden), (1, 2, 5000, true));
    let mut runs = HashMap::new();
    runs.insert("tt123".to_owned(), run);
    let dismissed: HashSet<String> = [next_up_dismiss_key("tt123", 3, 5), next_up_dismiss_key("tt999", 1, 1)].into_iter().collect();
    let live_dismissed = without_live_rewatch_dismissals(&dismissed, &runs);
    assert!(!live_dismissed.contains(&next_up_dismiss_key("tt123", 3, 5)));
    assert!(live_dismissed.contains(&next_up_dismiss_key("tt999", 1, 1)));

    // Shuffle badge, 18dp spoiler blur, Wide breakpoints.
    let badged = apply_shuffle_badge(cw_item("sh", false, 10, 1000, 1), true);
    assert!(badged.shuffle_playback);
    let displayed = badged.episode_thumbnail.clone();
    assert_eq!(
        spoiler_blur_dp_for_cw(&badged, true, true, false, displayed.as_deref(), 85.0),
        Some(SPOILER_BLUR_DP)
    );
    assert_eq!(SPOILER_BLUR_DP, 18.0);
    assert_eq!(wide_card_dimensions(1440.0), (400.0, 160.0, 100.0, 20.0));
    assert_eq!(wide_card_dimensions(500.0), (280.0, 120.0, 80.0, 16.0));

    // Bounded next-up resolver caps at INITIAL_NEXT_UP (32) with retry.
    let attempts = Arc::new(AtomicUsize::new(0));
    let candidates: Vec<usize> = (0..40).collect();
    let att_clone = attempts.clone();
    let resolved = resolve_next_up_batch(
        candidates,
        move |idx| {
            let a = att_clone.clone();
            async move {
                a.fetch_add(1, Ordering::SeqCst);
                Ok(Some((format!("s{idx}"), idx as i64, cw_item(&format!("s{idx}"), true, 0, 0, idx as i64))))
            }
        },
        0,
    )
    .await;
    assert_eq!(resolved.len(), INITIAL_NEXT_UP);
    assert_eq!(attempts.load(Ordering::SeqCst), INITIAL_NEXT_UP);
}

// ─── 4. Catalog & Search / Discover Tests ───

#[tokio::test]
async fn catalog_duplicate_limit_rfc3986_order_streaming_search_and_history() {
    // RFC-3986 strict encoding & canonical `search&genre&skip` order.
    assert_eq!(encode_catalog_extra("Sci-Fi & Action! ~_."), "Sci-Fi%20%26%20Action%21%20~_.");
    assert_eq!(
        format_catalog_extra_segment(Some("Blade Runner"), Some("Sci-Fi & Fantasy"), Some(100)).as_deref(),
        Some("search=Blade%20Runner&genre=Sci-Fi%20%26%20Fantasy&skip=100")
    );
    assert_eq!(
        build_catalog_url(
            "https://addon.example/manifest.json",
            "movie",
            "top",
            Some("Sci-Fi"),
            Some("Dune"),
            Some(20),
        ),
        "https://addon.example/catalog/movie/top/search=Dune&genre=Sci-Fi&skip=20.json"
    );

    // DUPLICATE_CATALOG_PAGE_ADVANCE_LIMIT = 3 loop guard.
    assert_eq!(DUPLICATE_CATALOG_PAGE_ADVANCE_LIMIT, 3);
    let dup_page = |next_skip| CatalogPage {
        items: vec![preview("same", "movie", "Same")],
        raw_item_count: 100,
        next_skip: Some(next_skip),
    };
    let s1 = next_catalog_pagination_state(true, 0, &dup_page(100), false, 0);
    assert_eq!(s1.next_skip, Some(100));
    assert_eq!(s1.consecutive_duplicate_pages, 1);
    let s2 = next_catalog_pagination_state(true, 100, &dup_page(200), false, s1.consecutive_duplicate_pages);
    assert_eq!(s2.next_skip, Some(200));
    assert_eq!(s2.consecutive_duplicate_pages, 2);
    let s3 = next_catalog_pagination_state(true, 200, &dup_page(300), false, s2.consecutive_duplicate_pages);
    assert_eq!(s3.next_skip, None, "3rd consecutive duplicate page must stop pagination");
    assert_eq!(s3.consecutive_duplicate_pages, 3);

    // Scroll position bounded LRU cache.
    let scroll = CatalogScrollCache::new(2);
    scroll.save("a".to_owned(), CatalogScrollPosition { first_visible_item_index: 4, first_visible_item_scroll_offset: 10 });
    scroll.save("b".to_owned(), CatalogScrollPosition { first_visible_item_index: 8, first_visible_item_scroll_offset: 0 });
    let _ = scroll.restore("a"); // touch a
    scroll.save("c".to_owned(), CatalogScrollPosition { first_visible_item_index: 12, first_visible_item_scroll_offset: 5 });
    assert!(scroll.restore("b").is_none());
    assert_eq!(scroll.restore("a").unwrap().first_visible_item_index, 4);

    // Discover: strictly 3 filter dimensions (Type, Catalog, Genre).
    let mut disc_desc = base_descriptor("cinemeta", "Cinemeta", "movie", "top");
    disc_desc.extra.push(CatalogExtraProperty {
        name: "genre".to_owned(),
        is_required: true,
        options: vec!["Action".to_owned(), "Drama".to_owned()],
        options_limit: None,
        default_value: None,
    });
    let mut search_only = base_descriptor("srch", "SearchAddon", "movie", "search_cat");
    search_only.extra = vec![CatalogExtraProperty {
        name: "search".to_owned(),
        is_required: true,
        options: Vec::new(),
        options_limit: None,
        default_value: None,
    }];
    let options = build_discover_catalog_options(&[disc_desc.clone(), search_only.clone()]);
    assert_eq!(options.len(), 1);
    let dstate = build_discover_state(&options, &DiscoverFilters::default(), None);
    assert_eq!(dstate.selected_type.as_deref(), Some("movie"));
    assert_eq!(dstate.selected_genre.as_deref(), Some("Action"), "required genre defaults to first option");

    // Streaming parallel search: addon search catalog + server target ONLY.
    let mut pages = HashMap::new();
    pages.insert((search_only.key(), 0), Ok(CatalogPage {
        items: vec![preview("tt1", "movie", "Dune")],
        raw_item_count: 1,
        next_skip: None,
    }));
    let mut server_results = HashMap::new();
    server_results.insert("srv1".to_owned(), Ok(vec![CatalogItemPreview::from_preview(preview("srv1:1", "movie", "Dune Local"))]));
    let mut delays = HashMap::new();
    delays.insert(search_only.key(), 30);

    let source = Arc::new(FakeCatalogSource {
        descriptors: vec![disc_desc, search_only],
        pages,
        server_targets: vec![ServerSearchTarget {
            connection_id: "srv1".to_owned(),
            server_name: "Jellyfin".to_owned(),
            content_type: "movie".to_owned(),
            library_ids: vec!["lib1".to_owned()],
        }],
        server_results,
        delay_ms: delays,
        fetch_calls: AtomicUsize::new(0),
    });

    let (tx, mut rx) = mpsc::channel(8);
    let batch = stream_search(
        source.clone(),
        "Dune",
        false,
        NaiveDate::from_ymd_opt(2026, 6, 15).unwrap(),
        1_781_481_600_000,
        tx,
    )
    .await;
    assert_eq!(source.fetch_calls.load(Ordering::SeqCst), 1, "non-search discover catalog must NOT be searched");
    let mut emitted = Vec::new();
    while let Ok(item) = rx.try_recv() {
        emitted.push(item);
    }
    assert_eq!(emitted.len(), 2);
    assert_eq!(batch.sections.len(), 2);
    assert_eq!(batch.sections[0].addon_name, "SearchAddon", "final order preserves catalog index");
    assert_eq!(batch.sections[1].addon_name, "Jellyfin");
    assert_eq!(batch.empty_state_reason, None);

    // All loaders failing yields RequestFailed.
    let fail_src = Arc::new(FakeCatalogSource {
        descriptors: Vec::new(),
        pages: HashMap::new(),
        server_targets: vec![ServerSearchTarget {
            connection_id: "srv_fail".to_owned(),
            server_name: "Broken".to_owned(),
            content_type: "movie".to_owned(),
            library_ids: Vec::new(),
        }],
        server_results: [("srv_fail".to_owned(), Err("offline".to_owned()))].into_iter().collect(),
        delay_ms: HashMap::new(),
        fetch_calls: AtomicUsize::new(0),
    });
    let (tx2, _rx2) = mpsc::channel(4);
    let failed_batch = stream_search(
        fail_src,
        "Dune",
        false,
        NaiveDate::from_ymd_opt(2026, 6, 15).unwrap(),
        1_781_481_600_000,
        tx2,
    )
    .await;
    assert_eq!(failed_batch.empty_state_reason, Some(SearchEmptyStateReason::RequestFailed));

    // Recent searches: min len 2, case-insensitive dedup move-to-front, cap 10, SQLite persistence.
    assert_eq!(apply_search_history_entry(&["Dune".to_owned()], "a", MAX_RECENT_SEARCHES), vec!["Dune"]);
    let deduped = apply_search_history_entry(&["Matrix".to_owned(), "Dune".to_owned()], "dune", MAX_RECENT_SEARCHES);
    assert_eq!(deduped, vec!["dune", "Matrix"]);

    let tmp = TempStorage::new("search_hist");
    for i in 0..12 {
        record_recent_search(&tmp.storage, 1, &format!("query_{i}")).unwrap();
    }
    let loaded = load_recent_searches(&tmp.storage, 1).unwrap();
    assert_eq!(loaded.len(), 10);
    assert_eq!(loaded[0], "query_11");
    let after_readd = record_recent_search(&tmp.storage, 1, "QUERY_5").unwrap();
    assert_eq!(after_readd[0], "QUERY_5");
    assert_eq!(after_readd.len(), 10);
    let after_rm = remove_recent_search(&tmp.storage, 1, "query_5").unwrap();
    assert_eq!(after_rm.len(), 9);
    set_recent_searches_enabled(&tmp.storage, 1, false).unwrap();
    assert!(load_recent_searches(&tmp.storage, 1).unwrap().is_empty());
}

// ─── 5. MetaDetails, Sections, Anime Alignment & Bulk Watched ───

#[test]
fn meta_details_merge_sections_tab_groups_anime_and_bulk_watched() {
    let now_ms = 1_781_481_600_000; // 2026-06-15T00:00:00Z
    let today = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap();

    // Multi-addon series episode merge + unaired UNAVAILABLE marking.
    let addon_a = AddonMetaPayload {
        addon_id: "a".to_owned(),
        id: "tt100".to_owned(),
        content_type: "series".to_owned(),
        name: "Anime Show".to_owned(),
        videos: vec![
            AddonVideoEpisode {
                id: "ep1".to_owned(),
                title: "Ep 1".to_owned(),
                season: Some(1),
                episode: Some(1),
                released: Some("2026-05-01".to_owned()),
                available: false,
                imdb_season: Some(2),
                imdb_episode: Some(1),
                ..Default::default()
            },
            AddonVideoEpisode {
                id: "ep2".to_owned(),
                title: "Ep 2".to_owned(),
                season: Some(1),
                episode: Some(2),
                released: Some("2026-05-08".to_owned()),
                available: true,
                imdb_season: Some(2),
                imdb_episode: Some(2),
                ..Default::default()
            },
            AddonVideoEpisode {
                id: "ep3_future".to_owned(),
                title: "Ep 3 Future".to_owned(),
                season: Some(1),
                episode: Some(3),
                released: Some("2027-01-01".to_owned()),
                available: true,
                ..Default::default()
            },
            AddonVideoEpisode {
                id: "sp1".to_owned(),
                title: "OVA Special".to_owned(),
                season: Some(0),
                episode: Some(1),
                released: Some("2026-04-01".to_owned()),
                available: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let addon_b = AddonMetaPayload {
        addon_id: "b".to_owned(),
        id: "tt100".to_owned(),
        content_type: "series".to_owned(),
        name: "Anime Show".to_owned(),
        description: Some("Merged description".to_owned()),
        videos: vec![AddonVideoEpisode {
            id: "ep1_b".to_owned(),
            title: "Ep 1".to_owned(),
            season: Some(1),
            episode: Some(1),
            overview: Some("Filled overview".to_owned()),
            thumbnail: Some("https://img/ep1.jpg".to_owned()),
            available: true,
            ..Default::default()
        }],
        ..Default::default()
    };

    let (meta, mut eps, _, _) = merge_addon_metas(&[addon_a, addon_b], now_ms).unwrap();
    assert_eq!(meta.description.as_deref(), Some("Merged description"));
    let ep1 = eps.iter().find(|e| e.season == Some(1) && e.episode == Some(1)).unwrap();
    assert_eq!(ep1.overview.as_deref(), Some("Filled overview"));
    assert_eq!(ep1.thumbnail.as_deref(), Some("https://img/ep1.jpg"));
    assert!(ep1.available, "availability OR-merged across addons");
    assert_eq!(ep1.availability_badge, None);

    let ep3 = eps.iter().find(|e| e.season == Some(1) && e.episode == Some(3)).unwrap();
    assert!(ep3.is_unaired);
    assert!(!ep3.available);
    assert_eq!(ep3.availability_badge, Some(EpisodeAvailabilityBadge::Unavailable));

    // Anime imdb_season/imdb_episode alignment with SeriesGraph.
    let sg_eps = vec![
        ExternalEpisodeRating { season: 2, episode: 1, air_date: Some("2026-05-01".to_owned()), rating: Some(8.9) },
        ExternalEpisodeRating { season: 2, episode: 2, air_date: Some("2026-05-08".to_owned()), rating: Some(9.4) },
    ];
    apply_episode_ratings_with_anime_alignment(&mut eps, &sg_eps, today);
    assert_eq!(eps.iter().find(|e| e.season == Some(1) && e.episode == Some(1)).unwrap().imdb_rating, Some(8.9));
    assert_eq!(eps.iter().find(|e| e.season == Some(1) && e.episode == Some(2)).unwrap().imdb_rating, Some(9.4));

    // Grouped display puts specials (0) LAST.
    let grouped = grouped_episodes_for_display(&eps);
    assert_eq!(season_display_order(&grouped), vec![1, 0]);

    // All 10 section defaults + COLLECTION movies-only + tabGroup 1..=3 validation + persistence.
    let mut settings = MetaScreenSettings::default();
    assert_eq!(settings.items.len(), 10);
    assert_eq!(settings.background_mode, MetaScreenBackgroundMode::DominantColor);
    assert!(MetaScreenSectionKey::Collection.is_visible(false, true));
    assert!(!MetaScreenSectionKey::Collection.is_visible(true, true));
    assert!(settings.set_tab_group(MetaScreenSectionKey::Actions, Some(1)).is_err());
    assert!(settings.set_tab_group(MetaScreenSectionKey::Overview, Some(1)).is_err());
    assert!(settings.set_tab_group(MetaScreenSectionKey::Cast, Some(4)).is_err());
    settings.set_tab_group(MetaScreenSectionKey::Cast, Some(1)).unwrap();
    settings.set_tab_group(MetaScreenSectionKey::Details, Some(1)).unwrap();
    settings.set_tab_group(MetaScreenSectionKey::Trailers, Some(1)).unwrap();
    assert!(settings.set_tab_group(MetaScreenSectionKey::Comments, Some(1)).is_err(), "max 3 per tabGroup");
    settings.set_tab_group(MetaScreenSectionKey::Episodes, Some(2)).unwrap();
    let ep_cfg = settings.items.iter().find(|i| i.key == MetaScreenSectionKey::Episodes).unwrap();
    assert_eq!(ep_cfg.tab_group_for_rendering(MetaEpisodeCardStyle::Horizontal), Some(2));
    assert_eq!(ep_cfg.tab_group_for_rendering(MetaEpisodeCardStyle::List), None);

    settings.move_section_by_key(MetaScreenSectionKey::Cast, MetaScreenSectionKey::Production);
    let tmp = TempStorage::new("meta_settings");
    save_meta_screen_settings(&tmp.storage, 1, &settings).unwrap();
    assert_eq!(load_meta_screen_settings(&tmp.storage, 1).unwrap(), settings);
    save_season_view_mode(&tmp.storage, 1, SeasonViewMode::Text).unwrap();
    assert_eq!(load_season_view_mode(&tmp.storage, 1).unwrap(), SeasonViewMode::Text);

    // MoreLikeThis priority: Simkl -> Trakt -> Tmdb.
    let (mlt, src) = select_more_like_this(
        Some(vec![preview("s1", "series", "Simkl")]),
        Some(vec![preview("t1", "series", "Trakt")]),
        Some(vec![preview("m1", "series", "TMDB")]),
    );
    assert_eq!(src, Some(MoreLikeThisSource::Simkl));
    assert_eq!(mlt[0].id, "s1");
    let (_, src2) = select_more_like_this(None, Some(vec![preview("t1", "series", "Trakt")]), Some(vec![preview("m1", "series", "TMDB")]));
    assert_eq!(src2, Some(MoreLikeThisSource::Trakt));
    let (_, src3) = select_more_like_this(Some(Vec::new()), None, Some(vec![preview("m1", "series", "TMDB")]));
    assert_eq!(src3, Some(MoreLikeThisSource::Tmdb));

    // Release year line.
    assert_eq!(format_meta_release_line("movie", Some("2024-03-01"), None, None).as_deref(), Some("2024"));
    assert_eq!(format_meta_release_line("series", Some("2020-01-01"), Some("2024-05-01"), Some("Returning Series")).as_deref(), Some("2020 -"));
    assert_eq!(format_meta_release_line("series", Some("2020-01-01"), Some("2024-05-01"), Some("Ended")).as_deref(), Some("2020 - 2024"));

    // Bulk mark_previous_watched & mark_season_watched skip UNAVAILABLE/future and specials unless requested,
    // and clear matching watch_progress rows.
    tmp.storage
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO watch_progress
                    (profile_index, progress_key, content_id, content_type, video_id, season, episode, position_ms, duration_ms, last_watched, dirty)
                 VALUES (1, 'tt100:1:1', 'tt100', 'series', 'ep1', 1, 1, 500, 1000, 100, 0)",
                (),
            )?;
            conn.execute(
                "INSERT INTO watched_items
                    (profile_index, watch_key, content_id, content_type, title, season, episode, watched_at, provider, dirty)
                 VALUES (1, 'tt100:1:1', 'tt100', 'series', 'Old Key', 1, 1, 100, 'local', 0)",
                (),
            )?;
            Ok(())
        })
        .unwrap();
    tmp.storage
        .set_profile_setting(
            1,
            nuvio_catalog::library::store::WATCHED_PENDING_DELETES_NAMESPACE,
            r#"[{"content_id":"tt100","season":1,"episode":1},{"content_id":"tt100","season":2,"episode":1}]"#,
        )
        .unwrap();
    let marked_prev = mark_previous_watched(&tmp.storage, 1, "tt100", "series", 1, 3, &eps, false, 1000).unwrap();
    assert_eq!(marked_prev, 2, "only S1E1 & S1E2; skips special S0E1");
    let watch_keys: Vec<String> = tmp
        .storage
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT watch_key FROM watched_items WHERE profile_index = 1 AND content_id = 'tt100' ORDER BY watch_key",
            )?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            rows.collect::<Result<Vec<_>, _>>().map_err(AppError::from)
        })
        .unwrap();
    assert_eq!(
        watch_keys,
        vec!["series:tt100:s1e1".to_owned(), "series:tt100:s1e2".to_owned()]
    );
    let pending_raw = tmp
        .storage
        .get_profile_setting(
            1,
            nuvio_catalog::library::store::WATCHED_PENDING_DELETES_NAMESPACE,
        )
        .unwrap()
        .unwrap();
    let pending_items: Vec<serde_json::Value> = serde_json::from_str(&pending_raw).unwrap();
    assert_eq!(pending_items.len(), 1);
    assert_eq!(pending_items[0]["content_id"], "tt100");
    assert_eq!(pending_items[0]["season"], 2);
    assert_eq!(pending_items[0]["episode"], 1);
    let remaining_prog: i64 = tmp
        .storage
        .with_conn(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM watch_progress WHERE profile_index = 1 AND content_id = 'tt100'",
                (),
                |r| r.get(0),
            )
            .map_err(AppError::from)
        })
        .unwrap();
    assert_eq!(remaining_prog, 0, "marked-watched episodes must clear stale watch_progress");
    assert_eq!(
        list_watched_episodes(&tmp.storage, 1, "tt100").unwrap(),
        [(1, 1), (1, 2)].into_iter().collect()
    );
    let marked_s1 = mark_season_watched(&tmp.storage, 1, "tt100", "series", 1, &eps, 2000).unwrap();
    assert_eq!(marked_s1, 2, "skips unaired S1E3");
    let marked_sp = mark_season_watched(&tmp.storage, 1, "tt100", "series", 0, &eps, 3000).unwrap();
    assert_eq!(marked_sp, 1);
    assert!(list_watched_episodes(&tmp.storage, 1, "tt100").unwrap().contains(&(0, 1)));
}

// ─── 6. Person Detail (P1-03 Live Age Calculation) ───

#[test]
fn person_detail_live_age_deceased_leap_day_and_not_hardcoded() {
    // Injectable date checks:
    let today_2027 = NaiveDate::from_ymd_opt(2027, 2, 28).unwrap();
    assert_eq!(calculate_age_on("2000-02-29", None, today_2027), Some(26));
    let today_2027_mar1 = NaiveDate::from_ymd_opt(2027, 3, 1).unwrap();
    assert_eq!(calculate_age_on("2000-02-29", None, today_2027_mar1), Some(27));
    // Deceased ignores today.
    assert_eq!(calculate_age_on("1950-06-10", Some("2020-06-09"), today_2027), Some(69));
    assert_eq!(calculate_age_on("1950-06-10", Some("2020-06-10"), today_2027), Some(70));

    // Verify live `calculate_age` matches `today_iso_date()` and is NOT hardcoded to `2026-04-03`!
    let live_today = today_iso_date();
    let expected = live_today.year() - 2000
        - i32::from((live_today.month(), live_today.day()) < (4, 15));
    assert_eq!(calculate_age("2000-04-15", None), Some(expected));
    if live_today >= NaiveDate::from_ymd_opt(2026, 4, 15).unwrap() {
        assert_ne!(
            calculate_age("2000-04-15", None),
            Some(25),
            "must NOT use hardcoded 2026-04-03 reference bug"
        );
    }

    // Credit deduplication & Popular / Latest / Upcoming rails.
    let mut m_old = preview("tmdb:100", "movie", "Old Hit");
    m_old.popularity = Some(90.0);
    m_old.raw_release_date = Some("2015-05-01".to_owned());
    let mut m_future = preview("tmdb:200", "movie", "Upcoming");
    m_future.popularity = Some(50.0);
    m_future.raw_release_date = Some("2028-01-01".to_owned());
    let mut tv_same_num_id = preview("tmdb:100", "series", "Same Num Series");
    tv_same_num_id.popularity = Some(100.0);
    tv_same_num_id.raw_release_date = Some("2024-01-01".to_owned());
    let person = PersonDetail {
        tmdb_id: 42,
        name: "Actor".to_owned(),
        biography: None,
        birthday: Some("1990-01-01".to_owned()),
        deathday: None,
        place_of_birth: None,
        profile_photo: None,
        known_for: Some("Acting".to_owned()),
        movie_credits: vec![m_old.clone(), m_future.clone(), m_old],
        tv_credits: vec![tv_same_num_id],
    };
    let view = build_person_detail_view_on(person.clone(), NaiveDate::from_ymd_opt(2026, 6, 15).unwrap());
    assert_eq!(view.age, Some(36));
    assert_eq!(view.popular_credits.len(), 3, "movie & series with same numeric tmdb id must not collide");
    assert_eq!(view.popular_credits[0].name, "Same Num Series");
    assert_eq!(view.latest_credits.len(), 2);
    assert_eq!(view.latest_credits[0].name, "Same Num Series");
    assert_eq!(view.upcoming_credits.len(), 1);
    assert_eq!(view.upcoming_credits[0].name, "Upcoming");

    let live_view = build_person_detail_view(person);
    assert_eq!(live_view.age, calculate_age("1990-01-01", None));
}

// ─── 7. TMDB Entity Browse (`vote_count >= 200`) ───

#[test]
fn tmdb_entity_browse_enforces_vote_count_200_floor() {
    assert_eq!(ENTITY_TOP_RATED_MIN_VOTES, 200);
    let target = EntityBrowseTarget::Company {
        id: 420,
        name: Some("Marvel".to_owned()),
        source_type: "movie".to_owned(),
    };
    let top_filters = build_entity_discover_filters(
        &target,
        TmdbEntityMediaType::Movie,
        TmdbEntityRailType::TopRated,
        "en",
        2,
    );
    assert_eq!(top_filters.vote_count_gte, Some(200));
    assert_eq!(top_filters.with_companies.as_deref(), Some("420"));
    assert_eq!(top_filters.page, Some(2));
    assert_eq!(top_filters.sort_by.as_deref(), Some("vote_average.desc"));

    let pop_filters = build_entity_discover_filters(
        &EntityBrowseTarget::Genre {
            id: 28,
            name: "Action".to_owned(),
            media_type: TmdbEntityMediaType::Movie,
        },
        TmdbEntityMediaType::Movie,
        TmdbEntityRailType::Popular,
        "en",
        1,
    );
    assert_eq!(pop_filters.vote_count_gte, None);
    assert_eq!(pop_filters.with_genres.as_deref(), Some("28"));

    let kw_filters = build_entity_discover_filters(
        &EntityBrowseTarget::Keyword {
            id: 9715,
            name: "superhero".to_owned(),
            media_type: TmdbEntityMediaType::Tv,
        },
        TmdbEntityMediaType::Tv,
        TmdbEntityRailType::Recent,
        "en",
        1,
    );
    assert_eq!(kw_filters.with_keywords.as_deref(), Some("9715"));
    assert_eq!(kw_filters.sort_by.as_deref(), Some("first_air_date.desc"));

    let low = MetaPreview { vote_count: Some(199), ..preview("low", "movie", "Low") };
    let exact = MetaPreview { vote_count: Some(200), ..preview("ok", "movie", "OK") };
    let high = MetaPreview { vote_count: Some(5000), ..preview("hi", "movie", "High") };
    let kept = apply_top_rated_vote_floor(vec![low.clone(), exact.clone(), high.clone()], TmdbEntityRailType::TopRated);
    assert_eq!(kept.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), vec!["ok", "hi"]);
    let kept_pop = apply_top_rated_vote_floor(vec![low, exact, high], TmdbEntityRailType::Popular);
    assert_eq!(kept_pop.len(), 3);
    assert_eq!(PosterShape::Poster, kept_pop[0].poster_shape);
    assert_eq!(TmdbEntityKind::Collection.route_value(), "collection");
    assert_eq!(
        TmdbEntityKind::from_route_value("collection"),
        TmdbEntityKind::Collection
    );
}
