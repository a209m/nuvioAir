use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};

use crate::cache_dir::{sweep_trash_dirs, trash_and_recreate_dir};
use crate::paths::AppPaths;
use crate::vault::{MasterKeyProvider, OsKeyringProvider, SecretVault};
use crate::AppError;

pub const SCHEMA_VERSION: i32 = 1;
pub const DEFAULT_PROFILE_INDEX: i64 = 1;
pub const DEFAULT_PROFILE_ID: &str = "profile-1";
pub const DEFAULT_PROFILE_NAME: &str = "Profile 1";
pub const DEFAULT_PROFILE_COLOR_HEX: &str = "#F5F5F5";

const SCHEMA_V1_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS kv_global (
    key         TEXT PRIMARY KEY,
    value_json  TEXT NOT NULL,
    updated_at  INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS profiles (
    profile_index           INTEGER PRIMARY KEY CHECK(profile_index BETWEEN 1 AND 6),
    id                      TEXT NOT NULL,
    user_id                 TEXT,
    name                    TEXT NOT NULL,
    avatar_color_hex        TEXT NOT NULL,
    avatar_id               TEXT,
    avatar_url              TEXT,
    profile_background_id   TEXT,
    profile_background_url  TEXT,
    uses_primary_addons     INTEGER NOT NULL DEFAULT 0,
    uses_primary_plugins    INTEGER NOT NULL DEFAULT 0,
    pin_enabled             INTEGER NOT NULL DEFAULT 0,
    pin_locked_until        TEXT,
    pin_cache_salt          TEXT,
    pin_cache_digest        TEXT,
    pin_cache_profile_ts    TEXT,
    created_at              TEXT,
    updated_at              TEXT
);

CREATE TABLE IF NOT EXISTS profile_settings (
    profile_index  INTEGER NOT NULL REFERENCES profiles(profile_index) ON DELETE CASCADE,
    namespace      TEXT NOT NULL,
    payload_json   TEXT NOT NULL,
    updated_at     INTEGER NOT NULL,
    PRIMARY KEY (profile_index, namespace)
);

CREATE TABLE IF NOT EXISTS addons (
    profile_index  INTEGER NOT NULL REFERENCES profiles(profile_index) ON DELETE CASCADE,
    manifest_url   TEXT NOT NULL,
    name           TEXT,
    enabled        INTEGER NOT NULL DEFAULT 1,
    sort_order     INTEGER NOT NULL,
    manifest_json  TEXT,
    refreshed_at   INTEGER,
    PRIMARY KEY (profile_index, manifest_url)
);

CREATE TABLE IF NOT EXISTS plugins (
    profile_index  INTEGER NOT NULL REFERENCES profiles(profile_index) ON DELETE CASCADE,
    manifest_url   TEXT NOT NULL,
    name           TEXT,
    enabled        INTEGER NOT NULL DEFAULT 1,
    sort_order     INTEGER NOT NULL,
    repo_json      TEXT,
    refreshed_at   INTEGER,
    PRIMARY KEY (profile_index, manifest_url)
);

CREATE TABLE IF NOT EXISTS plugin_scrapers (
    profile_index  INTEGER NOT NULL REFERENCES profiles(profile_index) ON DELETE CASCADE,
    scraper_id     TEXT NOT NULL,
    manifest_url   TEXT NOT NULL,
    code_sha256    TEXT NOT NULL,
    code_js        TEXT NOT NULL,
    settings_json  TEXT NOT NULL DEFAULT '{}',
    PRIMARY KEY (profile_index, scraper_id)
);

CREATE TABLE IF NOT EXISTS library_items (
    profile_index      INTEGER NOT NULL REFERENCES profiles(profile_index) ON DELETE CASCADE,
    content_id         TEXT NOT NULL,
    content_type       TEXT NOT NULL,
    name               TEXT NOT NULL,
    poster             TEXT,
    poster_shape       TEXT NOT NULL DEFAULT 'POSTER',
    background         TEXT,
    logo               TEXT,
    description        TEXT,
    release_info       TEXT,
    imdb_rating        REAL,
    genres_json        TEXT NOT NULL DEFAULT '[]',
    addon_base_url     TEXT,
    added_at           INTEGER NOT NULL,
    status             TEXT,
    status_updated_at  INTEGER,
    dirty              INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (profile_index, content_id, content_type)
);

CREATE TABLE IF NOT EXISTS watch_progress (
    profile_index  INTEGER NOT NULL REFERENCES profiles(profile_index) ON DELETE CASCADE,
    progress_key   TEXT NOT NULL,
    content_id     TEXT NOT NULL,
    content_type   TEXT NOT NULL,
    video_id       TEXT,
    season         INTEGER,
    episode        INTEGER,
    position_ms    INTEGER NOT NULL,
    duration_ms    INTEGER NOT NULL,
    last_watched   INTEGER NOT NULL,
    dirty          INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (profile_index, progress_key)
);

CREATE INDEX IF NOT EXISTS idx_wp_recent ON watch_progress(profile_index, last_watched DESC);

CREATE TABLE IF NOT EXISTS watched_items (
    profile_index  INTEGER NOT NULL REFERENCES profiles(profile_index) ON DELETE CASCADE,
    watch_key      TEXT NOT NULL,
    content_id     TEXT NOT NULL,
    content_type   TEXT NOT NULL,
    title          TEXT,
    season         INTEGER,
    episode        INTEGER,
    watched_at     INTEGER NOT NULL,
    provider       TEXT NOT NULL DEFAULT 'local',
    dirty          INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (profile_index, watch_key, provider)
);

CREATE TABLE IF NOT EXISTS sync_cursors (
    profile_index   INTEGER NOT NULL,
    entity          TEXT NOT NULL,
    cursor_event_id INTEGER NOT NULL DEFAULT 0,
    initialized     INTEGER NOT NULL DEFAULT 0,
    last_push_ms    INTEGER NOT NULL DEFAULT 0,
    last_pull_ms    INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (profile_index, entity)
);

CREATE TABLE IF NOT EXISTS collections (
    profile_index  INTEGER NOT NULL REFERENCES profiles(profile_index) ON DELETE CASCADE,
    raw_json       TEXT NOT NULL,
    updated_at     INTEGER NOT NULL,
    PRIMARY KEY (profile_index)
);

CREATE TABLE IF NOT EXISTS calendar_series (
    profile_index  INTEGER NOT NULL REFERENCES profiles(profile_index) ON DELETE CASCADE,
    content_id     TEXT NOT NULL,
    payload_json   TEXT NOT NULL,
    fetched_at     INTEGER NOT NULL,
    retry_after    INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (profile_index, content_id)
);

CREATE TABLE IF NOT EXISTS media_servers (
    profile_index        INTEGER NOT NULL REFERENCES profiles(profile_index) ON DELETE CASCADE,
    connection_id        TEXT NOT NULL,
    provider_id          TEXT NOT NULL,
    name                 TEXT NOT NULL,
    address              TEXT NOT NULL,
    user_name            TEXT,
    enabled              INTEGER NOT NULL DEFAULT 1,
    use_catalog_metadata INTEGER NOT NULL DEFAULT 0,
    import_watch_state   INTEGER NOT NULL DEFAULT 0,
    libraries_json       TEXT NOT NULL DEFAULT '[]',
    credential_ref       TEXT NOT NULL,
    PRIMARY KEY (profile_index, connection_id)
);

CREATE TABLE IF NOT EXISTS downloads (
    id                 TEXT PRIMARY KEY,
    profile_index      INTEGER NOT NULL REFERENCES profiles(profile_index) ON DELETE CASCADE,
    logical_key        TEXT NOT NULL,
    local_path         TEXT NOT NULL,
    status             TEXT NOT NULL,
    source_json        TEXT NOT NULL,
    downloaded_bytes   INTEGER NOT NULL DEFAULT 0,
    total_bytes        INTEGER,
    created_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS local_caches (
    namespace    TEXT NOT NULL,
    cache_key    TEXT NOT NULL,
    value_json   TEXT NOT NULL,
    expires_at   INTEGER,
    PRIMARY KEY (namespace, cache_key)
);

CREATE INDEX IF NOT EXISTS idx_cache_exp ON local_caches(expires_at) WHERE expires_at IS NOT NULL;
"#;

/// Combined SQLite WAL database + encrypted secret vault with crash-safe Windows `wipe()`.
pub struct AppStorage {
    paths: AppPaths,
    conn: Mutex<Option<Connection>>,
    vault: Arc<SecretVault>,
}

impl AppStorage {
    pub fn open(paths: AppPaths) -> Result<Self, AppError> {
        Self::open_with_key_provider(paths, Arc::new(OsKeyringProvider))
    }

    pub fn open_with_key_provider(
        paths: AppPaths,
        provider: Arc<dyn MasterKeyProvider>,
    ) -> Result<Self, AppError> {
        paths.ensure_dirs()?;
        sweep_trash_dirs(&paths.cache_dir);

        if paths.wipe_marker_path().exists() {
            replay_pending_wipe(&paths, provider.as_ref())?;
        }

        let vault = Arc::new(SecretVault::open_with_provider(paths.vault_path(), provider)?);
        let conn = init_db(&paths.db_path())?;
        Ok(Self {
            paths,
            conn: Mutex::new(Some(conn)),
            vault,
        })
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    pub fn vault(&self) -> &SecretVault {
        &self.vault
    }

    pub fn vault_arc(&self) -> Arc<SecretVault> {
        Arc::clone(&self.vault)
    }

    pub fn with_conn<T>(&self, f: impl FnOnce(&Connection) -> Result<T, AppError>) -> Result<T, AppError> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| AppError::Platform("database mutex poisoned".to_owned()))?;
        let conn = guard
            .as_ref()
            .ok_or_else(|| AppError::Platform("database connection closed".to_owned()))?;
        f(conn)
    }

    pub fn get_kv(&self, key: &str) -> Result<Option<String>, AppError> {
        self.with_conn(|conn| {
            let val = conn
                .query_row(
                    "SELECT value_json FROM kv_global WHERE key = ?1",
                    [key],
                    |row| row.get(0),
                )
                .optional()?;
            Ok(val)
        })
    }

    pub fn set_kv(&self, key: &str, value_json: &str) -> Result<(), AppError> {
        let now = now_unix_ms();
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO kv_global (key, value_json, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
                params![key, value_json, now],
            )?;
            Ok(())
        })
    }

    pub fn delete_kv(&self, key: &str) -> Result<(), AppError> {
        self.with_conn(|conn| {
            conn.execute("DELETE FROM kv_global WHERE key = ?1", [key])?;
            Ok(())
        })
    }

    pub fn get_profile_setting(
        &self,
        profile_index: i64,
        namespace: &str,
    ) -> Result<Option<String>, AppError> {
        self.with_conn(|conn| {
            let val = conn
                .query_row(
                    "SELECT payload_json FROM profile_settings WHERE profile_index = ?1 AND namespace = ?2",
                    params![profile_index, namespace],
                    |row| row.get(0),
                )
                .optional()?;
            Ok(val)
        })
    }

    pub fn ensure_profile_exists(&self, profile_index: i64) -> Result<(), AppError> {
        if !(1..=6).contains(&profile_index) {
            return Err(AppError::InvalidArgument(format!(
                "profile_index must be between 1 and 6, got {profile_index}"
            )));
        }
        let id = format!("profile-{profile_index}");
        let name = format!("Profile {profile_index}");
        self.with_conn(|conn| {
            conn.execute(
                "INSERT OR IGNORE INTO profiles (profile_index, id, name, avatar_color_hex)
                 VALUES (?1, ?2, ?3, ?4)",
                params![profile_index, id, name, DEFAULT_PROFILE_COLOR_HEX],
            )?;
            Ok(())
        })
    }

    pub fn set_profile_setting(
        &self,
        profile_index: i64,
        namespace: &str,
        payload_json: &str,
    ) -> Result<(), AppError> {
        let now = now_unix_ms();
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO profile_settings (profile_index, namespace, payload_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(profile_index, namespace)
                 DO UPDATE SET payload_json = excluded.payload_json, updated_at = excluded.updated_at",
                params![profile_index, namespace, payload_json, now],
            )?;
            Ok(())
        })
    }

    /// Best-effort SQLite page cache shrink and passive WAL checkpoint for idle/post-teardown trim.
    pub fn shrink_memory(&self) {
        let _ = self.with_conn(|conn| {
            let _ = conn.execute_batch("PRAGMA shrink_memory; PRAGMA wal_checkpoint(PASSIVE);");
            Ok(())
        });
    }

    /// Crash-safe Windows `wipe()` (`P1-25`):
    /// 1. Write `<dataDir>/.wipe_pending`
    /// 2. Clear vault + OS keyring master key
    /// 3. Drop SQLite `Connection` BEFORE deleting DB/WAL/SHM
    /// 4. Atomically rename `cache_dir` -> `cache_dir.trash.<ts>`, recreate, best-effort delete
    /// 5. Remove `.wipe_pending`
    /// 6. Re-initialize fresh empty schema v1 + default Profile 1
    pub fn wipe(&self) -> Result<(), AppError> {
        // Lock order is strictly `conn` -> `vault.state` so concurrent `set_secret()`
        // cannot recreate `vault.enc` while `.wipe_pending` exists or DB files are removed.
        let mut guard = self
            .conn
            .lock()
            .map_err(|_| AppError::Platform("database mutex poisoned".to_owned()))?;
        self.vault
            .wipe_with(|wipe_vault| wipe_with_fn(&self.paths, &mut guard, wipe_vault))
    }
}

fn wipe_with_fn(
    paths: &AppPaths,
    guard: &mut Option<Connection>,
    wipe_vault: impl FnOnce() -> Result<(), AppError>,
) -> Result<(), AppError> {
    let marker = paths.wipe_marker_path();
    write_wipe_marker(&marker)?;
    if let Err(err) = wipe_vault() {
        let _ = remove_if_exists(&marker);
        return Err(err);
    }

    // Release all Windows file handles on nuvio.db / -wal / -shm before deleting.
    *guard = None;
    let res = (|| -> Result<(), AppError> {
        remove_db_files(&paths.db_path())?;
        trash_and_recreate_dir(&paths.cache_dir)?;
        remove_if_exists(&marker)?;

        let fresh = init_db(&paths.db_path())?;
        *guard = Some(fresh);
        Ok(())
    })();
    if let Err(err) = res {
        if guard.is_none()
            && let Ok(reopened) = init_db(&paths.db_path())
        {
            *guard = Some(reopened);
        }
        return Err(err);
    }
    Ok(())
}

fn replay_pending_wipe(paths: &AppPaths, provider: &dyn MasterKeyProvider) -> Result<(), AppError> {
    remove_if_exists(&paths.vault_path())?;
    let _ = provider.delete_key();
    remove_db_files(&paths.db_path())?;
    trash_and_recreate_dir(&paths.cache_dir)?;
    remove_if_exists(&paths.wipe_marker_path())?;
    Ok(())
}

fn init_db(db_path: &Path) -> Result<Connection, AppError> {
    if let Some(parent) = db_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let conn = Connection::open(db_path)?;
    conn.busy_timeout(std::time::Duration::from_millis(5000))?;
    let existing_version: i32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if existing_version > SCHEMA_VERSION {
        return Err(AppError::Platform(format!(
            "unsupported database schema version {existing_version} (app supports up to {SCHEMA_VERSION})"
        )));
    }
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA busy_timeout = 5000;
         PRAGMA foreign_keys = ON;
         PRAGMA cache_size = -512;
         PRAGMA temp_store = FILE;",
    )?;
    if existing_version < SCHEMA_VERSION {
        conn.execute_batch(SCHEMA_V1_SQL)?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    }

    let count: i64 = conn.query_row("SELECT COUNT(*) FROM profiles", [], |row| row.get(0))?;
    if count == 0 {
        conn.execute(
            "INSERT INTO profiles (profile_index, id, name, avatar_color_hex)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                DEFAULT_PROFILE_INDEX,
                DEFAULT_PROFILE_ID,
                DEFAULT_PROFILE_NAME,
                DEFAULT_PROFILE_COLOR_HEX
            ],
        )?;
    }
    Ok(conn)
}

fn write_wipe_marker(path: &Path) -> Result<(), AppError> {
    let res = (|| -> Result<(), AppError> {
        let mut file = File::create(path)?;
        file.write_all(now_unix_ms().to_string().as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();
    if res.is_err() {
        let _ = remove_if_exists(path);
    }
    res
}

fn remove_db_files(db_path: &Path) -> Result<(), AppError> {
    remove_if_exists(db_path)?;
    let wal = db_path.with_file_name(format!(
        "{}-wal",
        db_path.file_name().unwrap_or_default().to_string_lossy()
    ));
    let shm = db_path.with_file_name(format!(
        "{}-shm",
        db_path.file_name().unwrap_or_default().to_string_lossy()
    ));
    remove_if_exists(&wal)?;
    remove_if_exists(&shm)?;
    Ok(())
}

fn remove_if_exists(path: &Path) -> Result<(), AppError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(AppError::Io(e)),
    }
}

pub(crate) fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::vault::MemoryKeyProvider;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(label: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "nuvio_core_db_{label}_{}_{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn initializes_wal_schema_v1_all_tables_and_default_profile() {
        let tmp = TestDir::new("schema");
        let paths = AppPaths::from_roots(tmp.0.join("data"), tmp.0.join("cache"), None);
        let storage = AppStorage::open_with_key_provider(paths, Arc::new(MemoryKeyProvider::new())).unwrap();

        storage.with_conn(|conn| {
            let mode: String = conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
            assert_eq!(mode.to_ascii_lowercase(), "wal");
            let sync_mode: i32 = conn.query_row("PRAGMA synchronous", [], |r| r.get(0))?;
            assert_eq!(sync_mode, 1); // NORMAL
            let busy_timeout: i32 = conn.query_row("PRAGMA busy_timeout", [], |r| r.get(0))?;
            assert_eq!(busy_timeout, 5000);
            let version: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
            assert_eq!(version, 1);
            let fk: i32 = conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0))?;
            assert_eq!(fk, 1);

            for table in [
                "kv_global",
                "profiles",
                "profile_settings",
                "addons",
                "plugins",
                "plugin_scrapers",
                "library_items",
                "watch_progress",
                "watched_items",
                "sync_cursors",
                "collections",
                "calendar_series",
                "media_servers",
                "downloads",
                "local_caches",
            ] {
                let exists: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    [table],
                    |r| r.get(0),
                )?;
                assert_eq!(exists, 1, "missing table {table}");
            }

            let (id, name, color): (String, String, String) = conn.query_row(
                "SELECT id, name, avatar_color_hex FROM profiles WHERE profile_index = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            assert_eq!(id, "profile-1");
            assert_eq!(name, "Profile 1");
            assert_eq!(color, "#F5F5F5");
            Ok(())
        }).unwrap();
    }

    #[test]
    fn wipe_releases_db_handles_clears_vault_cache_and_replays_marker() {
        let tmp = TestDir::new("wipe");
        let paths = AppPaths::from_roots(tmp.0.join("data"), tmp.0.join("cache"), None);
        let provider = Arc::new(MemoryKeyProvider::new());
        let storage = AppStorage::open_with_key_provider(paths.clone(), provider.clone()).unwrap();

        storage.set_kv("window_state", r#"{"w":1280}"#).unwrap();
        storage.set_profile_setting(1, "theme", r#"{"palette":"ocean"}"#).unwrap();
        storage.vault().set_secret("p1:provider:tmdb_api_key", "SECRET_TMDB_VALUE_XYZ").unwrap();
        fs::create_dir_all(paths.cache_dir.join("images")).unwrap();
        fs::write(paths.cache_dir.join("images").join("a.png"), b"png").unwrap();

        // Confirm zero plaintext secrets exist in SQLite DB bytes.
        let db_bytes = fs::read(paths.db_path()).unwrap();
        assert!(!db_bytes.windows(17).any(|w| w == b"SECRET_TMDB_VALUE"));

        // Perform full crash-safe wipe while storage stays open (Windows file lock test).
        storage.wipe().unwrap();
        assert!(!paths.wipe_marker_path().exists());
        assert!(!provider.has_key());
        assert!(!paths.vault_path().exists());
        assert_eq!(storage.get_kv("window_state").unwrap(), None);
        assert_eq!(storage.get_profile_setting(1, "theme").unwrap(), None);
        assert_eq!(storage.vault().get_secret("p1:provider:tmdb_api_key").unwrap(), None);
        assert_eq!(fs::read_dir(&paths.cache_dir).unwrap().count(), 0);
        // Default profile 1 is re-seeded cleanly.
        storage.set_profile_setting(1, "theme", r#"{"palette":"midnight"}"#).unwrap();

        // Simulate crash mid-wipe by leaving `.wipe_pending` marker and stale data on disk.
        drop(storage);
        fs::write(paths.wipe_marker_path(), b"pending").unwrap();
        fs::write(paths.cache_dir.join("orphan.bin"), b"x").unwrap();
        let recovered = AppStorage::open_with_key_provider(paths.clone(), provider).unwrap();
        assert!(!paths.wipe_marker_path().exists());
        assert_eq!(recovered.get_profile_setting(1, "theme").unwrap(), None);
        assert_eq!(fs::read_dir(&paths.cache_dir).unwrap().count(), 0);
    }

    #[test]
    fn wipe_succeeds_with_failing_keyring_provider_fallback_vault() {
        struct FailingKeyProvider;
        impl MasterKeyProvider for FailingKeyProvider {
            fn get_key(&self) -> Result<Option<[u8; 32]>, AppError> {
                Err(AppError::Platform("keyring unavailable".to_owned()))
            }
            fn set_key(&self, _key: &[u8; 32]) -> Result<(), AppError> {
                Err(AppError::Platform("keyring unavailable".to_owned()))
            }
            fn delete_key(&self) -> Result<(), AppError> {
                Err(AppError::Platform("keyring unavailable".to_owned()))
            }
        }

        let tmp = TestDir::new("wipe_fallback");
        let paths = AppPaths::from_roots(tmp.0.join("data"), tmp.0.join("cache"), None);
        let storage =
            AppStorage::open_with_key_provider(paths.clone(), Arc::new(FailingKeyProvider)).unwrap();

        // (a) Wipe on a keyring-less host BEFORE any secret has ever been stored must succeed
        // and must not strand `.wipe_pending`.
        storage.set_kv("before_secret", "\"PRE_SECRET_SENTINEL\"").unwrap();
        assert!(!storage.vault().using_fallback_vault());
        storage.wipe().unwrap();
        assert!(!paths.wipe_marker_path().exists());
        assert_eq!(storage.get_kv("before_secret").unwrap(), None);

        storage.set_kv("sentinel_key", "\"WIPE_SENTINEL_DB\"").unwrap();
        storage.vault().set_secret("p1:provider:tmdb_api_key", "FALLBACK_SECRET_XYZ").unwrap();
        assert!(storage.vault().using_fallback_vault());
        assert!(paths.vault_path().exists());

        // (b) Wipe after fallback secret, then wipe a second time in a row.
        storage.wipe().unwrap();
        assert!(!paths.vault_path().exists());
        assert!(!paths.wipe_marker_path().exists());
        // Fresh schema v1 + Profile 1 re-opens in WAL mode, so check the sentinel is gone from DB/WAL/SHM.
        for file in [
            paths.db_path(),
            paths.db_path().with_file_name("nuvio.db-wal"),
            paths.db_path().with_file_name("nuvio.db-shm"),
        ] {
            if file.exists() {
                let bytes = fs::read(&file).unwrap();
                assert!(
                    !bytes.windows(16).any(|w| w == b"WIPE_SENTINEL_DB"),
                    "stale sentinel leaked in {}",
                    file.display()
                );
            }
        }
        assert_eq!(storage.get_kv("sentinel_key").unwrap(), None);
        assert_eq!(storage.vault().get_secret("p1:provider:tmdb_api_key").unwrap(), None);

        storage.set_kv("second_wipe_key", "\"SECOND\"").unwrap();
        storage.wipe().unwrap();
        assert!(!paths.wipe_marker_path().exists());
        assert_eq!(storage.get_kv("second_wipe_key").unwrap(), None);

        // Data written after repeated wipes survives reopen (no stranded `.wipe_pending`).
        storage.set_kv("post_wipe_survives", "\"OK\"").unwrap();
        drop(storage);
        let reopened =
            AppStorage::open_with_key_provider(paths, Arc::new(FailingKeyProvider)).unwrap();
        assert_eq!(
            reopened.get_kv("post_wipe_survives").unwrap().as_deref(),
            Some("\"OK\"")
        );
    }

    #[test]
    fn wipe_clears_marker_on_vault_failure_and_reopens_after_post_drop_error() {
        let tmp = TestDir::new("wipe_fail_recovery");
        let paths = AppPaths::from_roots(tmp.0.join("data"), tmp.0.join("cache"), None);
        let provider = Arc::new(MemoryKeyProvider::new());
        let storage = AppStorage::open_with_key_provider(paths.clone(), provider.clone()).unwrap();
        storage.set_kv("keep_me", "\"INTACT\"").unwrap();

        // Simulate wipe_vault failure: `.wipe_pending` must be removed and DB untouched.
        {
            let mut guard = storage.conn.lock().unwrap();
            let err = wipe_with_fn(&paths, &mut guard, || {
                Err(AppError::Vault("simulated vault wipe failure".to_owned()))
            })
            .unwrap_err();
            assert!(err.to_string().contains("simulated vault wipe failure"));
            assert!(guard.is_some());
        }
        assert!(!paths.wipe_marker_path().exists());
        assert_eq!(storage.get_kv("keep_me").unwrap().as_deref(), Some("\"INTACT\""));

        // Reopen must not replay a destructive wipe.
        drop(storage);
        let reopened = AppStorage::open_with_key_provider(paths.clone(), provider.clone()).unwrap();
        assert_eq!(reopened.get_kv("keep_me").unwrap().as_deref(), Some("\"INTACT\""));

        // Force an error after `*guard = None` (cache_dir parent is a regular file so recreate fails).
        let blocker = tmp.0.join("not_a_dir");
        fs::write(&blocker, b"not a directory").unwrap();
        let bad_cache_paths = AppPaths::from_roots(
            tmp.0.join("data2"),
            blocker.join("cache"),
            None,
        );
        fs::create_dir_all(&bad_cache_paths.data_dir).unwrap();
        let mut guard = Some(init_db(&bad_cache_paths.db_path()).unwrap());
        let err = wipe_with_fn(&bad_cache_paths, &mut guard, || Ok(())).unwrap_err();
        assert!(matches!(err, AppError::Io(_)) || !err.to_string().is_empty());
        assert!(guard.is_some(), "connection must be reopened after failure past *guard = None");
        // Verify reopened connection is usable.
        let version: i32 = guard
            .as_ref()
            .unwrap()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn init_db_rejects_newer_schema_user_version_without_modifying_db() {
        let tmp = TestDir::new("newer_schema");
        let paths = AppPaths::from_roots(tmp.0.join("data"), tmp.0.join("cache"), None);
        fs::create_dir_all(&paths.data_dir).unwrap();
        let future_version = SCHEMA_VERSION + 1;

        {
            let conn = Connection::open(paths.db_path()).unwrap();
            conn.execute_batch(
                "CREATE TABLE future_table (val TEXT NOT NULL);
                 INSERT INTO future_table (val) VALUES ('keep');",
            )
            .unwrap();
            conn.pragma_update(None, "user_version", future_version)
                .unwrap();
        }

        let err = AppStorage::open_with_key_provider(paths.clone(), Arc::new(MemoryKeyProvider::new()))
            .err()
            .expect("expected open to fail for newer user_version");
        assert!(
            err.to_string().contains(&future_version.to_string()),
            "unexpected error: {err}"
        );

        let conn = Connection::open(paths.db_path()).unwrap();
        let ver: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(ver, future_version);
        let val: String = conn
            .query_row("SELECT val FROM future_table", [], |r| r.get(0))
            .unwrap();
        assert_eq!(val, "keep");
        let kv_exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='kv_global'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(kv_exists, 0);
    }
}
