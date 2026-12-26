//! Golden parity tests for Phase 3 Track 3B (`nuvio-catalog::library`):
//! - Library auto-status rules, `1500ms` debounce, `+1ms` tiebreak, `srv1:*` sync exclusion
//! - Cross-dimensional faceted filters (`Type`/`Genre`/`Year`/`Watched`), provider sorts, `18`-cap
//! - Collections `pinToTop`, 18 Discover filters, `validate_import_model`, `CollectionJsonPreserver`,
//!   and Folder Detail round-robin `All` tab dedup
//! - `EpisodeReleaseDateParser` across UTC-12, UTC-5 (EST/EDT DST), UTC+0, UTC+2, UTC+14
//! - TV Calendar `150`/`50` targets, `62d`/`60d` retention, refresh tiers, `30m->24h` backoff,
//!   42-cell Month grid, Agenda `today-7..+120d`, `Premiere`/`New Season` badges
//! - Episode Shuffle Bag: 0 immediate repeats over 5 cycles, 96-LRU cap, exclusions, `include_watched`

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, FixedOffset};
use nuvio_catalog::library::*;
use nuvio_catalog::models::{MetaPreview, MetaVideo};
use nuvio_core::{AppError, AppPaths, AppStorage, MasterKeyProvider};
use rand::SeedableRng;
use rand::rngs::StdRng;
use serde_json::{Value, json};

#[derive(Default)]
struct TestKeyProvider(Mutex<Option<[u8; 32]>>);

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

struct TestDir(PathBuf);

impl TestDir {
    fn new(label: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "nuvio_catalog_lib_{label}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn open_storage(&self) -> Arc<AppStorage> {
        let paths = AppPaths::from_roots(self.0.join("data"), self.0.join("cache"), None);
        Arc::new(
            AppStorage::open_with_key_provider(paths, Arc::new(TestKeyProvider::default()))
                .expect("open storage"),
        )
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn lib_item(
    id: &str,
    content_type: &str,
    name: &str,
    status: Option<TrackingListStatus>,
    status_updated_at: i64,
    saved_at_epoch_ms: i64,
) -> LibraryItem {
    LibraryItem {
        id: id.to_owned(),
        content_type: content_type.to_owned(),
        name: name.to_owned(),
        status,
        status_updated_at,
        saved_at_epoch_ms,
        ..LibraryItem::default()
    }
}

fn progress(
    content_id: &str,
    content_type: &str,
    position_ms: i64,
    duration_ms: i64,
    last_updated_epoch_ms: i64,
) -> WatchProgressInput {
    WatchProgressInput {
        content_id: content_id.to_owned(),
        content_type: content_type.to_owned(),
        season: Some(1),
        episode: Some(1),
        position_ms,
        duration_ms,
        last_updated_epoch_ms,
    }
}

fn preview(id: &str, content_type: &str, name: &str) -> MetaPreview {
    MetaPreview {
        id: id.to_owned(),
        content_type: content_type.to_owned(),
        name: name.to_owned(),
        ..MetaPreview::default()
    }
}

fn episode(id: &str, season: i32, ep: i32, released: Option<&str>) -> MetaVideo {
    MetaVideo {
        id: id.to_owned(),
        season: Some(season),
        episode: Some(ep),
        title: Some(format!("Ep S{season}E{ep}")),
        released: released.map(str::to_owned),
        ..MetaVideo::default()
    }
}

// ============================================================================
// 1. Library Engine: Auto-Status, Tabs, Facets, Sort, 18-Cap, SQLite, srv1:*
// ============================================================================

#[test]
fn library_auto_status_transitions_tiebreak_debounce_and_manual_preservation() {
    // Verify status tab rules (All + 5 tabs, Watching/OnHold series-only).
    let tabs = local_library_tabs_with_all();
    assert_eq!(tabs.len(), 6);
    assert_eq!(tabs[0].key, LOCAL_LIBRARY_ALL_KEY);
    let watching_tab = tabs
        .iter()
        .find(|t| t.key == TrackingListStatus::Watching.local_status_key())
        .unwrap();
    let on_hold_tab = tabs
        .iter()
        .find(|t| t.key == TrackingListStatus::OnHold.local_status_key())
        .unwrap();
    let ptw_tab = tabs
        .iter()
        .find(|t| t.key == TrackingListStatus::PlanToWatch.local_status_key())
        .unwrap();
    assert!(watching_tab.supports_content_type("series"));
    assert!(!watching_tab.supports_content_type("movie"));
    assert!(on_hold_tab.supports_content_type("anime"));
    assert!(!on_hold_tab.supports_content_type("movie"));
    assert_eq!(ptw_tab.kind, TrackingLibraryTabKind::Watchlist);
    assert!(ptw_tab.supports_content_type("movie"));

    // Wire values match NuvioDesktop 1:1.
    assert_eq!(TrackingListStatus::Watching.wire_value(), "watching");
    assert_eq!(TrackingListStatus::PlanToWatch.wire_value(), "plantowatch");
    assert_eq!(TrackingListStatus::OnHold.wire_value(), "hold");
    assert_eq!(TrackingListStatus::Completed.wire_value(), "completed");
    assert_eq!(TrackingListStatus::Dropped.wire_value(), "dropped");

    let items = vec![
        // Movie in progress stays PlanToWatch (movies only transition on completion).
        lib_item("tt_mov_prog", "movie", "Movie In Progress", Some(TrackingListStatus::PlanToWatch), 100, 100),
        // Movie completed -> Completed.
        lib_item("tt_mov_done", "movie", "Movie Done", Some(TrackingListStatus::PlanToWatch), 100, 100),
        // Series in progress -> Watching.
        lib_item("tt_ser_prog", "series", "Series Watching", Some(TrackingListStatus::PlanToWatch), 100, 100),
        // Series Watching -> Completed with exact timestamp tie (1000 == 1000) -> +1ms tiebreak!
        lib_item("tt_ser_tie", "series", "Series Tie", Some(TrackingListStatus::Watching), 1000, 100),
        // Series OnHold with newer manual status timestamp (2000 > 1000) -> preserved!
        lib_item("tt_ser_hold", "series", "Series OnHold", Some(TrackingListStatus::OnHold), 2000, 100),
        // Series Dropped at EQUAL timestamp (1000 == 1000) -> preserved (tiebreak only for Watching -> Completed)!
        lib_item("tt_ser_drop_tie", "series", "Series Dropped Tie", Some(TrackingListStatus::Dropped), 1000, 100),
        // Series OnHold explicitly resumed later (3000 > 2000) -> Watching!
        lib_item("tt_ser_resumed", "series", "Series Resumed", Some(TrackingListStatus::OnHold), 2000, 100),
        // Unsupported type ignored.
        lib_item("ch_1", "channel", "Live TV", Some(TrackingListStatus::PlanToWatch), 100, 100),
    ];

    let prog = vec![
        progress("tt_mov_prog", "movie", 500, 2000, 500),
        progress("tt_mov_done", "movie", 1900, 2000, 800), // 95% >= 90%
        progress("tt_ser_prog", "series", 300, 2000, 900),
        progress("tt_ser_hold", "series", 300, 2000, 1000),
        progress("tt_ser_drop_tie", "series", 300, 2000, 1000),
        progress("tt_ser_resumed", "series", 300, 2000, 3000),
    ];
    let watched = vec![WatchedItemInput {
        content_id: "tt_ser_tie".to_owned(),
        content_type: "series".to_owned(),
        season: Some(1),
        episode: Some(1),
        marked_at_epoch_ms: 1000,
    }];
    let fully_watched: HashSet<String> = ["series:tt_ser_tie".to_owned()].into_iter().collect();

    let changes = compute_status_changes(&items, &prog, &watched, &fully_watched);
    let by_id: HashMap<&str, &LibraryStatusChange> =
        changes.iter().map(|c| (c.content_id.as_str(), c)).collect();

    assert!(!by_id.contains_key("tt_mov_prog"));
    assert_eq!(by_id["tt_mov_done"].status, TrackingListStatus::Completed);
    assert_eq!(by_id["tt_mov_done"].status_updated_at, 800);
    assert_eq!(by_id["tt_ser_prog"].status, TrackingListStatus::Watching);
    assert_eq!(by_id["tt_ser_prog"].status_updated_at, 900);
    // Exact +1ms tiebreak on WATCHING -> COMPLETED.
    assert_eq!(by_id["tt_ser_tie"].status, TrackingListStatus::Completed);
    assert_eq!(by_id["tt_ser_tie"].status_updated_at, 1001);
    // Manual ON_HOLD / DROPPED preserved unless newer activity.
    assert!(!by_id.contains_key("tt_ser_hold"));
    assert!(!by_id.contains_key("tt_ser_drop_tie"));
    assert_eq!(by_id["tt_ser_resumed"].status, TrackingListStatus::Watching);
    assert_eq!(by_id["tt_ser_resumed"].status_updated_at, 3000);
    assert!(!by_id.contains_key("ch_1"));

    // Debouncer window is strictly 1500ms.
    let mut debouncer = AutoStatusDebouncer::new();
    assert_eq!(debouncer.debounce_ms(), 1_500);
    debouncer.mark_dirty(10_000);
    assert!(!debouncer.poll_due(11_499));
    assert!(debouncer.is_pending());
    assert!(debouncer.poll_due(11_500));
    assert!(!debouncer.is_pending());
}

#[test]
fn library_store_sqlite_crud_custom_lists_and_srv1_sync_isolation() {
    let tmp = TestDir::new("store");
    let storage = tmp.open_storage();
    let store = LibraryStore::new(storage.clone());

    let normal_movie = LibraryItem {
        id: "tt1234567".to_owned(),
        content_type: "movie".to_owned(),
        name: "The Matrix".to_owned(),
        release_info: Some("1999".to_owned()),
        imdb_rating: Some("8.7".to_owned()),
        genres: vec!["Action".to_owned(), "Sci-Fi".to_owned()],
        saved_at_epoch_ms: 5_000,
        ..LibraryItem::default()
    };
    let server_item = LibraryItem {
        id: "srv1:conn-1:item%3A99".to_owned(),
        content_type: "series".to_owned(),
        name: "Server Show".to_owned(),
        saved_at_epoch_ms: 6_000,
        ..LibraryItem::default()
    };

    assert!(is_server_id(&server_item.id));
    assert!(!is_server_id(&normal_movie.id));

    store.upsert_item(1, &normal_movie).unwrap();
    store.upsert_item(1, &server_item).unwrap();

    // Profile isolation: profile 2 sees zero items from profile 1.
    storage.ensure_profile_exists(2).unwrap();
    assert!(store.load_items(2).unwrap().is_empty());
    assert_eq!(store.load_items(1).unwrap().len(), 2);

    // srv1:* MUST never appear in dirty items for cloud/tracker sync.
    let dirty = store.list_dirty_items(1).unwrap();
    assert_eq!(dirty.len(), 1);
    assert_eq!(dirty[0].id, "tt1234567");

    // Even an auto-status transition on srv1:* leaves dirty = 0 in SQLite.
    let applied = store
        .apply_status_changes(
            1,
            &[LibraryStatusChange {
                content_id: server_item.id.clone(),
                content_type: "series".to_owned(),
                status: TrackingListStatus::Watching,
                status_updated_at: 7_000,
            }],
        )
        .unwrap();
    assert_eq!(applied, 1);
    assert_eq!(store.list_dirty_items(1).unwrap().len(), 1);

    // Deleting srv1:* MUST NOT create a pending cloud delete tombstone.
    assert!(store.remove_item(1, &server_item.id, "series").unwrap());
    assert!(store.list_pending_deletes(1).unwrap().is_empty());

    // Deleting normal item creates pending delete tombstone; mark_clean clears it.
    assert!(store.remove_item(1, "tt1234567", "movie").unwrap());
    let deletes = store.list_pending_deletes(1).unwrap();
    assert_eq!(deletes.len(), 1);
    assert_eq!(deletes[0].content_id, "tt1234567");
    store.mark_clean(1, &[], &deletes).unwrap();
    assert!(store.list_pending_deletes(1).unwrap().is_empty());

    // Custom list metadata CRUD (all 4 privacy variants).
    for (idx, privacy) in [
        LibraryListPrivacy::Private,
        LibraryListPrivacy::Public,
        LibraryListPrivacy::Link,
        LibraryListPrivacy::Friends,
    ]
    .into_iter()
    .enumerate()
    {
        store
            .create_custom_list(
                1,
                format!("list-{idx}"),
                format!("List {idx}"),
                Some("desc".to_owned()),
                privacy,
                100 + idx as i64,
            )
            .unwrap();
    }
    assert!(
        store
            .create_custom_list(1, "bad".to_owned(), "   ".to_owned(), None, LibraryListPrivacy::Private, 200)
            .is_err()
    );
    let updated = store
        .update_custom_list(
            1,
            "list-0",
            "Renamed".to_owned(),
            None,
            LibraryListPrivacy::Public,
            300,
        )
        .unwrap();
    assert_eq!(updated.name, "Renamed");
    assert_eq!(updated.privacy, LibraryListPrivacy::Public);
    assert!(store.delete_custom_list(1, "list-1").unwrap());
    assert_eq!(store.list_custom_lists(1).unwrap().len(), 3);
    assert!(store.list_custom_lists(2).unwrap().is_empty());
}

#[test]
fn library_facets_cross_dimensional_counts_sorts_and_horizontal_18_cap() {
    let mut items = Vec::new();
    let specs = [
        ("m1", "movie", "The Alpha", "2024", &["Action", "Sci-Fi"][..], 10),
        ("m2", "movie", "An Omega", "2024", &["Action"][..], 20),
        ("m3", "movie", "A Beta", "2023", &["Drama"][..], 30),
        ("s1", "series", "Gamma", "2024", &["Sci-Fi", "Drama"][..], 40),
    ];
    for (id, ty, name, year, genres, added) in specs {
        items.push(LibraryItem {
            id: id.to_owned(),
            content_type: ty.to_owned(),
            name: name.to_owned(),
            release_info: Some(year.to_owned()),
            genres: genres.iter().map(|s| (*s).to_owned()).collect(),
            saved_at_epoch_ms: added,
            status: Some(TrackingListStatus::PlanToWatch),
            ..LibraryItem::default()
        });
    }
    let watched_ids: HashSet<&str> = ["m1", "s1"].into_iter().collect();
    let sections = local_library_status_sections(&items);

    // Filter by genre=Sci-Fi, year=2024 -> type counts reflect ONLY matching items (1 movie, 1 series).
    let proj = build_library_vertical_projection(
        &sections,
        LibrarySourceMode::Local,
        None,
        None,
        LibrarySortOption::TitleAsc,
        &HashMap::new(),
        Some("Sci-Fi"),
        Some("2024"),
        LibraryWatchedFilter::All,
        |item| watched_ids.contains(item.id.as_str()),
    );
    assert_eq!(proj.all_types_count, 2);
    assert_eq!(proj.type_counts.get("movie"), Some(&1));
    assert_eq!(proj.type_counts.get("series"), Some(&1));
    assert_eq!(proj.watched_counts.all, 2);
    assert_eq!(proj.watched_counts.watched, 2);
    assert_eq!(proj.watched_counts.unwatched, 0);

    // Filter by watched=Unwatched -> genre counts reflect ONLY unwatched items (m2, m3).
    let unwatched_proj = build_library_vertical_projection(
        &sections,
        LibrarySourceMode::Local,
        None,
        None,
        LibrarySortOption::TitleAsc,
        &HashMap::new(),
        None,
        None,
        LibraryWatchedFilter::Unwatched,
        |item| watched_ids.contains(item.id.as_str()),
    );
    let genre_counts: HashMap<&str, usize> = unwatched_proj
        .available_genres
        .iter()
        .map(|g| (g.key.as_str(), g.count))
        .collect();
    assert_eq!(genre_counts.get("Action"), Some(&1));
    assert_eq!(genre_counts.get("Drama"), Some(&1));
    assert!(!genre_counts.contains_key("Sci-Fi"));
    // Title sort strips leading articles ("A Beta" < "An Omega").
    let titles: Vec<&str> = unwatched_proj
        .entries
        .iter()
        .map(|e| e.item.name.as_str())
        .collect();
    assert_eq!(titles, vec!["A Beta", "An Omega"]);

    // Provider-specific sort options.
    assert_eq!(available_library_sort_options(LibrarySourceMode::Local).len(), 4);
    assert_eq!(available_library_sort_options(LibrarySourceMode::Trakt).len(), 5);
    assert_eq!(available_library_sort_options(LibrarySourceMode::Simkl).len(), 5);
    assert_eq!(available_library_sort_options(LibrarySourceMode::Mdblist).len(), 7);
    assert_eq!(
        effective_library_sort_option(LibrarySortOption::ReleasedDesc, LibrarySourceMode::Local),
        LibrarySortOption::AddedDesc
    );
    assert_eq!(
        effective_library_sort_option(LibrarySortOption::ReleasedDesc, LibrarySourceMode::Trakt),
        LibrarySortOption::Default
    );
    assert_eq!(
        effective_library_sort_option(LibrarySortOption::ReleasedDesc, LibrarySourceMode::Mdblist),
        LibrarySortOption::ReleasedDesc
    );

    // Horizontal mode caps shelves at 18 items while Vertical keeps all 25.
    let big_items: Vec<LibraryItem> = (0..25)
        .map(|i| lib_item(&format!("m{i}"), "movie", &format!("M {i:02}"), Some(TrackingListStatus::PlanToWatch), 100, i))
        .collect();
    let big_sections = local_library_status_sections(&big_items);
    let previews = build_horizontal_preview_sections(
        &big_sections,
        LibrarySortOption::AddedDesc,
        LibrarySourceMode::Local,
        &HashMap::new(),
    );
    assert_eq!(previews[0].items.len(), LIBRARY_SECTION_PREVIEW_LIMIT);
    assert_eq!(previews[0].items.len(), 18);
    assert_eq!(previews[0].total_count, 25);
    assert!(previews[0].has_more);
    let vert = build_library_vertical_projection(
        &big_sections,
        LibrarySourceMode::Local,
        None,
        None,
        LibrarySortOption::AddedDesc,
        &HashMap::new(),
        None,
        None,
        LibraryWatchedFilter::All,
        |_| false,
    );
    assert_eq!(vert.entries.len(), 25);
}

// ============================================================================
// 2. Collections: pinToTop, 18 Discover Filters, Validator, Preserver, Round-Robin
// ============================================================================

#[test]
fn collections_pin_to_top_discover_filters_validator_preserver_and_round_robin() {
    // 1. pinToTop invariant preserving relative order in each partition.
    let ordered = enforce_pinned_collections_at_top(&[
        CollectionModel { id: "u1".into(), title: "U1".into(), pin_to_top: false, ..Default::default() },
        CollectionModel { id: "p1".into(), title: "P1".into(), pin_to_top: true, ..Default::default() },
        CollectionModel { id: "u2".into(), title: "U2".into(), pin_to_top: false, ..Default::default() },
        CollectionModel { id: "p2".into(), title: "P2".into(), pin_to_top: true, ..Default::default() },
    ]);
    let ids: Vec<&str> = ordered.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, vec!["p1", "p2", "u1", "u2"]);

    // 2. All 18 TMDB Discover filters + presets + ID parsing.
    assert_eq!(tmdb_presets().len(), 11);
    assert_eq!(parse_tmdb_id("https://www.themoviedb.org/collection/12345-star-wars"), Some(12345));
    assert_eq!(parse_tmdb_id("https://example.com/?id=99"), Some(99));

    let filters = TmdbCollectionFilters {
        with_genres: Some("28,878".into()),
        without_genres: Some("27".into()),
        release_date_gte: Some("2020-01-01".into()),
        release_date_lte: Some("2025-12-31".into()),
        vote_average_gte: Some(7.0),
        vote_average_lte: Some(9.5),
        vote_count_gte: Some(500),
        with_original_language: Some("en".into()),
        with_origin_country: Some("US".into()),
        with_keywords: Some("42".into()),
        without_keywords: Some("99".into()),
        with_companies: Some("420".into()),
        without_companies: Some("10".into()),
        with_networks: Some("213".into()),
        year: Some(2024),
        watch_region: None, // defaults to US
        with_watch_providers: Some("8".into()),
        without_watch_providers: Some("9".into()),
    };
    let src = CollectionSource {
        provider: "tmdb".into(),
        tmdb_source_type: Some("DISCOVER".into()),
        sort_by: Some("vote_average.desc".into()),
        ..Default::default()
    };
    let mq = build_discover_query(&src, TmdbCollectionSourceType::Discover, TmdbCollectionMediaType::Movie, "en-US", 2, &filters);
    assert_eq!(mq.get("year").map(String::as_str), Some("2024"));
    assert_eq!(mq.get("primary_release_date.gte").map(String::as_str), Some("2020-01-01"));
    assert_eq!(mq.get("watch_region").map(String::as_str), Some("US"));
    assert_eq!(mq.get("with_watch_monetization_types").map(String::as_str), Some("flatrate|free|ads|rent|buy"));
    assert_eq!(mq.get("with_companies").map(String::as_str), Some("420"));
    assert_eq!(mq.get("without_keywords").map(String::as_str), Some("99"));

    let tq = build_discover_query(&src, TmdbCollectionSourceType::Discover, TmdbCollectionMediaType::Tv, "en-US", 1, &filters);
    assert_eq!(tq.get("first_air_date_year").map(String::as_str), Some("2024"));
    assert_eq!(tq.get("first_air_date.lte").map(String::as_str), Some("2025-12-31"));

    // 3. Validator rejections.
    assert!(!validate_collection_json("").valid);
    assert!(!validate_collection_json("{}").valid);
    assert!(matches!(
        validate_import_model(&[CollectionModel { id: " ".into(), title: "X".into(), ..Default::default() }]),
        Err(CollectionImportError::BlankCollectionId { .. })
    ));
    assert!(matches!(
        validate_import_model(&[
            CollectionModel { id: "dup".into(), title: "A".into(), ..Default::default() },
            CollectionModel { id: "dup".into(), title: "B".into(), ..Default::default() },
        ]),
        Err(CollectionImportError::DuplicateCollectionId { .. })
    ));
    assert!(matches!(
        validate_import_model(&[CollectionModel {
            id: "c1".into(),
            title: "C1".into(),
            backdrop_image_url: Some("javascript:alert(1)".into()),
            ..Default::default()
        }]),
        Err(CollectionImportError::UnsafeUrl { .. })
    ));
    assert!(matches!(
        validate_import_model(&[CollectionModel {
            id: "c1".into(),
            title: "C1".into(),
            folders: vec![CollectionFolder {
                id: "f1".into(),
                title: "F1".into(),
                sources: vec![CollectionSource {
                    provider: "trakt".into(),
                    trakt_list_id: Some(0),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        }]),
        Err(CollectionImportError::InvalidTraktListId { .. })
    ));

    // 4. CollectionJsonPreserver lossless unknown-field round-trip (all 4 levels!).
    let original_json = json!([{
        "id": "col-1",
        "title": "Sci-Fi",
        "pinToTop": false,
        "viewMode": "TABBED_GRID",
        "showAllTab": true,
        "futureCollectionMeta": { "owner": "nuvio-v2", "tier": 9 },
        "folders": [{
            "id": "fold-1",
            "title": "Classics",
            "tileShape": "landscape",
            "futureFolderFlag": true,
            "sources": [{
                "provider": "addon",
                "addonId": "cinemeta",
                "type": "movie",
                "catalogId": "top",
                "futureSourceTag": "keep-me"
            }],
            "catalogSources": [{
                "addonId": "cinemeta",
                "type": "movie",
                "catalogId": "top",
                "futureLegacyTag": "also-keep"
            }]
        }]
    }]);
    let raw_str = serde_json::to_string(&original_json).unwrap();
    let tmp = TestDir::new("collections");
    let store = CollectionStore::new(tmp.open_storage());
    let mut imported = store.import_json(1, &raw_str).unwrap();
    // Edit known field and save back to SQLite.
    imported[0].title = "Sci-Fi Updated".into();
    imported[0].pin_to_top = true;
    store.save_collections(1, &imported).unwrap();
    let exported_str = store.export_json(1).unwrap();
    let exported: Value = serde_json::from_str(&exported_str).unwrap();

    assert_eq!(exported[0]["title"], "Sci-Fi Updated");
    assert_eq!(exported[0]["pinToTop"], true);
    assert_eq!(exported[0]["futureCollectionMeta"]["owner"], "nuvio-v2");
    assert_eq!(exported[0]["futureCollectionMeta"]["tier"], 9);
    assert_eq!(exported[0]["folders"][0]["futureFolderFlag"], true);
    assert_eq!(exported[0]["folders"][0]["sources"][0]["futureSourceTag"], "keep-me");
    assert_eq!(exported[0]["folders"][0]["catalogSources"][0]["futureLegacyTag"], "also-keep");

    // 5. Folder Detail round-robin All tab with case-insensitive (type, id) dedup.
    let tab_a = FolderTab {
        label: "A".into(),
        source_key: Some("a".into()),
        items: vec![
            preview("id1", "movie", "M1"),
            preview("id2", "movie", "M2"),
            preview("id3", "movie", "M3"),
        ],
        is_all_tab: false,
    };
    let tab_b = FolderTab {
        label: "B".into(),
        source_key: Some("b".into()),
        items: vec![
            preview("id1", "MOVIE", "M1 dup"), // deduped!
            preview("id4", "series", "S4"),
        ],
        is_all_tab: false,
    };
    let tabs = build_folder_tabs(&imported[0], vec![tab_a, tab_b]);
    assert!(tabs[0].is_all_tab);
    let all_ids: Vec<&str> = tabs[0].items.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(all_ids, vec!["id1", "id2", "id4", "id3"]);
}

// ============================================================================
// 3. EpisodeReleaseDateParser & TV Calendar
// ============================================================================

#[test]
fn episode_release_date_parser_timezone_and_dst_safety() {
    let offsets = [
        FixedOffset::west_opt(12 * 3600).unwrap(), // UTC-12
        FixedOffset::west_opt(5 * 3600).unwrap(),  // UTC-5 (EST)
        FixedOffset::east_opt(0).unwrap(),         // UTC+0
        FixedOffset::east_opt(2 * 3600).unwrap(),  // UTC+2
        FixedOffset::east_opt(14 * 3600).unwrap(), // UTC+14
    ];

    // Plain ISO date NEVER shifts calendar day across ANY UTC offset.
    for tz in &offsets {
        assert_eq!(
            parse_episode_release_local_date(Some("2026-03-08"), tz).as_deref(),
            Some("2026-03-08")
        );
        assert_eq!(
            parse_episode_release_local_date(Some("2026-12-31"), tz).as_deref(),
            Some("2026-12-31")
        );
        assert_eq!(
            parse_episode_release_epoch_ms(Some("2026-03-08"), tz),
            Some(iso_epoch_day("2026-03-08").unwrap() * MILLIS_PER_DAY)
        );
    }

    // Zoned timestamp converts accurately across UTC-12 -> UTC+14.
    let zoned = "2026-06-15T23:30:00Z";
    assert_eq!(parse_episode_release_local_date(Some(zoned), &offsets[0]).as_deref(), Some("2026-06-15")); // UTC-12 = 11:30
    assert_eq!(parse_episode_release_local_date(Some(zoned), &offsets[1]).as_deref(), Some("2026-06-15")); // UTC-5 = 18:30
    assert_eq!(parse_episode_release_local_date(Some(zoned), &offsets[2]).as_deref(), Some("2026-06-15")); // UTC+0 = 23:30
    assert_eq!(parse_episode_release_local_date(Some(zoned), &offsets[3]).as_deref(), Some("2026-06-16")); // UTC+2 = 01:30 next day
    assert_eq!(parse_episode_release_local_date(Some(zoned), &offsets[4]).as_deref(), Some("2026-06-16")); // UTC+14 = 13:30 next day

    // US Eastern DST spring-forward (2026-03-08 07:00Z = 03:00 EDT, 06:59Z = 01:59 EST).
    let ny_local_date = |epoch_ms: i64| -> Option<String> {
        let spring_forward = parse_zoned_iso_datetime_to_epoch_ms("2026-03-08T07:00:00Z")?;
        let fall_back = parse_zoned_iso_datetime_to_epoch_ms("2026-11-01T06:00:00Z")?;
        let offset_h = if epoch_ms >= spring_forward && epoch_ms < fall_back {
            -4
        } else {
            -5
        };
        let tz = FixedOffset::east_opt(offset_h * 3600)?;
        DateTime::from_timestamp_millis(epoch_ms)
            .map(|dt| dt.with_timezone(&tz).format("%Y-%m-%d").to_string())
    };
    // 2026-03-09T04:30Z -> 2026-03-09 00:30 EDT (would be 2026-03-08 23:30 under EST!).
    assert_eq!(
        parse_episode_release_local_date_with_fn(Some("2026-03-09T04:30:00Z"), ny_local_date).as_deref(),
        Some("2026-03-09")
    );
    // 2026-11-02T04:30Z -> 2026-11-01 23:30 EST (after fall-back; would be 2026-11-02 00:30 under EDT!).
    assert_eq!(
        parse_episode_release_local_date_with_fn(Some("2026-11-02T04:30:00Z"), ny_local_date).as_deref(),
        Some("2026-11-01")
    );
    // Plain date still never shifts under DST converter!
    assert_eq!(
        parse_episode_release_local_date_with_fn(Some("2026-03-08"), ny_local_date).as_deref(),
        Some("2026-03-08")
    );

    // Naive datetime keeps local civil date and interprets instant in viewer's offset.
    let plus2 = offsets[3];
    assert_eq!(
        parse_episode_release_local_date(Some("2026-05-10T21:00:00"), &plus2).as_deref(),
        Some("2026-05-10")
    );
    assert_eq!(
        parse_episode_release_epoch_ms(Some("2026-05-10T21:00:00"), &plus2),
        parse_zoned_iso_datetime_to_epoch_ms("2026-05-10T19:00:00Z")
    );

    // Embedded date fallback, leap year check, malformed/UTF-8 safety.
    assert_eq!(parse_episode_release_local_date(Some("airs 2026-04-20 evening"), &offsets[2]).as_deref(), Some("2026-04-20"));
    assert_eq!(parse_iso_calendar_date(Some("2024-02-29")).as_deref(), Some("2024-02-29"));
    assert_eq!(parse_iso_calendar_date(Some("2025-02-29")), None);
    for bad in ["", "not-a-date", "2026-13-01", "€€€€-01-01", "2026-01-01T25:00:00Z", "12026-01-01"] {
        assert_eq!(parse_episode_release_local_date(Some(bad), &offsets[2]), None);
        assert_eq!(parse_episode_release_epoch_ms(Some(bad), &offsets[2]), None);
    }
}

#[test]
fn calendar_targets_retention_refresh_backoff_month_grid_and_agenda_badges() {
    let utc = FixedOffset::east_opt(0).unwrap();
    let today_iso = "2026-06-01";
    let today_day = iso_epoch_day(today_iso).unwrap();
    let now_ms = today_day * MILLIS_PER_DAY;

    // 1. Target priority (150 cap + upcoming overflow) & exclusions.
    let mut library = Vec::new();
    library.push(lib_item("mov-1", "movie", "Excluded Movie", Some(TrackingListStatus::Watching), now_ms, now_ms));
    library.push(lib_item("srv1:c:1", "series", "Excluded Server", Some(TrackingListStatus::Watching), now_ms, now_ms));
    library.push(lib_item("drop-1", "series", "Dropped", Some(TrackingListStatus::Dropped), now_ms, now_ms));
    library.push(lib_item("hold-1", "series", "On Hold", Some(TrackingListStatus::OnHold), now_ms, now_ms));
    library.push(LibraryItem {
        id: "mdb-ro".into(),
        content_type: "series".into(),
        name: "ReadOnly Dynamic".into(),
        list_keys: ["mdblist:dynamic:1".to_owned()].into_iter().collect(),
        saved_at_epoch_ms: now_ms,
        ..LibraryItem::default()
    });
    for i in 0..155 {
        library.push(lib_item(
            &format!("lib-{i:03}"),
            "series",
            &format!("Show {i:03}"),
            Some(TrackingListStatus::PlanToWatch),
            now_ms,
            now_ms - (i as i64) * 1000,
        ));
    }
    library.push(lib_item("done-1", "series", "Completed Show", Some(TrackingListStatus::Completed), now_ms, now_ms + 999));

    let recent_prog = vec![CalendarProgressInput {
        parent_meta_id: "recent-1".into(),
        parent_meta_type: "series".into(),
        title: "Recent Show".into(),
        poster: None,
        background: None,
        logo: None,
        last_updated_epoch_ms: now_ms - CALENDAR_DAY_MS,
    }];
    let upcoming_ids: HashSet<String> = ["lib-154".to_owned()].into_iter().collect();
    let targets = calendar_targets(
        &library,
        &recent_prog,
        now_ms,
        &HashSet::new(),
        &[],
        &HashMap::new(),
        &upcoming_ids,
        CALENDAR_MAX_TARGETS,
    );
    assert_eq!(targets[0].content_id, "recent-1");
    assert_eq!(targets.len(), CALENDAR_MAX_TARGETS + 1); // 150 + 1 upcoming overflow
    assert!(targets.iter().all(|t| t.content_id != "mov-1"
        && t.content_id != "srv1:c:1"
        && t.content_id != "drop-1"
        && t.content_id != "hold-1"
        && t.content_id != "mdb-ro"
        && t.content_id != "done-1"));
    assert!(targets.iter().any(|t| t.content_id == "lib-154"));

    // 2. Premiere candidates capped at 50, excluding older years.
    let mut prem_lib = Vec::new();
    for i in 0..60 {
        prem_lib.push(LibraryItem {
            id: format!("prem-{i:02}"),
            content_type: "series".into(),
            name: format!("Prem {i}"),
            release_info: Some("2026".into()),
            saved_at_epoch_ms: now_ms + i,
            ..LibraryItem::default()
        });
    }
    prem_lib.push(LibraryItem {
        id: "prem-old".into(),
        content_type: "series".into(),
        name: "Old".into(),
        release_info: Some("2020".into()),
        saved_at_epoch_ms: now_ms + 999,
        ..LibraryItem::default()
    });
    let prems = calendar_premiere_candidates(
        &prem_lib,
        &HashSet::new(),
        &HashSet::new(),
        &HashSet::new(),
        &HashMap::new(),
        &HashSet::new(),
        2026,
        CALENDAR_MAX_PREMIERE_CANDIDATES,
    );
    assert_eq!(prems.len(), 50);
    assert!(prems.iter().all(|p| p.content_id != "prem-old"));

    // 3. 62d past window + 60-episode cap + balanced upcoming reservation.
    let mut eps = Vec::new();
    for d in -70..=40 {
        eps.push(CalendarEpisode {
            video_id: format!("ep-{d}"),
            season: 1,
            episode: (d + 100) as i32,
            title: None,
            released: iso_date_from_epoch_day(today_day + d),
            thumbnail: None,
        });
    }
    let trimmed = trim_calendar_episodes(&eps, now_ms, &utc);
    assert_eq!(trimmed.len(), CALENDAR_MAX_EPISODES);
    let min_date = iso_date_from_epoch_day(today_day - 62);
    assert!(trimmed.iter().all(|e| e.released >= min_date));
    let upcoming_count = trimmed.iter().filter(|e| e.released.as_str() > today_iso).count();
    assert!(upcoming_count >= 30);

    // 4. Refresh tiers: 3h / 2d / 7d / 14d / 30d + retry backoff 30m -> 24h.
    let soon = vec![CalendarEpisode {
        video_id: "u1".into(),
        season: 1,
        episode: 2,
        title: None,
        released: iso_date_from_epoch_day(today_day + 1),
        thumbnail: None,
    }];
    assert_eq!(
        next_calendar_refresh_at(&soon, now_ms, false, &utc),
        (today_day + 1) * MILLIS_PER_DAY + CALENDAR_AFTER_AIR_MS
    );
    let recent_aired = vec![CalendarEpisode {
        video_id: "a1".into(),
        season: 1,
        episode: 1,
        title: None,
        released: iso_date_from_epoch_day(today_day - 5),
        thumbnail: None,
    }];
    assert_eq!(
        next_calendar_refresh_at(&recent_aired, now_ms, false, &utc),
        now_ms + CALENDAR_AIRING_RECHECK_MS
    );
    let older_aired = vec![CalendarEpisode {
        video_id: "o1".into(),
        season: 1,
        episode: 1,
        title: None,
        released: iso_date_from_epoch_day(today_day - 30),
        thumbnail: None,
    }];
    assert_eq!(
        next_calendar_refresh_at(&older_aired, now_ms, false, &utc),
        now_ms + CALENDAR_MAX_WAIT_MS
    );
    assert_eq!(next_calendar_refresh_at(&[], now_ms, false, &utc), now_ms + CALENDAR_IDLE_RECHECK_MS);
    assert_eq!(next_calendar_refresh_at(&[], now_ms, true, &utc), now_ms + CALENDAR_ENDED_RECHECK_MS);

    assert_eq!(calendar_retry_at(1, 0), 30 * 60_000);
    assert_eq!(calendar_retry_at(2, 0), 60 * 60_000);
    assert_eq!(calendar_retry_at(3, 0), 2 * 3_600_000);
    assert_eq!(calendar_retry_at(10, 0), CALENDAR_DAY_MS);

    // 5. MONTH 42-cell grid (Monday=1 vs Sunday=7) & AGENDA today-7..+120d + badges.
    let series = vec![CalendarSeries {
        content_id: "s1".into(),
        content_type: "series".into(),
        name: "My Show".into(),
        poster: Some("https://img.example/p.jpg".into()),
        background: None,
        logo: None,
        episodes: vec![
            CalendarEpisode { video_id: "e0".into(), season: 1, episode: 1, title: Some("Too Old".into()), released: iso_date_from_epoch_day(today_day - 10), thumbnail: None },
            CalendarEpisode { video_id: "e1".into(), season: 1, episode: 1, title: Some("Pilot".into()), released: today_iso.into(), thumbnail: None },
            CalendarEpisode { video_id: "e2".into(), season: 2, episode: 1, title: Some("Return".into()), released: today_iso.into(), thumbnail: None },
            CalendarEpisode { video_id: "e3".into(), season: 2, episode: 2, title: Some("Too Far".into()), released: iso_date_from_epoch_day(today_day + 125), thumbnail: None },
        ],
        fetched_at: now_ms,
        next_refresh_at: now_ms + CALENDAR_DAY_MS,
    }];
    let agenda = build_agenda_days(&series, today_day, &utc);
    assert_eq!(agenda.len(), 1);
    assert_eq!(agenda[0].entries.len(), 2);
    assert_eq!(classify_calendar_badge(&agenda[0].entries[0], today_iso, now_ms, &utc), CalendarBadge::Premiere);
    assert_eq!(classify_calendar_badge(&agenda[0].entries[1], today_iso, now_ms, &utc), CalendarBadge::NewSeason);

    let ui = build_calendar_ui_state(&series, today_day, false, true, &utc);
    let mon_grid = build_month_grid(CalendarMonth::new(2026, 6), 1, today_day, &ui.days_by_date);
    let sun_grid = build_month_grid(CalendarMonth::new(2026, 6), 7, today_day, &ui.days_by_date);
    assert_eq!(mon_grid.len(), 42);
    assert_eq!(sun_grid.len(), 42);
    // 2026-06-01 is a Monday -> cell 0 for Monday-start, cell 1 for Sunday-start.
    assert!(mon_grid[0].in_month && mon_grid[0].is_today);
    assert!(!sun_grid[0].in_month && sun_grid[1].is_today);

    // 6. SQLite CalendarStore persistence & 60d stale eviction.
    let tmp = TestDir::new("calendar");
    let store = CalendarStore::new(tmp.open_storage());
    let mut stale_show = series[0].clone();
    stale_show.content_id = "stale-1".into();
    stale_show.fetched_at = now_ms - CALENDAR_STALE_MS - 1;
    store.upsert_series(1, &series[0], 0).unwrap();
    store.upsert_series(1, &stale_show, 0).unwrap();
    assert_eq!(store.prune_stale(1, &HashSet::new(), now_ms).unwrap(), 1);
    let remaining = store.load_all(1).unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].0.content_id, "s1");
}

// ============================================================================
// 4. Episode Shuffle Bag: 0 Immediate Repeats (5 Cycles), 96-LRU, Exclusions
// ============================================================================

#[test]
fn shuffle_bag_five_cycles_no_immediate_repeat_exclusions_96_lru_and_persistence() {
    let utc = FixedOffset::east_opt(0).unwrap();
    let today = "2026-06-01";

    // Excludes specials (S0), future/unaired episodes, and unavailable future seasons.
    let mut videos = vec![
        episode("spec", 0, 1, Some("2020-01-01")),
        episode("unaired", 1, 9, Some("2026-12-01")),
        episode("fut-s", 2, 1, Some("2027-01-01")),
        episode("fut-s2", 2, 2, None), // belongs to unavailable future season 2 -> excluded!
    ];
    for i in 1..=5 {
        videos.push(episode(&format!("e{i}"), 1, i, Some("2024-01-01")));
    }

    let watched: HashSet<(i32, i32)> = [(1, 1)].into_iter().collect();
    let mut progress_map = HashMap::new();
    progress_map.insert((1, 2), progress("sh1", "series", 950, 1000, 100)); // 95% completed!

    let mut picker = RandomEpisodePicker::new("sh1", &videos, &watched, &progress_map, today, &utc);
    assert_eq!(picker.count(false), 3); // e3, e4, e5
    assert_eq!(picker.count(true), 5);  // e1..e5

    // Verify 0 immediate repeats over 5 full bag cycles (15 picks unwatched, 25 picks include_watched).
    let mut rng = StdRng::seed_from_u64(42);
    let mut prev: Option<String> = None;
    for _ in 0..(3 * 5) {
        let picked = picker.pick(false, None, true, &mut rng).unwrap();
        assert!(matches!(picked.id.as_str(), "e3" | "e4" | "e5"));
        assert_ne!(prev.as_deref(), Some(picked.id.as_str()));
        prev = Some(picked.id);
    }

    let mut picker_all = RandomEpisodePicker::new("sh1", &videos, &watched, &progress_map, today, &utc);
    let mut prev_all: Option<String> = None;
    for _ in 0..(5 * 5) {
        let picked = picker_all.pick(true, None, true, &mut rng).unwrap();
        assert_ne!(prev_all.as_deref(), Some(picked.id.as_str()));
        prev_all = Some(picked.id);
    }

    // Current episode is always excluded.
    let curr_excluded = picker_all.pick(true, Some((1, 3)), true, &mut rng).unwrap();
    assert_ne!(curr_excluded.episode, Some(3));

    // Bounded 96-LRU cap.
    let shuffle = EpisodeShuffle::new();
    for i in 0..100 {
        let id = format!("show-{i:03}");
        let picked = shuffle.select(
            1,
            &id,
            &videos,
            true,
            &HashSet::new(),
            &HashMap::new(),
            ShuffleSurface::Detail,
            None,
            0,
            None,
            today,
            &utc,
            &mut rng,
        );
        assert!(picked.is_some());
    }
    assert_eq!(shuffle.session_count(), SHUFFLE_MAX_SESSIONS);
    assert_eq!(shuffle.session_count(), 96);
    assert!(!shuffle.has_session(1, "show-000", ShuffleSurface::Detail, true));
    assert!(!shuffle.has_session(1, "show-003", ShuffleSurface::Detail, true));
    assert!(shuffle.has_session(1, "show-004", ShuffleSurface::Detail, true));
    assert!(shuffle.has_session(1, "show-099", ShuffleSurface::Detail, true));

    // SQLite `profile_settings` (`shuffle_state`) persistence scoped by profile.
    let tmp = TestDir::new("shuffle");
    let storage = tmp.open_storage();
    let mut profile = EpisodeShuffleProfile {
        available: true,
        shows: HashMap::new(),
        history: HashMap::new(),
    };
    profile.shows.insert(
        "sh1".into(),
        EpisodeShuffleSettings {
            enabled: true,
            include_watched: false,
        },
    );
    profile.history.insert("sh1".into(), picker.export_history());
    save_shuffle_profile(&storage, 1, &profile).unwrap();
    assert_eq!(load_shuffle_profile(&storage, 1).unwrap(), profile);
    assert!(storage.get_profile_setting(1, SHUFFLE_STATE_NAMESPACE).unwrap().is_some());
    assert!(!load_shuffle_profile(&storage, 2).unwrap().available);
}
