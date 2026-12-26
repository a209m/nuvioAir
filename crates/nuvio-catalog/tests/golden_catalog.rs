use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nuvio_catalog::mdblist::{
    MdbListApiClient, MdbListAuthClient, MdbListAuthScope, MdbListDevicePollResult,
    MdbListHttpClient, MdbListHttpRequest, MdbListItemType, MdbListLibraryItem, MdbListMedia,
    MdbListRatingsCredential, MdbListRatingsService, MdbListScrobbleAction, MdbListScrobblePayload,
    MdbListSettings, RottenTomatoesStatus, mdblist_api_key_vault_key, oldest_first,
    parse_mdblist_ratings, parse_mdblist_ratings_batch, rotten_tomatoes_status,
    validate_verification_url,
};
use nuvio_catalog::models::{MetaDetails, MetaTrailer, MetaVideo, PosterShape};
use nuvio_catalog::seriesgraph::{
    AddonEpisodeAirDate, ExternalEpisodeRating, ImdbEpisodeRatingsRepository, SeriesGraphClient,
    align_episode_ratings, iso_epoch_day,
};
use nuvio_catalog::tmdb::{
    LANGUAGE_DEFAULT_REGIONS, TTL_6H, TmdbCaches, TmdbClient, TmdbCollectionPart,
    TmdbCollectionResponse, TmdbCreditsResponse, TmdbCrewMember, TmdbDetailsResponse,
    TmdbDiscoverFilters, TmdbEnrichment, TmdbEntityMediaType, TmdbEpisodeEnrichment, TmdbImage,
    TmdbMovieReleaseDateCountry, TmdbReleaseDate, TmdbSettings, TmdbTvContentRating, TtlLruCache,
    apply_enrichment, build_directors, build_writers, contains_cjk_or_hangul,
    is_talk_show_guest_appearance, map_collection_response, normalize_tmdb_language,
    original_tmdb_image_url, preferred_age_rating_regions, resolve_person_name,
    select_best_localized_image_path, select_movie_age_rating, select_tv_age_rating,
    tmdb_api_key_vault_key, tmdb_image_languages,
};
use nuvio_core::{AppError, AppPaths, AppStorage, MDBLIST_SCROBBLE_APP_NAME, RuntimeConfig};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

// ─── In-process HTTP/1.1 mock server (zero live network) ───

#[derive(Debug, Clone)]
struct RecordedReq {
    method: String,
    path: String,
    query: String,
    headers: HashMap<String, String>,
    body: String,
}

#[derive(Debug, Clone)]
struct MockResp {
    status: u16,
    reason: &'static str,
    headers: Vec<(String, String)>,
    body: String,
    delay: Duration,
}

impl MockResp {
    fn json(status: u16, body: String) -> Self {
        let reason = match status {
            200 => "OK",
            204 => "No Content",
            401 => "Unauthorized",
            409 => "Conflict",
            429 => "Too Many Requests",
            500 => "Internal Server Error",
            503 => "Service Unavailable",
            _ => "Status",
        };
        Self {
            status,
            reason,
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body,
            delay: Duration::ZERO,
        }
    }

    fn with_header(mut self, k: &str, v: &str) -> Self {
        self.headers.push((k.to_owned(), v.to_owned()));
        self
    }

    fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
}

struct MockServer {
    base_url: String,
    recorded: Arc<Mutex<Vec<RecordedReq>>>,
    _handle: tokio::task::JoinHandle<()>,
}

impl MockServer {
    async fn start<F>(handler: F) -> Self
    where
        F: Fn(&RecordedReq) -> MockResp + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let rec_clone = recorded.clone();
        let handler = Arc::new(handler);

        let handle = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let rec = rec_clone.clone();
                let h = handler.clone();
                tokio::spawn(async move {
                    let _ = handle_conn(stream, rec, h).await;
                });
            }
        });

        Self {
            base_url: format!("http://{addr}"),
            recorded,
            _handle: handle,
        }
    }

    fn requests(&self) -> Vec<RecordedReq> {
        self.recorded.lock().unwrap().clone()
    }
}

async fn handle_conn(
    mut stream: TcpStream,
    recorded: Arc<Mutex<Vec<RecordedReq>>>,
    handler: Arc<dyn Fn(&RecordedReq) -> MockResp + Send + Sync>,
) -> std::io::Result<()> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];

    let header_end = loop {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
            break pos;
        }
    };

    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let req_line = lines.next().unwrap_or_default();
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_owned();
    let target = parts.next().unwrap_or("/");
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_owned(), q.to_owned()),
        None => (target.to_owned(), String::new()),
    };

    let mut headers = HashMap::new();
    let mut content_length = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_owned();
            if key == "content-length" {
                content_length = val.parse().unwrap_or(0);
            }
            headers.insert(key, val);
        }
    }

    let body_start = header_end + 4;
    while buf.len() < body_start + content_length {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body = String::from_utf8_lossy(&buf[body_start..body_start + content_length.min(buf.len() - body_start)])
        .into_owned();

    let req = RecordedReq {
        method,
        path,
        query,
        headers,
        body,
    };
    recorded.lock().unwrap().push(req.clone());

    let resp = handler(&req);
    if !resp.delay.is_zero() {
        tokio::time::sleep(resp.delay).await;
    }

    let mut raw = format!(
        "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        resp.status,
        resp.reason,
        resp.body.len()
    );
    for (k, v) in resp.headers {
        raw.push_str(&format!("{k}: {v}\r\n"));
    }
    raw.push_str("\r\n");
    raw.push_str(&resp.body);
    stream.write_all(raw.as_bytes()).await?;
    stream.flush().await
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

struct TempStorage {
    dir: PathBuf,
    storage: Arc<AppStorage>,
}

impl TempStorage {
    fn new(label: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "nuvio_catalog_test_{label}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let paths = AppPaths::from_roots(dir.join("data"), dir.join("cache"), None);
        let storage = Arc::new(AppStorage::open_with_key_provider(paths, Arc::new(MemKeyProvider::new())).unwrap());
        Self { dir, storage }
    }
}

impl Drop for TempStorage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

struct MemKeyProvider(Mutex<Option<[u8; 32]>>);
impl MemKeyProvider {
    fn new() -> Self {
        Self(Mutex::new(None))
    }
}
impl nuvio_core::MasterKeyProvider for MemKeyProvider {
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

fn test_tmdb_client(base_url: &str, storage: Option<Arc<AppStorage>>) -> TmdbClient {
    let settings = TmdbSettings {
        enabled: true,
        api_key: "custom_tmdb_key".to_owned(),
        ..Default::default()
    };
    let caches = Arc::new(TmdbCaches::new(storage));
    TmdbClient::new(RuntimeConfig::default(), settings)
        .unwrap()
        .with_base_url(base_url)
        .with_caches(caches)
        .with_retry_timing(15, 250)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

// ─── 1. TMDB Stress, Bounded LRU, 429/503 Retry, Vault & Endpoints ───

#[tokio::test]
async fn tmdb_50_parallel_lookups_bounded_lru_and_429_503_retries() {
    let hits_429 = Arc::new(AtomicUsize::new(0));
    let hits_503 = Arc::new(AtomicUsize::new(0));
    let h429 = hits_429.clone();
    let h503 = hits_503.clone();

    let server = MockServer::start(move |req| {
        if req.path == "/movie/42900" {
            let n = h429.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                return MockResp::json(429, "{}".to_owned()).with_header("Retry-After", "0");
            }
            return MockResp::json(200, json!({ "title": "Recovered 429" }).to_string());
        }
        if req.path == "/movie/50300" {
            let n = h503.fetch_add(1, Ordering::SeqCst);
            if n < 2 {
                return MockResp::json(503, "{}".to_owned());
            }
            return MockResp::json(200, json!({ "title": "Recovered 503" }).to_string());
        }
        if let Some(id) = req.path.strip_prefix("/movie/") {
            if id.bytes().all(|b| b.is_ascii_digit()) {
                return MockResp::json(
                    200,
                    json!({ "title": format!("Movie {id}"), "overview": "Desc" }).to_string(),
                );
            }
        }
        MockResp::json(200, json!({ "cast": [], "crew": [], "results": [], "logos": [], "backdrops": [] }).to_string())
    })
    .await;

    let tmp = TempStorage::new("tmdb_stress");
    let mut caches = TmdbCaches::new(Some(tmp.storage.clone()));
    caches.enrichment_cache = TtlLruCache::new(16, TTL_6H);
    let client = Arc::new(
        TmdbClient::new(
            RuntimeConfig::default(),
            TmdbSettings {
                enabled: true,
                api_key: "secret_test_key".to_owned(),
                ..Default::default()
            },
        )
        .unwrap()
        .with_base_url(&server.base_url)
        .with_caches(Arc::new(caches))
        .with_retry_timing(10, 200),
    );

    // 50 parallel lookups against cap-16 enrichment cache.
    let settings = client.settings();
    let mut tasks = Vec::new();
    for i in 1..=50i64 {
        let c = client.clone();
        let s = settings.clone();
        tasks.push(tokio::spawn(async move {
            c.fetch_enrichment(i, "movie", &s).await
        }));
    }
    for t in tasks {
        let res = t.await.unwrap().unwrap().unwrap();
        assert!(res.localized_title.is_some());
    }
    assert!(
        client.caches().enrichment_cache.len() <= 16,
        "LRU cache exceeded cap 16: {}",
        client.caches().enrichment_cache.len()
    );

    // 429 + Retry-After succeeds on retry.
    let r429 = client.get_details("movie", 42900, "en").await.unwrap();
    assert_eq!(r429.title.as_deref(), Some("Recovered 429"));
    assert_eq!(hits_429.load(Ordering::SeqCst), 2);

    // 503 exponential backoff succeeds on 3rd attempt.
    let r503 = client.get_details("movie", 50300, "en").await.unwrap();
    assert_eq!(r503.title.as_deref(), Some("Recovered 503"));
    assert_eq!(hits_503.load(Ordering::SeqCst), 3);

    // Changing API key clears all caches.
    assert!(!client.caches().enrichment_cache.is_empty());
    client.set_api_key("different_key");
    assert_eq!(client.caches().enrichment_cache.len(), 0);
}

#[tokio::test]
async fn tmdb_settings_vault_isolation_id_map_persistence_and_endpoints() {
    let tmp = TempStorage::new("tmdb_vault");
    let settings = TmdbSettings {
        enabled: true,
        api_key: "SUPER_SECRET_TMDB_KEY_99".to_owned(),
        language: "es-419".to_owned(),
        ..Default::default()
    };
    settings.save(&tmp.storage, 1).unwrap();

    // Verify API key is in SecretVault, NEVER in SQLite `profile_settings` or DB bytes.
    let raw_json = tmp
        .storage
        .get_profile_setting(1, "tmdb")
        .unwrap()
        .unwrap();
    assert!(!raw_json.contains("SUPER_SECRET_TMDB_KEY_99"));
    assert!(!raw_json.contains("api_key"));
    assert_eq!(
        tmp.storage
            .vault()
            .get_secret(&tmdb_api_key_vault_key(1))
            .unwrap()
            .as_deref(),
        Some("SUPER_SECRET_TMDB_KEY_99")
    );
    let loaded = TmdbSettings::load(&tmp.storage, 1).unwrap();
    assert_eq!(loaded.language, "es-MX");
    assert_eq!(loaded.api_key, "SUPER_SECRET_TMDB_KEY_99");

    // Verify fallback to RuntimeConfig when custom key is blank.
    let cfg = RuntimeConfig {
        tmdb_api_key: "fallback_cfg_key".to_owned(),
        ..Default::default()
    };
    assert_eq!(loaded.effective_api_key(&cfg), "SUPER_SECRET_TMDB_KEY_99");
    let blank = TmdbSettings::default();
    assert_eq!(blank.effective_api_key(&cfg), "fallback_cfg_key");

    // Verify endpoints + SQLite `tmdb_id_map` persistence.
    let server = MockServer::start(|req| match req.path.as_str() {
        "/find/tt0133093" => MockResp::json(200, json!({ "movie_results": [{ "id": 603 }] }).to_string()),
        "/find/81189" => MockResp::json(200, json!({ "tv_results": [{ "id": 1396 }] }).to_string()),
        "/movie/603/external_ids" => MockResp::json(200, json!({ "imdb_id": "tt0133093" }).to_string()),
        "/discover/movie" => MockResp::json(200, json!({ "page": 1, "total_pages": 1, "results": [] }).to_string()),
        "/search/company" => MockResp::json(200, json!({ "results": [{ "id": 420, "name": "Marvel Studios" }] }).to_string()),
        "/search/collection" => MockResp::json(200, json!({ "results": [{ "id": 10, "name": "Star Wars" }] }).to_string()),
        "/search/keyword" => MockResp::json(200, json!({ "results": [{ "id": 99, "name": "time travel" }] }).to_string()),
        "/genre/movie/list" => MockResp::json(200, json!({ "genres": [{ "id": 28, "name": "Action" }] }).to_string()),
        "/genre/tv/list" => MockResp::json(200, json!({ "genres": [{ "id": 18, "name": "Drama" }] }).to_string()),
        "/list/123" => MockResp::json(200, json!({ "id": 123, "name": "Favorites", "items": [] }).to_string()),
        "/company/420" => MockResp::json(200, json!({ "id": 420, "name": "Marvel Studios" }).to_string()),
        "/network/49" => MockResp::json(200, json!({ "id": 49, "name": "HBO" }).to_string()),
        _ => MockResp::json(404, "{}".to_owned()),
    })
    .await;

    let client = test_tmdb_client(&server.base_url, Some(tmp.storage.clone()));
    assert_eq!(client.find_tmdb_id_by_imdb("tt0133093", "movie").await.unwrap().as_deref(), Some("603"));
    assert_eq!(client.find_tmdb_tv_id_by_tvdb(81189).await.unwrap(), Some(1396));
    assert_eq!(client.tmdb_to_imdb(603, "movie").await.unwrap().as_deref(), Some("tt0133093"));

    // New client with empty in-memory cache hits SQLite `local_caches` (`tmdb_id_map`) instead of HTTP.
    let before = server.requests().len();
    let client2 = test_tmdb_client(&server.base_url, Some(tmp.storage.clone()));
    assert_eq!(client2.find_tmdb_id_by_imdb("tt0133093", "movie").await.unwrap().as_deref(), Some("603"));
    assert_eq!(server.requests().len(), before);

    // Verify discover query encodes watch provider defaults (`watch_region=US` + monetization types).
    let filters = TmdbDiscoverFilters {
        with_watch_providers: Some("8".to_owned()),
        year: Some(2024),
        ..Default::default()
    };
    let qp = filters.to_query_params(TmdbEntityMediaType::Movie, "en");
    assert!(qp.contains(&("watch_region".to_owned(), "US".to_owned())));
    assert!(qp.contains(&("with_watch_monetization_types".to_owned(), "flatrate|free|ads|rent|buy".to_owned())));
    assert!(qp.contains(&("year".to_owned(), "2024".to_owned())));
    let _ = client.discover_movie(&filters).await.unwrap();
    assert_eq!(client.search_company("Marvel").await.unwrap()[0].id, 420);
    assert_eq!(client.search_collection("Star", "en").await.unwrap()[0].id, 10);
    assert_eq!(client.search_keyword("time").await.unwrap()[0].id, 99);
    assert_eq!(client.genre_movie_list("en").await.unwrap()[0].id, 28);
    assert_eq!(client.genre_tv_list("en").await.unwrap()[0].id, 18);
    assert_eq!(client.get_list(123, "en", 1).await.unwrap().name.as_deref(), Some("Favorites"));
    assert_eq!(client.get_company(420).await.unwrap().name.as_deref(), Some("Marvel Studios"));
    assert_eq!(client.get_network(49).await.unwrap().name.as_deref(), Some("HBO"));
}

// ─── 2. TMDB Enrichment Rules ───

#[test]
fn tmdb_enrichment_cjk_age_ratings_writers_talk_show_collections_and_trailers() {
    // Language normalization + 37-language-to-region map + fallback order.
    assert_eq!(normalize_tmdb_language(Some("es-419")), "es-MX");
    assert_eq!(normalize_tmdb_language(Some("pt_br")), "pt-BR");
    assert_eq!(LANGUAGE_DEFAULT_REGIONS.len(), 38); // 37 langs (`nb` + `no` both -> `NO`)
    assert_eq!(preferred_age_rating_regions("fr"), vec!["FR", "US", "GB"]);
    assert_eq!(preferred_age_rating_regions("en-CA"), vec!["CA", "US", "GB"]);
    assert_eq!(preferred_age_rating_regions("ar"), vec!["SA", "US", "GB"]);

    let movie_certs = vec![
        TmdbMovieReleaseDateCountry {
            iso_3166_1: Some("GB".to_owned()),
            release_dates: vec![TmdbReleaseDate { certification: Some("15".to_owned()) }],
        },
        TmdbMovieReleaseDateCountry {
            iso_3166_1: Some("US".to_owned()),
            release_dates: vec![TmdbReleaseDate { certification: Some("R".to_owned()) }],
        },
    ];
    assert_eq!(select_movie_age_rating(&movie_certs, "fr").as_deref(), Some("R"));
    assert_eq!(select_movie_age_rating(&movie_certs, "en-GB").as_deref(), Some("15"));

    let tv_certs = vec![TmdbTvContentRating {
        iso_3166_1: Some("DE".to_owned()),
        rating: Some("16".to_owned()),
    }];
    assert_eq!(select_tv_age_rating(&tv_certs, "en").as_deref(), Some("16"));

    // CJK detection & fallback: triggered for `en`, skipped for `ja`/`ko`/`zh`.
    assert!(contains_cjk_or_hangul("千と千尋の神隠し"));
    assert!(contains_cjk_or_hangul("기생충"));
    assert!(!contains_cjk_or_hangul("Spirited Away"));
    assert_eq!(
        resolve_person_name(Some("宮崎駿"), Some("宮崎駿"), Some("Hayao Miyazaki"), "en").as_deref(),
        Some("Hayao Miyazaki")
    );
    assert_eq!(
        resolve_person_name(Some("宮崎駿"), Some("宮崎駿"), Some("Hayao Miyazaki"), "ja").as_deref(),
        Some("宮崎駿")
    );

    // Image helpers & localization ranking.
    assert_eq!(
        original_tmdb_image_url(Some("https://image.tmdb.org/t/p/w1280/abc.jpg")).as_deref(),
        Some("https://image.tmdb.org/t/p/original/abc.jpg")
    );
    assert_eq!(tmdb_image_languages("pt-BR"), "pt,pt-BR,en,null");
    let imgs = vec![
        TmdbImage { file_path: Some("/en.png".to_owned()), iso_639_1: Some("en".to_owned()), iso_3166_1: None },
        TmdbImage { file_path: Some("/pt-br.png".to_owned()), iso_639_1: Some("pt".to_owned()), iso_3166_1: Some("BR".to_owned()) },
    ];
    assert_eq!(select_best_localized_image_path(&imgs, "pt-BR").as_deref(), Some("/pt-br.png"));

    // Writers rule: empty whenever directors (or TV created_by) is non-empty!
    let credits = TmdbCreditsResponse {
        cast: vec![],
        crew: vec![
            TmdbCrewMember { id: Some(1), name: Some("Chris Nolan".to_owned()), job: Some("Director".to_owned()), ..Default::default() },
            TmdbCrewMember { id: Some(2), name: Some("Jonathan Nolan".to_owned()), job: Some("Screenplay".to_owned()), ..Default::default() },
        ],
    };
    let details = TmdbDetailsResponse::default();
    let dirs = build_directors(&details, Some(&credits), "movie", "en", &HashMap::new());
    assert_eq!(dirs, vec!["Chris Nolan"]);
    assert!(build_writers(Some(&credits), !dirs.is_empty(), "en", &HashMap::new()).is_empty());
    assert_eq!(build_writers(Some(&credits), false, "en", &HashMap::new()), vec!["Jonathan Nolan"]);

    // Talk show `10767` guest filter unless character matches `(co-?)?host(s|ess)?`.
    assert!(is_talk_show_guest_appearance(&[10767], Some("Self")));
    assert!(is_talk_show_guest_appearance(&[10767], Some("Guest")));
    assert!(!is_talk_show_guest_appearance(&[10767], Some("Host")));
    assert!(!is_talk_show_guest_appearance(&[10767], Some("Co-Hostess")));
    assert!(!is_talk_show_guest_appearance(&[18], Some("Self")));

    // Collection items use Landscape shape (`w780` backdrop fallback `w500` poster), sorted asc.
    let (col_name, col_items) = map_collection_response(TmdbCollectionResponse {
        id: Some(1),
        name: Some("Saga".to_owned()),
        parts: vec![
            TmdbCollectionPart { id: 2, title: Some("Part 2".to_owned()), release_date: Some("2020-01-01".to_owned()), backdrop_path: None, poster_path: Some("/p2.jpg".to_owned()), ..Default::default() },
            TmdbCollectionPart { id: 1, title: Some("Part 1".to_owned()), release_date: Some("2018-01-01".to_owned()), backdrop_path: Some("/b1.jpg".to_owned()), poster_path: Some("/p1.jpg".to_owned()), ..Default::default() },
        ],
        ..Default::default()
    });
    assert_eq!(col_name.as_deref(), Some("Saga"));
    assert_eq!(col_items[0].name, "Part 1");
    assert_eq!(col_items[0].poster_shape, PosterShape::Landscape);
    assert_eq!(col_items[0].poster.as_deref(), Some("https://image.tmdb.org/t/p/w780/b1.jpg"));
    assert_eq!(col_items[1].poster.as_deref(), Some("https://image.tmdb.org/t/p/w500/p2.jpg"));

    // `apply_enrichment`: preserves addon `imdb_rating` & episode `released`, prepends TMDB trailers deduped by key.
    let base_meta = MetaDetails {
        id: "tt123".to_owned(),
        content_type: "series".to_owned(),
        name: "Addon Name".to_owned(),
        imdb_rating: Some("8.9".to_owned()),
        videos: vec![MetaVideo {
            id: "tt123:1:1".to_owned(),
            season: Some(1),
            episode: Some(1),
            title: Some("Old Ep".to_owned()),
            released: Some("2022-05-01".to_owned()),
            ..Default::default()
        }],
        trailers: vec![
            MetaTrailer { id: "a1".into(), key: "DUP".into(), name: "Addon Dup".into(), site: "YouTube".into(), size: None, trailer_type: "Trailer".into(), official: false, published_at: None, season_number: None, display_name: None, iso_639_1: None, from_tmdb: false },
            MetaTrailer { id: "a2".into(), key: "ONLY_ADDON".into(), name: "Addon Only".into(), site: "YouTube".into(), size: None, trailer_type: "Trailer".into(), official: false, published_at: None, season_number: None, display_name: None, iso_639_1: None, from_tmdb: false },
        ],
        ..Default::default()
    };
    let enr = TmdbEnrichment {
        original_title: None,
        localized_title: Some("TMDB Name".to_owned()),
        description: None,
        genres: vec![],
        backdrop: None,
        logo: None,
        poster: None,
        people: vec![],
        director: vec![],
        writer: vec![],
        release_info: None,
        last_air_date: None,
        rating: Some(7.2),
        runtime_minutes: None,
        age_rating: None,
        status: None,
        countries: vec![],
        language: None,
        production_companies: vec![],
        networks: vec![],
        collection_name: None,
        collection_items: vec![],
        more_like_this: vec![],
        trailers: vec![
            MetaTrailer { id: "t1".into(), key: "DUP".into(), name: "TMDB Dup".into(), site: "YouTube".into(), size: None, trailer_type: "Trailer".into(), official: true, published_at: None, season_number: None, display_name: None, iso_639_1: None, from_tmdb: true },
        ],
    };
    let mut ep_map = HashMap::new();
    ep_map.insert(
        (1, 1),
        TmdbEpisodeEnrichment {
            title: Some("New TMDB Ep".to_owned()),
            overview: Some("Overview".to_owned()),
            thumbnail: Some("https://image.tmdb.org/t/p/w500/st.jpg".to_owned()),
            season_poster: Some("https://image.tmdb.org/t/p/w500/sp.jpg".to_owned()),
            air_date: Some("2099-01-01".to_owned()),
            runtime_minutes: Some(52),
        },
    );
    let updated = apply_enrichment(base_meta, Some(&enr), &ep_map, &TmdbSettings::default(), false);
    assert_eq!(updated.name, "TMDB Name");
    assert_eq!(updated.imdb_rating.as_deref(), Some("8.9"));
    assert_eq!(updated.videos[0].title.as_deref(), Some("New TMDB Ep"));
    assert_eq!(updated.videos[0].released.as_deref(), Some("2022-05-01"));
    assert_eq!(updated.videos[0].runtime, Some(52));
    assert_eq!(updated.videos[0].season_poster.as_deref(), Some("https://image.tmdb.org/t/p/w500/sp.jpg"));
    assert_eq!(updated.trailers.len(), 2);
    assert_eq!(updated.trailers[0].name, "TMDB Dup");
    assert_eq!(updated.trailers[1].key, "ONLY_ADDON");
}

// ─── 3. MDBList Coalescer, Decoder, Rate-Limit, OAuth & Order Reversal ───

#[tokio::test]
async fn mdblist_250_coalescer_batches_200_plus_50_dupes_omitted_single_get_and_dropped_waiters() {
    let post_sizes = Arc::new(Mutex::new(Vec::<usize>::new()));
    let get_count = Arc::new(AtomicUsize::new(0));
    let ps = post_sizes.clone();
    let gc = get_count.clone();

    let server = MockServer::start(move |req| {
        if req.method == "GET" && req.path.starts_with("/imdb/movie/tt") {
            assert!(req.query.contains("append_to_response=keyword"));
            gc.fetch_add(1, Ordering::SeqCst);
            return MockResp::json(
                200,
                json!({
                    "imdb_id": "tt9990001",
                    "ratings": [{ "source": "imdb", "value": 8.2 }],
                    "keywords": [{ "name": "rt.certified-fresh" }]
                })
                .to_string(),
            );
        }
        if req.method == "POST" && req.path == "/imdb/movie/" {
            let body: Value = serde_json::from_str(&req.body).unwrap();
            let ids = body["ids"].as_array().unwrap();
            ps.lock().unwrap().push(ids.len());
            // Deliberately omit `tt0000042` to verify empty Vec fan-out!
            let items: Vec<Value> = ids
                .iter()
                .filter_map(|v| v.as_str())
                .filter(|&id| id != "tt0000042")
                .map(|id| {
                    json!({
                        "imdb_id": id,
                        "ratings": [{ "source": "imdb", "value": 7.5 }]
                    })
                })
                .collect();
            return MockResp::json(200, Value::Array(items).to_string());
        }
        MockResp::json(404, "{}".to_owned())
    })
    .await;

    let http = Arc::new(MdbListHttpClient::new(&server.base_url).unwrap());
    let service = MdbListRatingsService::new(http, None);
    let cred = MdbListRatingsCredential::ApiKey("mdb_key".to_owned());
    let providers = vec!["imdb".to_owned()];

    // 250 unique IDs + 20 duplicate IDs = 270 concurrent requests -> EXACTLY 2 POST batches (200 + 50).
    let mut handles = Vec::new();
    for i in 1..=250usize {
        let svc = service.clone();
        let c = cred.clone();
        let p = providers.clone();
        let id = format!("tt{i:07}");
        handles.push((
            id.clone(),
            tokio::spawn(async move { svc.get_ratings("movie", &id, c, &p).await.unwrap() }),
        ));
    }
    for i in 1..=20usize {
        let svc = service.clone();
        let c = cred.clone();
        let p = providers.clone();
        let id = format!("tt{i:07}");
        handles.push((
            id.clone(),
            tokio::spawn(async move { svc.get_ratings("movie", &id, c, &p).await.unwrap() }),
        ));
    }
    for (id, h) in handles {
        let res = h.await.unwrap();
        if id == "tt0000042" {
            assert!(res.is_empty(), "omitted ID must receive empty Vec");
        } else {
            assert_eq!(res.len(), 1);
            assert_eq!(res[0].value, 7.5);
        }
    }
    let mut sizes = post_sizes.lock().unwrap().clone();
    sizes.sort_unstable();
    assert_eq!(sizes, vec![50, 200], "expected exact 200+50 batches, got {sizes:?}");

    // Single request uses GET.
    let single = service
        .get_ratings("movie", "tt9990001", cred.clone(), &providers)
        .await
        .unwrap();
    assert_eq!(single[0].value, 8.2);
    assert_eq!(get_count.load(Ordering::SeqCst), 1);

    // Dropped waiter before 50ms window expires skips HTTP entirely.
    let reqs_before = server.requests().len();
    let dropped_svc = service.clone();
    let dropped_cred = cred.clone();
    let dropped_providers = providers.clone();
    let task = tokio::spawn(async move {
        let _ = dropped_svc
            .get_ratings("movie", "tt8888888", dropped_cred, &dropped_providers)
            .await;
    });
    tokio::time::sleep(Duration::from_millis(5)).await;
    task.abort();
    let _ = task.await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(server.requests().len(), reqs_before, "dropped waiter must skip HTTP");
}

#[test]
fn mdblist_decoder_all_8_sources_letterboxd_rt_badges_and_order_reversal() {
    let payload = json!({
        "imdb_id": "tt0133093",
        "ratings": [
            { "source": "imdb", "value": 8.7 },
            { "source": "tmdb", "value": 82 },
            { "source": "tomatoes", "value": 83 },
            { "source": "metacritic", "value": 73 },
            { "source": "trakt", "value": 86 },
            { "source": "letterboxd", "value": 4.2, "score": 84 },
            { "source": "popcorn", "value": 85 },
            { "source": "myanimelist", "value": 9.1 }
        ],
        "keywords": [
            { "name": "rotten-tomatoes.certified-fresh" },
            "audience.certified-hot"
        ]
    })
    .to_string();

    let ratings = parse_mdblist_ratings(&payload).unwrap();
    assert_eq!(ratings.len(), 8);
    let by_src: HashMap<&str, _> = ratings.iter().map(|r| (r.source.as_str(), r)).collect();
    assert_eq!(by_src["imdb"].value, 8.7);
    assert_eq!(by_src["tmdb"].value, 82.0);
    assert_eq!(by_src["tomatoes"].value, 83.0);
    assert_eq!(by_src["metacritic"].value, 73.0);
    assert_eq!(by_src["trakt"].value, 86.0);
    assert!((by_src["letterboxd"].value - 4.2).abs() < 1e-9);
    assert_eq!(by_src["audience"].value, 85.0);
    assert_eq!(by_src["mal"].value, 9.1);
    assert_eq!(rotten_tomatoes_status(by_src["tomatoes"]), Some(RottenTomatoesStatus::CertifiedFresh));
    assert_eq!(rotten_tomatoes_status(by_src["audience"]), Some(RottenTomatoesStatus::VerifiedHot));

    // Check letterboxd prefers `score / 20.0` when present.
    let lb_override = parse_mdblist_ratings(
        r#"{"ratings":[{"source":"letterboxd","value":3.0,"score":90}]}"#,
    )
    .unwrap();
    assert!((lb_override[0].value - 4.5).abs() < 1e-9);

    // Check batch decoding supports `imdb_id`, `imdbid`, and `ids.imdb`.
    let batch = parse_mdblist_ratings_batch(
        r#"[
            {"imdb_id":"tt1","ratings":[{"source":"tomatoesaudience","value":65}]},
            {"imdbid":"tt2","ratings":[{"source":"audience","value":50}]},
            {"ids":{"imdb":"tt3"},"ratings":[{"source":"mal","value":7.8}]}
        ]"#,
    )
    .unwrap();
    assert_eq!(rotten_tomatoes_status(&batch["tt1"][0]), Some(RottenTomatoesStatus::Hot));
    assert_eq!(rotten_tomatoes_status(&batch["tt2"][0]), Some(RottenTomatoesStatus::Stale));
    assert_eq!(batch["tt3"][0].source, "mal");

    // Verify `oldest_first` reverses inverted MDBList date order.
    let items = vec![
        MdbListLibraryItem {
            item_type: MdbListItemType::Movie,
            media: MdbListMedia {
                ids: Default::default(),
                title: Some("New".to_owned()),
                year: Some(2025),
                poster: None,
                backdrop: None,
                runtime_minutes: None,
            },
            description: None,
            genres: vec![],
            listed_at: None,
            rank: None,
            release_date: Some("2025-01-01".to_owned()),
        },
        MdbListLibraryItem {
            item_type: MdbListItemType::Movie,
            media: MdbListMedia {
                ids: Default::default(),
                title: Some("Old".to_owned()),
                year: Some(2000),
                poster: None,
                backdrop: None,
                runtime_minutes: None,
            },
            description: None,
            genres: vec![],
            listed_at: None,
            rank: None,
            release_date: Some("2000-01-01".to_owned()),
        },
    ];
    let sorted = oldest_first(items);
    assert_eq!(sorted[0].media.title.as_deref(), Some("Old"));
    assert_eq!(sorted[1].media.title.as_deref(), Some("New"));
}

#[tokio::test]
async fn mdblist_429_blocks_fast_oauth_validation_device_flow_vault_and_scrobble() {
    // Strict verification URL validation.
    assert!(validate_verification_url("https://mdblist.com/activate").is_ok());
    assert!(validate_verification_url("https://mdblist.com:443/activate").is_ok());
    assert!(validate_verification_url("http://mdblist.com/activate").is_err());
    assert!(validate_verification_url("https://mdblist.com:8443/activate").is_err());
    assert!(validate_verification_url("https://evil.mdblist.com/activate").is_err());
    assert!(validate_verification_url("https://mdblist.com.evil.com/activate").is_err());
    assert!(validate_verification_url("https://user:pass@mdblist.com/activate").is_err());

    let tmp = TempStorage::new("mdblist_oauth");
    let mdb_settings = MdbListSettings {
        enabled: true,
        api_key: "SECRET_MDB_API_KEY".to_owned(),
        ..Default::default()
    };
    mdb_settings.save(&tmp.storage, 1).unwrap();
    let raw_mdb = tmp.storage.get_profile_setting(1, "mdblist").unwrap().unwrap();
    assert!(!raw_mdb.contains("SECRET_MDB_API_KEY"));
    assert_eq!(
        tmp.storage.vault().get_secret(&mdblist_api_key_vault_key(1)).unwrap().as_deref(),
        Some("SECRET_MDB_API_KEY")
    );

    let clock_ms = Arc::new(std::sync::atomic::AtomicI64::new(now_ms()));
    let clock_ref = clock_ms.clone();
    let poll_step = Arc::new(AtomicUsize::new(0));
    let ps = poll_step.clone();
    let hit_429 = Arc::new(AtomicUsize::new(0));
    let h429 = hit_429.clone();

    let server = MockServer::start(move |req| match req.path.as_str() {
        "/rate-limit-test" => {
            h429.fetch_add(1, Ordering::SeqCst);
            MockResp::json(429, "{}".to_owned()).with_header("Retry-After", "30")
        }
        "/oauth/device-authorization/" => MockResp::json(
            200,
            json!({
                "device_code": "dev-123",
                "user_code": "ABCD-1234",
                "verification_uri": "https://mdblist.com/activate",
                "expires_in": 600,
                "interval": 5
            })
            .to_string(),
        ),
        "/oauth/token/" => {
            if req.body.contains("grant_type=refresh_token") {
                return MockResp::json(
                    200,
                    json!({
                        "access_token": "tok-refreshed",
                        "refresh_token": "ref-new",
                        "token_type": "Bearer",
                        "expires_in": 3600,
                        "scope": "write"
                    })
                    .to_string(),
                );
            }
            let step = ps.fetch_add(1, Ordering::SeqCst);
            if step == 0 {
                MockResp::json(400, json!({ "error": "slow_down" }).to_string())
            } else {
                MockResp::json(
                    200,
                    json!({
                        "access_token": "tok-initial",
                        "refresh_token": "ref-initial",
                        "token_type": "Bearer",
                        "expires_in": 50,
                        "scope": "write"
                    })
                    .to_string(),
                )
            }
        }
        "/v2/scrobble/stop" => {
            assert_eq!(req.headers.get("authorization").map(String::as_str), Some("Bearer tok-refreshed"));
            let body: Value = serde_json::from_str(&req.body).unwrap();
            assert_eq!(body["app_name"].as_str(), Some(MDBLIST_SCROBBLE_APP_NAME));
            MockResp::json(409, "{}".to_string())
        }
        "/lists/10/items" => MockResp::json(
            200,
            json!([
                { "mediatype": "movie", "title": "Newest", "release_date": "2024-06-01", "ids": { "imdb": "tt10" } },
                { "mediatype": "movie", "title": "Oldest", "release_date": "1999-03-31", "ids": { "imdb": "tt11" } }
            ])
            .to_string(),
        ),
        _ => MockResp::json(404, "{}".to_owned()),
    })
    .await;

    let http = Arc::new(
        MdbListHttpClient::new(&server.base_url)
            .unwrap()
            .with_clock(Arc::new(move || clock_ref.load(Ordering::SeqCst))),
    );
    // 429 sets blocked_until and second request fails fast without hitting mock server.
    let err1 = http
        .execute(&MdbListHttpRequest::get("/rate-limit-test", "user:77"))
        .await
        .unwrap_err();
    assert!(matches!(err1, AppError::RateLimited { .. }));
    let err2 = http
        .execute(&MdbListHttpRequest::get("/rate-limit-test", "user:77"))
        .await
        .unwrap_err();
    assert!(matches!(err2, AppError::RateLimited { .. }));
    assert_eq!(hit_429.load(Ordering::SeqCst), 1, "second call must fail fast locally");

    // Device flow: slow_down adds +5s, next poll authorizes, proactive refresh triggers (50s <= 60s).
    let vault = Arc::new(nuvio_core::SecretVault::open_fallback_only(tmp.dir.join("oauth_vault.enc")).unwrap());
    let auth = Arc::new(MdbListAuthClient::new(http.clone(), "client-1", Some(vault)));
    let scope = MdbListAuthScope { profile_id: 1, generation: 1 };
    let session = auth.start_device_authorization(scope).await.unwrap();
    assert_eq!(session.interval_seconds, 5);
    clock_ms.fetch_add(6_000, Ordering::SeqCst);
    assert_eq!(auth.poll_device_authorization(scope).await.unwrap(), MdbListDevicePollResult::Pending);
    let stored_after_slow = auth.load(1).unwrap();
    assert_eq!(stored_after_slow.session.unwrap().interval_seconds, 10);
    clock_ms.fetch_add(11_000, Ordering::SeqCst);
    assert_eq!(auth.poll_device_authorization(scope).await.unwrap(), MdbListDevicePollResult::Authorized);

    // Proactive refresh (`expires_in = 50s <= 60s` margin).
    let refreshed = auth.authorization(scope, None).await.unwrap();
    assert_eq!(refreshed.access_token, "tok-refreshed");

    // Scrobble HTTP 409 on stop = soft success with `NuvioMobile`.
    let api = MdbListApiClient::new(http, auth);
    let receipt = api
        .scrobble(
            scope,
            MdbListScrobbleAction::Stop,
            &MdbListScrobblePayload::new(json!({ "ids": { "imdb": "tt0133093" } }), false, 92.0),
            80,
        )
        .await
        .unwrap();
    assert!(receipt.soft_conflict_completed);

    // `observe_release_order` reverses inverted list order.
    let asc = api.observe_release_order(scope, "mdblist:list:10", false).await.unwrap();
    assert_eq!(asc[0].media.title.as_deref(), Some("Oldest"));
    let desc = api.observe_release_order(scope, "mdblist:list:10", true).await.unwrap();
    assert_eq!(desc[0].media.title.as_deref(), Some("Newest"));
}

// ─── 4. SeriesGraph Alignment, `P1-09` IMDb Fallback, Detached Single-Flight & 30m TTL ───

#[test]
fn seriesgraph_alignment_positional_air_date_and_specials() {
    let today = iso_epoch_day(2026, 6, 1);

    // Anime single-season addon (S1E1..E3) vs multi-season external (S1E1..E2, S2E1) + Special S0E1.
    let addon = vec![
        AddonEpisodeAirDate { season: Some(1), episode: Some(1), released: Some("2025-01-01".to_owned()) },
        AddonEpisodeAirDate { season: Some(1), episode: Some(2), released: Some("2025-01-08".to_owned()) },
        AddonEpisodeAirDate { season: Some(1), episode: Some(3), released: Some("2025-04-01".to_owned()) },
    ];
    let external = vec![
        ExternalEpisodeRating { season: 0, episode: 1, air_date: Some("2024-12-25".to_owned()), rating: Some(9.5) },
        ExternalEpisodeRating { season: 1, episode: 1, air_date: Some("2025-01-01".to_owned()), rating: Some(8.0) },
        ExternalEpisodeRating { season: 1, episode: 2, air_date: Some("2025-01-08".to_owned()), rating: Some(8.4) },
        ExternalEpisodeRating { season: 2, episode: 1, air_date: Some("2025-04-01".to_owned()), rating: Some(9.1) },
    ];
    let aligned = align_episode_ratings(&addon, &external, today);
    assert_eq!(aligned.get(&(0, 1)), Some(&9.5)); // special preserved
    assert_eq!(aligned.get(&(1, 1)), Some(&8.0));
    assert_eq!(aligned.get(&(1, 2)), Some(&8.4));
    assert_eq!(aligned.get(&(1, 3)), Some(&9.1)); // positional zip mapped S2E1 -> S1E3

    // Air-date ±1d alignment when aired counts differ.
    let addon_diff = vec![
        AddonEpisodeAirDate { season: Some(1), episode: Some(1), released: Some("2025-02-10".to_owned()) },
        AddonEpisodeAirDate { season: Some(1), episode: Some(2), released: Some("2025-02-17".to_owned()) },
    ];
    let ext_diff = vec![
        ExternalEpisodeRating { season: 0, episode: 2, air_date: None, rating: Some(7.7) },
        ExternalEpisodeRating { season: 1, episode: 1, air_date: Some("2025-02-09".to_owned()), rating: Some(8.8) }, // day - 1
        ExternalEpisodeRating { season: 2, episode: 1, air_date: Some("2025-02-18".to_owned()), rating: Some(9.0) }, // day + 1
        ExternalEpisodeRating { season: 2, episode: 2, air_date: Some("2025-02-25".to_owned()), rating: Some(7.9) },
    ];
    let aligned_date = align_episode_ratings(&addon_diff, &ext_diff, today);
    assert_eq!(aligned_date.get(&(0, 2)), Some(&7.7)); // special preserved
    assert_eq!(aligned_date.get(&(1, 1)), Some(&8.8));
    assert_eq!(aligned_date.get(&(1, 2)), Some(&9.0));
}

#[tokio::test]
async fn seriesgraph_p1_09_imdb_fallback_detached_singleflight_and_30m_cache() {
    let sg_hits = Arc::new(AtomicUsize::new(0));
    let sg_hits_ref = sg_hits.clone();

    let server = MockServer::start(move |req| {
        if req.path == "/find/tt0903747" {
            return MockResp::json(200, json!({ "tv_results": [{ "id": 1396 }] }).to_string());
        }
        if req.path == "/api/shows/1396/season-ratings" {
            let n = sg_hits_ref.fetch_add(1, Ordering::SeqCst);
            let body = json!([
                {
                    "episodes": [
                        { "season_number": 1, "episode_number": 1, "vote_average": 9.0, "air_date": "2008-01-20" }
                    ]
                }
            ])
            .to_string();
            // Slow first request so Caller 1 can be dropped while Caller 2 awaits!
            return if n == 0 {
                MockResp::json(200, body).with_delay(Duration::from_millis(80))
            } else {
                MockResp::json(200, body)
            };
        }
        MockResp::json(500, "{}".to_owned())
    })
    .await;

    // P1-09: TMDB master `enabled` toggle is FALSE, yet `imdb_id`-only fallback MUST succeed!
    let tmdb = TmdbClient::new(
        RuntimeConfig {
            tmdb_api_key: "tmdb_key_for_p1_09".to_owned(),
            ..Default::default()
        },
        TmdbSettings {
            enabled: false,
            ..Default::default()
        },
    )
    .unwrap()
    .with_base_url(&server.base_url);

    let sg = ImdbEpisodeRatingsRepository::new(SeriesGraphClient::new(&server.base_url).unwrap());
    let addon_eps = vec![AddonEpisodeAirDate {
        season: Some(1),
        episode: Some(1),
        released: Some("2008-01-20".to_owned()),
    }];

    // Detached single-flight: spawn Caller 1 and Caller 2 concurrently, abort Caller 1 mid-flight!
    let sg1 = sg.clone();
    let sg2 = sg.clone();
    let tmdb_arc = Arc::new(tmdb);
    let t1 = tmdb_arc.clone();
    let t2 = tmdb_arc.clone();
    let e1 = addon_eps.clone();
    let e2 = addon_eps.clone();

    let caller1 = tokio::spawn(async move {
        sg1.get_episode_ratings(None, Some("tt0903747"), &e1, &t1).await
    });
    let caller2 = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(15)).await;
        sg2.get_episode_ratings(None, Some("tt0903747"), &e2, &t2).await
    });
    tokio::time::sleep(Duration::from_millis(25)).await;
    caller1.abort();
    let _ = caller1.await;

    let res2 = caller2.await.unwrap().unwrap();
    assert_eq!(res2.get(&(1, 1)), Some(&9.0));
    assert_eq!(sg_hits.load(Ordering::SeqCst), 1, "single-flight must issue exactly 1 upstream fetch");

    // Subsequent call hits 30m TTL cache without hitting HTTP.
    let res3 = sg
        .get_episode_ratings(None, Some("tt0903747"), &addon_eps, &tmdb_arc)
        .await
        .unwrap();
    assert_eq!(res3.get(&(1, 1)), Some(&9.0));
    assert_eq!(sg_hits.load(Ordering::SeqCst), 1);

    // Errors are NOT cached.
    assert!(sg.get_episode_ratings(Some(99999), None, &addon_eps, &tmdb_arc).await.is_err());
    assert!(sg.get_episode_ratings(Some(99999), None, &addon_eps, &tmdb_arc).await.is_err());
}

#[test]
fn settings_legacy_flat_fallback_and_typed_v4_envelope_ignored() {
    let tmp = TempStorage::new("legacy_ns");
    tmp.storage.ensure_profile_exists(1).unwrap();
    tmp.storage.ensure_profile_exists(2).unwrap();

    // Profile 1: legacy flat JSON under old namespaces loads cleanly.
    tmp.storage
        .set_profile_setting(1, "tmdb_settings", r#"{"enabled":true,"language":"fr"}"#)
        .unwrap();
    tmp.storage
        .set_profile_setting(
            1,
            "mdblist_settings",
            r#"{"enabled":true,"show_on_hero":true}"#,
        )
        .unwrap();
    let t1 = TmdbSettings::load(&tmp.storage, 1).unwrap();
    assert!(t1.enabled);
    assert_eq!(t1.language, "fr");
    let m1 = MdbListSettings::load(&tmp.storage, 1).unwrap();
    assert!(m1.enabled);
    assert!(m1.show_on_hero);

    // Save writes to canonical `"tmdb"` / `"mdblist"`.
    t1.save(&tmp.storage, 1).unwrap();
    m1.save(&tmp.storage, 1).unwrap();
    assert!(tmp.storage.get_profile_setting(1, "tmdb").unwrap().is_some());
    assert!(tmp.storage.get_profile_setting(1, "mdblist").unwrap().is_some());

    // Profile 2: typed v4 envelopes under legacy namespaces are ignored (no Serialization error).
    tmp.storage
        .set_profile_setting(
            2,
            "tmdb_settings",
            r#"{"enabled":{"type":"boolean","value":true},"use_trailers":{"type":"boolean","value":false}}"#,
        )
        .unwrap();
    tmp.storage
        .set_profile_setting(
            2,
            "mdblist_settings",
            r#"{"enabled":{"type":"boolean","value":true},"watched_threshold_percent":{"type":"int","value":90}}"#,
        )
        .unwrap();
    let t2 = TmdbSettings::load(&tmp.storage, 2).unwrap();
    assert_eq!(t2, TmdbSettings::default());
    let m2 = MdbListSettings::load(&tmp.storage, 2).unwrap();
    assert_eq!(m2, MdbListSettings::default());
}

#[tokio::test]
async fn seriesgraph_negative_cache_for_missing_key_401_404_and_utf8_safety() {
    let find_hits = Arc::new(AtomicUsize::new(0));
    let fh = find_hits.clone();
    let server = MockServer::start(move |req| {
        if req.path.starts_with("/find/") {
            fh.fetch_add(1, Ordering::SeqCst);
            return if req.path == "/find/tt0000401" {
                MockResp::json(401, "{}".to_owned())
            } else {
                MockResp::json(404, "{}".to_owned())
            };
        }
        MockResp::json(500, "{}".to_owned())
    })
    .await;

    let sg = ImdbEpisodeRatingsRepository::new(SeriesGraphClient::new(&server.base_url).unwrap());

    // Multi-byte UTF-8 IDs never panic and issue zero HTTP requests.
    let blank_tmdb = TmdbClient::new(RuntimeConfig::default(), TmdbSettings::default())
        .unwrap()
        .with_base_url(&server.base_url);
    for bad in ["€12345", "日本語", "🎬999"] {
        assert_eq!(sg.get_external_episodes(None, Some(bad), &blank_tmdb).await.unwrap(), vec![]);
    }
    assert_eq!(find_hits.load(Ordering::SeqCst), 0);

    // Blank TMDB API key returns Ok(vec![]) cleanly and hits negative cache.
    assert!(sg.get_external_episodes(None, Some("tt0000000"), &blank_tmdb).await.unwrap().is_empty());
    assert!(sg.get_external_episodes(None, Some("tt0000000"), &blank_tmdb).await.unwrap().is_empty());
    assert_eq!(find_hits.load(Ordering::SeqCst), 0);

    // 401 and 404 each hit TMDB exactly once, then stay negative-cached.
    let keyed_tmdb = TmdbClient::new(
        RuntimeConfig {
            tmdb_api_key: "key_present".to_owned(),
            ..Default::default()
        },
        TmdbSettings::default(),
    )
    .unwrap()
    .with_base_url(&server.base_url);
    assert!(sg.get_external_episodes(None, Some("tt0000401"), &keyed_tmdb).await.unwrap().is_empty());
    assert!(sg.get_external_episodes(None, Some("tt0000401"), &keyed_tmdb).await.unwrap().is_empty());
    assert_eq!(find_hits.load(Ordering::SeqCst), 1);

    assert!(sg.get_external_episodes(None, Some("tt0000404"), &keyed_tmdb).await.unwrap().is_empty());
    assert!(sg.get_external_episodes(None, Some("tt0000404"), &keyed_tmdb).await.unwrap().is_empty());
    assert_eq!(find_hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn mdblist_device_auth_persists_user_and_blocked_fast_return_with_canonical_ids() {
    let tmp = TempStorage::new("mdblist_user_and_block");
    let clock_ms = Arc::new(std::sync::atomic::AtomicI64::new(now_ms()));
    let clock_ref = clock_ms.clone();
    let batch_hits = Arc::new(AtomicUsize::new(0));
    let bh = batch_hits.clone();
    let server = MockServer::start(move |req| match (req.method.as_str(), req.path.as_str()) {
        ("POST", "/oauth/device-authorization/") => MockResp::json(
            200,
            json!({
                "device_code": "dev-user",
                "user_code": "USER-1234",
                "verification_uri": "https://mdblist.com/activate",
                "expires_in": 600,
                "interval": 5
            })
            .to_string(),
        ),
        ("POST", "/oauth/token/") => MockResp::json(
            200,
            json!({
                "access_token": "tok-user",
                "refresh_token": "ref-user",
                "token_type": "Bearer",
                "expires_in": 3600,
                "scope": "write"
            })
            .to_string(),
        ),
        ("GET", "/user") => {
            assert_eq!(
                req.headers.get("authorization").map(String::as_str),
                Some("Bearer tok-user")
            );
            MockResp::json(
                200,
                json!({ "user_id": 777, "username": "nuvio_fan", "is_supporter": true }).to_string(),
            )
        }
        ("POST", "/imdb/movie/") => {
            let n = bh.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                // Return reversed order + extra unknown ID + omit tt0000003.
                MockResp::json(
                    200,
                    json!([
                        { "imdb_id": "tt9999999", "ratings": [{ "source": "imdb", "value": 1.1 }] },
                        { "imdb_id": "tt0000002", "ratings": [{ "source": "imdb", "value": 9.2 }] },
                        { "imdb_id": "tt0000001", "ratings": [{ "source": "imdb", "value": 6.1 }] }
                    ])
                    .to_string(),
                )
            } else {
                MockResp::json(429, "{}".to_owned()).with_header("Retry-After", "60")
            }
        }
        ("GET", "/imdb/movie/tt0000010/") => {
            bh.fetch_add(1, Ordering::SeqCst);
            MockResp::json(429, "{}".to_owned()).with_header("Retry-After", "60")
        }
        _ => MockResp::json(404, "{}".to_owned()),
    })
    .await;

    let http = Arc::new(
        MdbListHttpClient::new(&server.base_url)
            .unwrap()
            .with_clock(Arc::new(move || clock_ref.load(Ordering::SeqCst))),
    );
    let vault = Arc::new(
        nuvio_core::SecretVault::open_fallback_only(tmp.dir.join("user_oauth.enc")).unwrap(),
    );
    let auth = MdbListAuthClient::new(http.clone(), "client-u", Some(vault));
    let scope = MdbListAuthScope {
        profile_id: 1,
        generation: 1,
    };

    let _session = auth.start_device_authorization(scope).await.unwrap();
    clock_ms.fetch_add(6_000, Ordering::SeqCst);
    assert_eq!(
        auth.poll_device_authorization(scope).await.unwrap(),
        MdbListDevicePollResult::Authorized
    );
    let stored = auth.load(1).unwrap();
    let user = stored.user.expect("poll_device_authorization must persist MdbListUser");
    assert_eq!(user.id, Some(777));
    assert_eq!(user.username.as_deref(), Some("nuvio_fan"));
    assert_eq!(auth.fetch_user(scope).await.unwrap().id, Some(777));

    // Canonical ID mapping on reversed POST batch with extra unknown & omitted ID.
    let service = MdbListRatingsService::with_options(http, None, 64, Duration::from_millis(50));
    let cred = MdbListRatingsCredential::ApiKey("k_canon".to_owned());
    let providers = vec!["imdb".to_owned()];
    let (r1, r2, r3) = tokio::join!(
        service.get_ratings("movie", "tt0000001", cred.clone(), &providers),
        service.get_ratings("movie", "tt0000002", cred.clone(), &providers),
        service.get_ratings("movie", "tt0000003", cred.clone(), &providers),
    );
    assert_eq!(r1.unwrap()[0].value, 6.1);
    assert_eq!(r2.unwrap()[0].value, 9.2);
    assert!(r3.unwrap().is_empty());

    // Trigger 429 block, then verify subsequent call returns empty immediately (<25ms, no 50ms stall).
    assert!(
        service
            .get_ratings("movie", "tt0000010", cred.clone(), &providers)
            .await
            .unwrap()
            .is_empty()
    );
    let hits_before = batch_hits.load(Ordering::SeqCst);
    let start = std::time::Instant::now();
    assert!(
        service
            .get_ratings("movie", "tt0000011", cred, &providers)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(start.elapsed() < Duration::from_millis(25));
    assert_eq!(batch_hits.load(Ordering::SeqCst), hits_before);
}
