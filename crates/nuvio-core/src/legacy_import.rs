use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use quick_xml::events::Event;
use quick_xml::Reader;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::db::{now_unix_ms, AppStorage};
use crate::AppError;

pub const LEGACY_IMPORT_MARKER_KEY: &str = "legacy_import_v1";
pub const MAX_PROPERTIES_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyImportReport {
    pub completed_at: i64,
    pub imported_stores: Vec<String>,
    pub skipped_stores: Vec<String>,
    pub secrets_migrated_count: usize,
    pub session_migrated: bool,
    pub invalid_entries_dropped: usize,
}

const GLOBAL_STORE_KEY_MAP: &[(&str, &str)] = &[
    ("server_configuration", "server_configuration"),
    ("nuvio_sync_client_identity", "sync_client_identity"),
    ("nuvio_member_access", "member_access_cache"),
    ("nuvio_window_state", "window_state"),
    ("nuvio_app_icon", "app_icon"),
    ("nuvio_desktop_tray_settings", "desktop_tray"),
    ("nuvio_desktop_renderer", "renderer_tier"),
    ("nuvio_discord_rich_presence", "discord_rpc"),
    ("nuvio_sentry_settings", "sentry"),
    ("nuvio_controller_input", "controller_input"),
    ("nuvio_controller_sound", "controller_sound"),
    ("nuvio_resume_prompt", "resume_prompt"),
    ("nuvio_player_runtime", "player_runtime_volume"),
    ("nuvio_usenet_performance", "usenet_perf"),
    ("nuvio_profiles", "legacy_profiles"),
    ("nuvio_avatars", "legacy_avatars"),
    ("nuvio_profile_pin_cache", "legacy_profile_pin_cache"),
];

const SECRET_FIELD_SUBSTRINGS: &[&str] = &[
    "api_key",
    "apikey",
    "access_token",
    "refresh_token",
    "profile_token",
    "code_verifier",
    "password",
    "passwd",
    "secret",
    "authorization",
    "bearer",
    "cookie",
    "private_key",
    "jwt",
    "session_id",
    "csrf",
    "client_id",
    "token",
];

/// Runs the strictly read-only one-shot importer against `storage.paths().legacy_data_dir`
/// and platform `java.util.prefs` if `kv_global["legacy_import_v1"]` is not yet set.
pub fn import_legacy_if_needed(storage: &AppStorage) -> Result<Option<LegacyImportReport>, AppError> {
    if storage.get_kv(LEGACY_IMPORT_MARKER_KEY)?.is_some() {
        return Ok(None);
    }
    let Some(legacy_dir) = storage.paths().legacy_data_dir.clone() else {
        return Ok(None);
    };
    let prefs_entries = read_platform_java_prefs();
    if !legacy_dir.is_dir() && prefs_entries.is_empty() {
        return Ok(None);
    }
    import_legacy_from_dir(storage, &legacy_dir, &prefs_entries)
}

/// Testable entry point that never touches host `%APPDATA%\Nuvio` or the OS Registry.
pub fn import_legacy_from_dir(
    storage: &AppStorage,
    legacy_dir: &Path,
    prefs_entries: &[(String, String)],
) -> Result<Option<LegacyImportReport>, AppError> {
    if storage.get_kv(LEGACY_IMPORT_MARKER_KEY)?.is_some() {
        return Ok(None);
    }

    let mut report = LegacyImportReport {
        completed_at: now_unix_ms(),
        imported_stores: Vec::new(),
        skipped_stores: Vec::new(),
        secrets_migrated_count: 0,
        session_migrated: false,
        invalid_entries_dropped: 0,
    };

    if legacy_dir.is_dir() {
        let mut files: Vec<_> = fs::read_dir(legacy_dir)?
            .filter_map(|e| e.ok().map(|de| de.path()))
            .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("properties"))
            .collect();
        files.sort();

        for path in files {
            let store_name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
                .to_owned();
            if store_name.is_empty() {
                continue;
            }
            // Enforce 4 MiB ceiling strictly BEFORE allocating/reading file bytes.
            let len = fs::metadata(&path)?.len();
            if len > MAX_PROPERTIES_BYTES {
                report.skipped_stores.push(store_name);
                continue;
            }
            let raw = fs::read(&path)?;
            let (entries, dropped) = parse_java_properties(&raw);
            report.invalid_entries_dropped += dropped;

            if entries.is_empty() {
                report.skipped_stores.push(store_name);
                continue;
            }
            import_store_entries(storage, &store_name, &entries, &mut report)?;
            report.imported_stores.push(store_name);
        }
    }

    if import_supabase_session_from_prefs(storage, prefs_entries)? {
        report.session_migrated = true;
        report.secrets_migrated_count += 1;
    }

    let marker_json = serde_json::to_string(&report)?;
    storage.set_kv(LEGACY_IMPORT_MARKER_KEY, &marker_json)?;
    Ok(Some(report))
}

const KNOWN_PROFILE_STORES: &[&str] = &[
    "nuvio_theme_settings",
    "nuvio_debrid_settings",
    "nuvio_usenet_sources",
    "nuvio_trakt_auth",
    "nuvio_simkl_auth",
    "nuvio_mdblist_auth",
    "nuvio_player_settings",
    "nuvio_tmdb_settings",
    "nuvio_omdb_settings",
    "nuvio_animeskip_settings",
    "nuvio_plugin_settings",
    "nuvio_plugins",
    "nuvio_addons",
    "nuvio_library",
    "nuvio_collections",
    "nuvio_watch_progress",
    "nuvio_watched",
    "nuvio_home_catalogs",
    "nuvio_catalog_settings",
    "nuvio_search_settings",
    "nuvio_subtitle_settings",
    "nuvio_audio_settings",
    "nuvio_stream_settings",
    "nuvio_layout_settings",
    "nuvio_shell_prefs",
    "nuvio_playback_settings",
    "nuvio_profile_settings",
    "nuvio_tracker_settings",
    "nuvio_ai_settings",
    "nuvio_metadata_settings",
    "nuvio_binge_group",
];

fn parse_store_profile(store_name: &str) -> (i64, String) {
    let lower = store_name.to_ascii_lowercase();
    for idx in 1..=6 {
        for suffix in [format!("_profile_{idx}"), format!("_p{idx}")] {
            if lower.ends_with(&suffix) && store_name.len() > suffix.len() {
                return (idx, store_name[..store_name.len() - suffix.len()].to_owned());
            }
        }
        let num_suffix = format!("_{idx}");
        if lower.ends_with(&num_suffix) && store_name.len() > num_suffix.len() {
            let base = &store_name[..store_name.len() - num_suffix.len()];
            let base_lower = base.to_ascii_lowercase();
            if KNOWN_PROFILE_STORES.iter().any(|s| *s == base_lower) {
                return (idx, base.to_owned());
            }
        }
    }
    (1, store_name.to_owned())
}

fn import_store_entries(
    storage: &AppStorage,
    store_name: &str,
    entries: &BTreeMap<String, String>,
    report: &mut LegacyImportReport,
) -> Result<(), AppError> {
    let (store_profile_idx, base_store_name) = parse_store_profile(store_name);
    let resolve_key_profile = |k: &str| -> (i64, String) {
        match parse_explicit_profile_marker(k) {
            Some((idx, clean)) => (idx, clean),
            None => (store_profile_idx, k.to_owned()),
        }
    };

    match base_store_name.as_str() {
        "nuvio_auth" => {
            let mut flags = Map::new();
            let mut deferred_session_flags: Vec<(String, Value)> = Vec::new();
            let mut local_session_migrated = false;
            for (k, v) in entries {
                if k == "anonymous_user_id" {
                    // Never auto-sign a fresh NuvioAir install into Guest Mode from legacy prefs.
                    continue;
                }
                if looks_like_secret_key(k) || looks_like_session_json(v) {
                    let vault_key = if looks_like_session_json(v) {
                        report.session_migrated = true;
                        local_session_migrated = true;
                        "supabase:session:legacy".to_owned()
                    } else {
                        format!("auth:{k}")
                    };
                    storage.vault().set_secret(&vault_key, v)?;
                    report.secrets_migrated_count += 1;
                } else {
                    let mut parsed = parse_json_or_string(v);
                    scrub_json_secrets(
                        storage,
                        &format!("auth:{k}"),
                        &mut parsed,
                        &mut report.secrets_migrated_count,
                    )?;
                    if k == "had_account_session" || k == "signed_out_notice" {
                        deferred_session_flags.push((k.clone(), parsed));
                    } else {
                        flags.insert(k.clone(), parsed);
                    }
                }
            }
            if local_session_migrated {
                for (k, v) in deferred_session_flags {
                    flags.insert(k, v);
                }
            }
            if !flags.is_empty() {
                storage.set_kv("auth_flags", &Value::Object(flags).to_string())?;
            }
            return Ok(());
        }
        "nuvio_trakt_auth" => {
            return route_entire_store_to_vault(
                storage,
                store_profile_idx,
                entries,
                "tracker",
                "trakt_auth",
                report,
            );
        }
        "nuvio_simkl_auth" => {
            return route_entire_store_to_vault(
                storage,
                store_profile_idx,
                entries,
                "tracker",
                "simkl_auth",
                report,
            );
        }
        "nuvio_mdblist_auth" => {
            return route_entire_store_to_vault(
                storage,
                store_profile_idx,
                entries,
                "tracker",
                "mdblist_auth",
                report,
            );
        }
        "server_credentials" => {
            for (k, v) in entries {
                let (idx, clean_key) = resolve_key_profile(k);
                storage
                    .vault()
                    .set_secret(&format!("p{idx}:server:{clean_key}"), v)?;
                report.secrets_migrated_count += 1;
            }
            return Ok(());
        }
        _ => {}
    }

    if let Some(&(_, kv_key)) = GLOBAL_STORE_KEY_MAP
        .iter()
        .find(|(s, _)| *s == base_store_name.as_str())
    {
        let mut clean = Map::new();
        for (k, v) in entries {
            let (idx, _) = resolve_key_profile(k);
            let sanitized = scrub_entry_into_vault(
                storage,
                idx,
                &base_store_name,
                k,
                v,
                &mut report.secrets_migrated_count,
            )?;
            if let Some(val) = sanitized {
                clean.insert(k.clone(), val);
            }
        }
        if !clean.is_empty() {
            storage.set_kv(kv_key, &Value::Object(clean).to_string())?;
        }
        return Ok(());
    }

    // Default: route to profile_settings (namespace stripped of `nuvio_` prefix), scrubbing secrets.
    let namespace = base_store_name
        .strip_prefix("nuvio_")
        .unwrap_or(&base_store_name);
    let target_ns = match namespace {
        "usenet_sources" => "usenet_sources_nonsecret",
        "theme_settings" => "theme",
        other => other,
    };
    let mut per_profile: BTreeMap<i64, Map<String, Value>> = BTreeMap::new();
    for (k, v) in entries {
        let (idx, _) = resolve_key_profile(k);
        let sanitized = scrub_entry_into_vault(
            storage,
            idx,
            namespace,
            k,
            v,
            &mut report.secrets_migrated_count,
        )?;
        if let Some(val) = sanitized {
            per_profile.entry(idx).or_default().insert(k.clone(), val);
        }
    }
    for (idx, map) in per_profile {
        storage.ensure_profile_exists(idx)?;
        let merged = match storage
            .get_profile_setting(idx, target_ns)?
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        {
            Some(Value::Object(mut existing)) => {
                for (k, v) in map {
                    existing.insert(k, v);
                }
                existing
            }
            _ => map,
        };
        storage.set_profile_setting(idx, target_ns, &Value::Object(merged).to_string())?;
    }
    Ok(())
}

fn route_entire_store_to_vault(
    storage: &AppStorage,
    default_profile_index: i64,
    entries: &BTreeMap<String, String>,
    category: &str,
    name: &str,
    report: &mut LegacyImportReport,
) -> Result<(), AppError> {
    let mut grouped: BTreeMap<i64, Map<String, Value>> = BTreeMap::new();
    for (k, v) in entries {
        let idx = parse_explicit_profile_marker(k)
            .map(|(i, _)| i)
            .unwrap_or(default_profile_index);
        grouped
            .entry(idx)
            .or_default()
            .insert(k.clone(), parse_json_or_string(v));
    }
    for (idx, map) in grouped {
        let payload = Value::Object(map).to_string();
        storage
            .vault()
            .set_secret(&format!("p{idx}:{category}:{name}"), &payload)?;
        report.secrets_migrated_count += 1;
    }
    Ok(())
}

fn scrub_entry_into_vault(
    storage: &AppStorage,
    profile_index: i64,
    store_ns: &str,
    key: &str,
    raw_value: &str,
    migrated_count: &mut usize,
) -> Result<Option<Value>, AppError> {
    if looks_like_secret_key(key) {
        let vault_key = format!("p{profile_index}:{}:{key}", vault_category(store_ns));
        storage.vault().set_secret(&vault_key, raw_value)?;
        *migrated_count += 1;
        return Ok(None);
    }
    if let Ok(mut parsed) = serde_json::from_str::<Value>(raw_value) {
        let path = format!("p{profile_index}:{}:{key}", vault_category(store_ns));
        scrub_json_secrets(storage, &path, &mut parsed, migrated_count)?;
        return Ok(Some(parsed));
    }
    Ok(Some(Value::String(raw_value.to_owned())))
}

fn scrub_json_secrets(
    storage: &AppStorage,
    prefix: &str,
    value: &mut Value,
    migrated_count: &mut usize,
) -> Result<(), AppError> {
    match value {
        Value::Object(map) => {
            let keys: Vec<String> = map.keys().cloned().collect();
            for k in keys {
                if looks_like_secret_key(&k) {
                    if let Some(secret_val) = map.remove(&k) {
                        let as_str = match secret_val {
                            Value::String(s) => s,
                            other => other.to_string(),
                        };
                        if !as_str.is_empty() && as_str != "null" {
                            storage.vault().set_secret(&format!("{prefix}:{k}"), &as_str)?;
                            *migrated_count += 1;
                        }
                    }
                } else if let Some(child) = map.get_mut(&k) {
                    scrub_json_secrets(storage, &format!("{prefix}:{k}"), child, migrated_count)?;
                }
            }
        }
        Value::Array(items) => {
            for (idx, item) in items.iter_mut().enumerate() {
                scrub_json_secrets(storage, &format!("{prefix}:{idx}"), item, migrated_count)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn vault_category(store_ns: &str) -> &'static str {
    if store_ns.contains("debrid") {
        "debrid"
    } else if store_ns.contains("usenet") {
        "usenet"
    } else if store_ns.contains("plugin") {
        "plugin"
    } else if store_ns.contains("trakt") || store_ns.contains("simkl") || store_ns.contains("mdblist") {
        "tracker"
    } else if store_ns.contains("server") {
        "server"
    } else {
        "provider"
    }
}

fn looks_like_secret_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    if lower == "token_type" || lower.ends_with("_token_type") {
        return false;
    }
    if lower.contains("client_id") {
        return lower.contains("animeskip") || lower.contains("anime_skip");
    }
    SECRET_FIELD_SUBSTRINGS
        .iter()
        .filter(|&&s| s != "client_id")
        .any(|needle| lower.contains(needle))
}

fn looks_like_session_json(raw: &str) -> bool {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return false;
    };
    val.get("access_token").and_then(Value::as_str).is_some_and(|s| !s.is_empty())
        && val.get("refresh_token").and_then(Value::as_str).is_some_and(|s| !s.is_empty())
}

fn parse_json_or_string(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_owned()))
}

fn parse_explicit_profile_marker(key: &str) -> Option<(i64, String)> {
    let lower = key.to_ascii_lowercase();
    for idx in 1..=6 {
        for suffix in [format!("_profile_{idx}"), format!("profile_{idx}"), format!("_p{idx}")] {
            if lower.ends_with(&suffix) && key.len() > suffix.len() {
                return Some((idx, key[..key.len() - suffix.len()].to_owned()));
            }
        }
        for prefix in [
            format!("profile_{idx}_"),
            format!("profile_{idx}."),
            format!("profile_{idx}:"),
        ] {
            if lower.starts_with(&prefix) && key.len() > prefix.len() {
                return Some((idx, key[prefix.len()..].to_owned()));
            }
        }
    }
    None
}

#[cfg(test)]
fn infer_profile_index(key: &str) -> (i64, String) {
    parse_explicit_profile_marker(key).unwrap_or_else(|| (1, key.to_owned()))
}

fn import_supabase_session_from_prefs(
    storage: &AppStorage,
    prefs_entries: &[(String, String)],
) -> Result<bool, AppError> {
    for (key, value) in prefs_entries {
        if !looks_like_session_json(value) {
            continue;
        }
        let mut hasher = Sha256::new();
        hasher.update(key.as_bytes());
        let hash = &hex::encode(hasher.finalize())[..12];
        storage
            .vault()
            .set_secret(&format!("supabase:session:{hash}"), value)?;
        return Ok(true);
    }
    Ok(false)
}

/// Parses Java `.properties` bytes using ISO-8859-1 (`byte as char`), line continuations,
/// comments (`#`/`!`), and `\uXXXX` / `\n` / `\r` / `\t` / `\\` escapes.
/// Returns `(entries, invalid_escape_count)`.
pub fn parse_java_properties(bytes: &[u8]) -> (BTreeMap<String, String>, usize) {
    let text: String = bytes.iter().map(|&b| b as char).collect();
    let mut lines: Vec<&str> = Vec::new();
    let mut start = 0usize;
    let raw = text.as_str();
    let mut i = 0usize;
    let mut chars = raw.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if ch == '\r' {
            lines.push(&raw[start..idx]);
            if let Some(&(_, '\n')) = chars.peek() {
                let (next_idx, _) = chars.next().unwrap();
                start = next_idx + 1;
            } else {
                start = idx + 1;
            }
        } else if ch == '\n' {
            lines.push(&raw[start..idx]);
            start = idx + 1;
        }
        i = idx + ch.len_utf8();
    }
    if start < i || (start == 0 && !raw.is_empty()) {
        lines.push(&raw[start..]);
    }

    let mut entries = BTreeMap::new();
    let mut invalid = 0usize;
    let mut idx = 0usize;

    while idx < lines.len() {
        let mut logical = lines[idx].trim_start_matches([' ', '\t', '\x0c']).to_owned();
        idx += 1;
        if logical.is_empty() || logical.starts_with('#') || logical.starts_with('!') {
            continue;
        }
        while has_odd_trailing_backslashes(&logical) {
            logical.pop();
            if idx >= lines.len() {
                break;
            }
            let next = lines[idx].trim_start_matches([' ', '\t', '\x0c']);
            logical.push_str(next);
            idx += 1;
        }
        if let Some((raw_k, raw_v)) = split_java_property_kv(&logical) {
            let (k, bad_k) = unescape_java_property(raw_k);
            let (v, bad_v) = unescape_java_property(raw_v);
            invalid += bad_k + bad_v;
            if !k.is_empty() {
                entries.insert(k, v);
            }
        }
    }

    (entries, invalid)
}

fn has_odd_trailing_backslashes(s: &str) -> bool {
    let mut count = 0usize;
    for ch in s.chars().rev() {
        if ch == '\\' {
            count += 1;
        } else {
            break;
        }
    }
    count % 2 == 1
}

fn split_java_property_kv(line: &str) -> Option<(&str, &str)> {
    let mut escaped = false;
    let mut chars = line.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '=' || ch == ':' {
            let val = line[idx + ch.len_utf8()..].trim_start_matches([' ', '\t', '\x0c']);
            return Some((line[..idx].trim_end_matches([' ', '\t', '\x0c']), val));
        }
        if ch == ' ' || ch == '\t' || ch == '\x0c' {
            let key = &line[..idx];
            let mut rest = line[idx..].trim_start_matches([' ', '\t', '\x0c']);
            if let Some(after_sep) = rest.strip_prefix(['=', ':']) {
                rest = after_sep.trim_start_matches([' ', '\t', '\x0c']);
            }
            return Some((key, rest));
        }
    }
    Some((line, ""))
}

fn unescape_java_property(raw: &str) -> (String, usize) {
    let mut out = String::with_capacity(raw.len());
    let mut invalid = 0usize;
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('f') => out.push('\x0c'),
            Some('\\') => out.push('\\'),
            Some('u') => {
                let mut hex = String::with_capacity(4);
                for _ in 0..4 {
                    if let Some(&h) = chars.peek() {
                        if h.is_ascii_hexdigit() {
                            hex.push(chars.next().unwrap());
                        } else {
                            break;
                        }
                    }
                }
                if hex.len() == 4 {
                    if let Ok(code) = u32::from_str_radix(&hex, 16) {
                        if let Some(decoded) = char::from_u32(code) {
                            out.push(decoded);
                            continue;
                        }
                    }
                }
                invalid += 1;
            }
            Some(other) => out.push(other),
            None => {}
        }
    }
    (out, invalid)
}

/// Decodes Java `java.util.prefs` Windows Registry escaping:
/// `//` -> `/`, `/uXXXX` -> Unicode char, `/X` -> `X` (e.g. `/A` -> `A`).
pub fn decode_java_prefs_name(encoded: &str) -> String {
    let mut out = String::with_capacity(encoded.len());
    let mut chars = encoded.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '/' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('/') => out.push('/'),
            Some('u') => {
                let mut hex = String::with_capacity(4);
                for _ in 0..4 {
                    if let Some(&h) = chars.peek() {
                        if h.is_ascii_hexdigit() {
                            hex.push(chars.next().unwrap());
                        } else {
                            break;
                        }
                    }
                }
                if hex.len() == 4 {
                    if let Ok(code) = u32::from_str_radix(&hex, 16) {
                        if let Some(decoded) = char::from_u32(code) {
                            out.push(decoded);
                            continue;
                        }
                    }
                }
                out.push('u');
                out.push_str(&hex);
            }
            Some(next) => out.push(next),
            None => out.push('/'),
        }
    }
    out
}

/// Parses Linux `~/.java/.userPrefs/.../prefs.xml` read-only using `quick-xml`.
pub fn parse_linux_prefs_xml(xml_bytes: &[u8]) -> BTreeMap<String, String> {
    let mut reader = Reader::from_reader(xml_bytes);
    let mut out = BTreeMap::new();
    let mut path_stack: Vec<String> = Vec::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) if e.name().as_ref() == b"node" => {
                let name = xml_attr(&e, b"name", &reader).unwrap_or_default();
                path_stack.push(name);
            }
            Ok(Event::End(e)) if e.name().as_ref() == b"node" => {
                path_stack.pop();
            }
            Ok(Event::Empty(e)) if e.name().as_ref() == b"entry" => {
                if let (Some(k), Some(v)) = (
                    xml_attr(&e, b"key", &reader),
                    xml_attr(&e, b"value", &reader),
                ) {
                    let full_key = if path_stack.is_empty() {
                        k
                    } else {
                        format!("{}/{k}", path_stack.join("/"))
                    };
                    out.insert(full_key, v);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

/// Parses macOS XML plist (`com.apple.java.util.prefs.plist`) read-only using `quick-xml`.
pub fn parse_macos_plist_xml(xml_bytes: &[u8]) -> BTreeMap<String, String> {
    let mut reader = Reader::from_reader(xml_bytes);
    let mut out = BTreeMap::new();
    let mut key_stack: Vec<String> = Vec::new();
    // Track whether each open `<dict>` actually pushed a key onto `key_stack`
    // so `<array><dict>...</dict></array>` and root `<dict>` never over-pop parents.
    let mut dict_pushed: Vec<bool> = Vec::new();
    let mut pending_key: Option<String> = None;
    let mut reading: Option<PlistField> = None;
    let mut buf = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => match e.name().as_ref() {
                b"dict" => {
                    if let Some(k) = pending_key.take() {
                        key_stack.push(k);
                        dict_pushed.push(true);
                    } else {
                        dict_pushed.push(false);
                    }
                }
                b"array" => {
                    pending_key.take();
                }
                b"key" => {
                    reading = Some(PlistField::Key);
                    buf.clear();
                }
                b"string" => {
                    reading = Some(PlistField::String);
                    buf.clear();
                }
                _ => {
                    pending_key.take();
                }
            },
            Ok(Event::Empty(_)) => {
                pending_key.take();
            }
            Ok(Event::End(e)) => match e.name().as_ref() {
                b"dict" => {
                    if dict_pushed.pop() == Some(true) {
                        key_stack.pop();
                    }
                    pending_key.take();
                }
                b"key" => {
                    pending_key = Some(buf.clone());
                    reading = None;
                    buf.clear();
                }
                b"string" => {
                    if let Some(k) = pending_key.take() {
                        let full = if key_stack.is_empty() {
                            k
                        } else {
                            format!("{}/{k}", key_stack.join("/"))
                        };
                        out.insert(full, buf.clone());
                    }
                    reading = None;
                    buf.clear();
                }
                _ => {}
            },
            Ok(Event::Text(e)) if reading.is_some() => {
                if let Ok(s) = e.unescape() {
                    buf.push_str(&s);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

enum PlistField {
    Key,
    String,
}

fn xml_attr(
    e: &quick_xml::events::BytesStart<'_>,
    key: &[u8],
    reader: &Reader<&[u8]>,
) -> Option<String> {
    for attr in e.attributes().flatten() {
        if attr.key.as_ref() == key {
            return attr
                .decode_and_unescape_value(reader.decoder())
                .ok()
                .map(|s| s.into_owned());
        }
    }
    None
}

fn read_platform_java_prefs() -> Vec<(String, String)> {
    #[cfg(target_os = "windows")]
    {
        return read_windows_java_prefs();
    }
    #[cfg(target_os = "macos")]
    {
        return read_macos_java_prefs();
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        return read_linux_java_prefs();
    }
}

#[cfg(target_os = "windows")]
fn read_windows_java_prefs() -> Vec<(String, String)> {
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, REG_EXPAND_SZ, REG_SZ, RegCloseKey, RegEnumKeyExW,
        RegEnumValueW, RegOpenKeyExW,
    };

    struct RegGuard(HKEY);
    impl Drop for RegGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { RegCloseKey(self.0) };
            }
        }
    }

    fn walk(
        subkey: &str,
        depth: usize,
        visited: &mut usize,
        out: &mut Vec<(String, String)>,
    ) {
        if depth > 8 || *visited > 512 {
            return;
        }
        *visited += 1;
        let wide: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
        let mut hkey: HKEY = std::ptr::null_mut();
        let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wide.as_ptr(), 0, KEY_READ, &mut hkey) };
        if rc != 0 || hkey.is_null() {
            return;
        }
        let _guard = RegGuard(hkey);

        let decoded_path = decode_java_prefs_name(subkey);
        let path_relevant = {
            let l = decoded_path.to_ascii_lowercase();
            l.contains("nuvio") || l.contains("supabase")
        };

        let mut val_idx = 0u32;
        loop {
            const ERROR_MORE_DATA: u32 = 234;
            let mut name_buf = [0u16; 1024];
            let mut val_type = 0u32;
            let mut data_buf = vec![0u8; 8192];
            let mut name_len;
            let mut data_len;
            let mut q;
            let mut retries = 0usize;
            loop {
                name_len = name_buf.len() as u32;
                data_len = data_buf.len() as u32;
                q = unsafe {
                    RegEnumValueW(
                        hkey,
                        val_idx,
                        name_buf.as_mut_ptr(),
                        &mut name_len,
                        std::ptr::null_mut(),
                        &mut val_type,
                        data_buf.as_mut_ptr(),
                        &mut data_len,
                    )
                };
                if q == ERROR_MORE_DATA
                    && retries < 4
                    && (data_len as usize) > data_buf.len()
                    && (data_len as u64) <= MAX_PROPERTIES_BYTES
                {
                    data_buf.resize(data_len as usize, 0);
                    retries += 1;
                    continue;
                }
                break;
            }
            if q == ERROR_MORE_DATA {
                val_idx += 1;
                continue;
            }
            if q != 0 {
                break;
            }
            val_idx += 1;
            if val_type == REG_SZ || val_type == REG_EXPAND_SZ {
                let raw_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
                let name = decode_java_prefs_name(&raw_name);
                let name_lower = name.to_ascii_lowercase();
                if path_relevant || name_lower.contains("nuvio") || name_lower.contains("supabase") {
                    let words: Vec<u16> = data_buf[..data_len as usize]
                        .chunks_exact(2)
                        .map(|c| u16::from_le_bytes([c[0], c[1]]))
                        .take_while(|&w| w != 0)
                        .collect();
                    let raw_val = String::from_utf16_lossy(&words);
                    out.push((format!("{decoded_path}\\{name}"), raw_val));
                }
            }
        }

        let mut key_idx = 0u32;
        loop {
            let mut child_buf = [0u16; 512];
            let mut child_len = child_buf.len() as u32;
            let q = unsafe {
                RegEnumKeyExW(
                    hkey,
                    key_idx,
                    child_buf.as_mut_ptr(),
                    &mut child_len,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if q != 0 {
                break;
            }
            key_idx += 1;
            let child = String::from_utf16_lossy(&child_buf[..child_len as usize]);
            walk(&format!("{subkey}\\{child}"), depth + 1, visited, out);
        }
    }

    let mut out = Vec::new();
    let mut visited = 0usize;
    walk("Software\\JavaSoft\\Prefs", 0, &mut visited, &mut out);
    out
}

#[cfg(target_os = "macos")]
fn read_macos_java_prefs() -> Vec<(String, String)> {
    let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) else {
        return Vec::new();
    };
    let plist_path = home
        .join("Library")
        .join("Preferences")
        .join("com.apple.java.util.prefs.plist");
    let Ok(meta) = fs::metadata(&plist_path) else {
        return Vec::new();
    };
    if meta.len() > MAX_PROPERTIES_BYTES {
        return Vec::new();
    }
    let Ok(raw) = fs::read(&plist_path) else {
        return Vec::new();
    };
    let xml_bytes = if raw.starts_with(b"bplist") {
        let Ok(output) = std::process::Command::new("plutil")
            .args(["-convert", "xml1", "-o", "-"])
            .arg(&plist_path)
            .output()
        else {
            return Vec::new();
        };
        if !output.status.success() || (output.stdout.len() as u64) > MAX_PROPERTIES_BYTES {
            return Vec::new();
        }
        output.stdout
    } else {
        raw
    };
    parse_macos_plist_xml(&xml_bytes)
        .into_iter()
        .filter(|(k, _)| {
            let l = k.to_ascii_lowercase();
            l.contains("nuvio") || l.contains("supabase")
        })
        .collect()
}

#[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
fn read_linux_java_prefs() -> Vec<(String, String)> {
    let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) else {
        return Vec::new();
    };
    let root = home.join(".java").join(".userPrefs");
    if !root.is_dir() {
        return Vec::new();
    }
    let mut out = Vec::new();
    collect_linux_prefs(&root, 0, &mut out);
    out
}

#[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
fn collect_linux_prefs(dir: &Path, depth: usize, out: &mut Vec<(String, String)>) {
    if depth > 8 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_linux_prefs(&path, depth + 1, out);
        } else if path.file_name().and_then(|s| s.to_str()) == Some("prefs.xml") {
            let Ok(meta) = fs::metadata(&path) else {
                continue;
            };
            if meta.len() > MAX_PROPERTIES_BYTES {
                continue;
            }
            if let Ok(xml) = fs::read(&path) {
                let path_str = path.to_string_lossy().to_ascii_lowercase();
                for (k, v) in parse_linux_prefs_xml(&xml) {
                    let kl = k.to_ascii_lowercase();
                    if path_str.contains("nuvio") || kl.contains("nuvio") || kl.contains("supabase") {
                        out.push((format!("{}/{k}", path.display()), v));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    use super::*;
    use crate::paths::AppPaths;
    use crate::vault::MemoryKeyProvider;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(label: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "nuvio_core_legacy_{label}_{}_{id}",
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
    fn parses_iso_8859_1_java_properties_continuations_and_escapes() {
        // Raw 0xE9 = ISO-8859-1 'é' (invalid UTF-8 on its own, must map to U+00E9).
        let mut raw = b"# comment\n! alt comment\n\nname = caf".to_vec();
        raw.push(0xE9);
        raw.extend_from_slice(
            b"\ncont: line1\\\n    line2\\n\\t\\\\\\u0041\nspaced key value\\=1\n",
        );
        let (map, invalid) = parse_java_properties(&raw);
        assert_eq!(invalid, 0);
        assert_eq!(map.get("name").map(String::as_str), Some("café"));
        assert_eq!(map.get("cont").map(String::as_str), Some("line1line2\n\t\\A"));
        assert_eq!(map.get("spaced").map(String::as_str), Some("key value=1"));
    }

    #[test]
    fn decodes_java_prefs_escaping_and_parses_linux_macos_xml() {
        assert_eq!(
            decode_java_prefs_name("supabase_/A_auth/B//sub/u0043"),
            "supabase_A_authB/subC"
        );

        let linux_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<preferences EXTERNAL_XML_VERSION="1.0">
  <root type="user">
    <map/>
    <node name="com">
      <map/>
      <node name="nuvio">
        <map>
          <entry key="sb-session" value="{&quot;access_token&quot;:&quot;a1&quot;,&quot;refresh_token&quot;:&quot;r1&quot;}"/>
        </map>
      </node>
    </node>
  </root>
</preferences>"#;
        let parsed_lin = parse_linux_prefs_xml(linux_xml);
        assert!(parsed_lin.contains_key("com/nuvio/sb-session"));

        let mac_plist = br#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>com/nuvio</key><dict>
    <key>sb-session</key><string>{"access_token":"m1","refresh_token":"mr1"}</string>
  </dict>
</dict></plist>"#;
        let parsed_mac = parse_macos_plist_xml(mac_plist);
        assert!(parsed_mac.contains_key("com/nuvio/sb-session"));
    }

    #[test]
    fn imports_read_only_routes_secrets_to_vault_and_enforces_4mb_guard() {
        let tmp = TestDir::new("import");
        let legacy = tmp.0.join("Nuvio");
        fs::create_dir_all(&legacy).unwrap();

        let debrid_file = legacy.join("nuvio_debrid_settings.properties");
        let debrid_content = b"torbox_enabled=true\ntorbox_api_key=TORBOX_SECRET_9999\n";
        fs::write(&debrid_file, debrid_content).unwrap();

        let usenet_file = legacy.join("nuvio_usenet_sources.properties");
        let usenet_content =
            br#"sources=[{"id":"u1","host":"news.example.com","password":"NNTP_PASSWORD_777"}]"#;
        fs::write(&usenet_file, usenet_content).unwrap();

        let theme_file = legacy.join("nuvio_theme_settings.properties");
        fs::write(&theme_file, b"palette=ocean\n").unwrap();

        // Exceeds 4 MiB ceiling -> must be skipped without reading.
        let watched_file = legacy.join("nuvio_watched.properties");
        let big = vec![b'x'; (MAX_PROPERTIES_BYTES + 16) as usize];
        fs::write(&watched_file, &big).unwrap();

        let paths = AppPaths::from_roots(tmp.0.join("NuvioAir"), tmp.0.join("Cache"), Some(legacy.clone()));
        let storage = AppStorage::open_with_key_provider(paths.clone(), Arc::new(MemoryKeyProvider::new())).unwrap();

        let prefs = vec![(
            "Software\\JavaSoft\\Prefs\\com\\nuvio\\sb-session".to_owned(),
            r#"{"access_token":"SUPA_ACCESS_TOK","refresh_token":"SUPA_REFRESH_TOK"}"#.to_owned(),
        )];

        let report = import_legacy_from_dir(&storage, &legacy, &prefs)
            .unwrap()
            .expect("first import runs");
        assert!(report.session_migrated);
        assert!(report.secrets_migrated_count >= 3);
        assert!(report.skipped_stores.contains(&"nuvio_watched".to_owned()));
        assert!(report.imported_stores.contains(&"nuvio_debrid_settings".to_owned()));

        // Strictly read-only: legacy files untouched and byte-identical.
        assert_eq!(fs::read(&debrid_file).unwrap(), debrid_content);
        assert_eq!(fs::read(&usenet_file).unwrap(), usenet_content);
        assert_eq!(fs::read(&watched_file).unwrap().len(), big.len());

        // Non-secret settings imported into SQLite.
        assert!(storage
            .get_profile_setting(1, "theme")
            .unwrap()
            .unwrap()
            .contains("ocean"));
        assert!(storage
            .get_profile_setting(1, "usenet_sources_nonsecret")
            .unwrap()
            .unwrap()
            .contains("news.example.com"));

        // Zero plaintext secrets anywhere in nuvio.db bytes.
        let db_bytes = fs::read(paths.db_path()).unwrap();
        for secret in [b"TORBOX_SECRET_9999".as_slice(), b"NNTP_PASSWORD_777", b"SUPA_ACCESS_TOK", b"SUPA_REFRESH_TOK"] {
            assert!(
                !db_bytes.windows(secret.len()).any(|w| w == secret),
                "leaked secret into nuvio.db"
            );
        }

        // One-shot guard prevents re-import.
        assert!(import_legacy_from_dir(&storage, &legacy, &prefs).unwrap().is_none());
    }

    #[test]
    fn imports_multi_profile_ignores_color_2_scrubs_auth_json_and_handles_plist_array_dicts() {
        assert_eq!(infer_profile_index("color_2"), (1, "color_2".to_owned()));
        assert_eq!(infer_profile_index("theme_p2"), (2, "theme".to_owned()));
        assert_eq!(
            infer_profile_index("profile_3_palette"),
            (3, "palette".to_owned())
        );
        assert_eq!(
            infer_profile_index("palette_profile_4"),
            (4, "palette".to_owned())
        );
        assert_eq!(parse_store_profile("nuvio_theme_settings_2"), (2, "nuvio_theme_settings".to_owned()));
        assert_eq!(parse_store_profile("nuvio_theme_settings_p5"), (5, "nuvio_theme_settings".to_owned()));
        assert_eq!(parse_store_profile("unknown_store_2"), (1, "unknown_store_2".to_owned()));

        let mac_plist_array = br#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>com/nuvio</key><dict>
    <key>items</key><array>
      <dict><key>nested</key><string>v1</string></dict>
      <dict><key>nested</key><string>v2</string></dict>
    </array>
    <key>after</key><string>ok</string>
  </dict>
</dict></plist>"#;
        let parsed = parse_macos_plist_xml(mac_plist_array);
        assert_eq!(parsed.get("com/nuvio/after").map(String::as_str), Some("ok"));

        let tmp = TestDir::new("multiprofile");
        let legacy = tmp.0.join("Nuvio");
        fs::create_dir_all(&legacy).unwrap();

        fs::write(
            legacy.join("nuvio_theme_settings.properties"),
            b"color_2=#112233\npalette_p2=emerald\nprofile_3_palette=ocean\n",
        )
        .unwrap();
        fs::write(
            legacy.join("nuvio_player_settings_4.properties"),
            b"autoplay=true\n",
        )
        .unwrap();
        fs::write(
            legacy.join("nuvio_auth.properties"),
            br#"meta={"signed_in":true,"access_token":"AUTH_JSON_SECRET_888"}"#,
        )
        .unwrap();

        let paths = AppPaths::from_roots(tmp.0.join("NuvioAir"), tmp.0.join("Cache"), Some(legacy.clone()));
        let storage = AppStorage::open_with_key_provider(paths.clone(), Arc::new(MemoryKeyProvider::new())).unwrap();

        let report = import_legacy_from_dir(&storage, &legacy, &[])
            .unwrap()
            .expect("import runs");
        assert!(report.secrets_migrated_count >= 1);

        // Innocent color_2 stays on profile 1 under namespace "theme".
        let p1_theme = storage.get_profile_setting(1, "theme").unwrap().unwrap();
        assert!(p1_theme.contains("color_2"));
        // Explicit _p2, profile_3_, and store stem _4 auto-created profiles without FK failure.
        let p2_theme = storage.get_profile_setting(2, "theme").unwrap().unwrap();
        assert!(p2_theme.contains("emerald"));
        let p3_theme = storage.get_profile_setting(3, "theme").unwrap().unwrap();
        assert!(p3_theme.contains("ocean"));
        let p4_player = storage.get_profile_setting(4, "player_settings").unwrap().unwrap();
        assert!(p4_player.contains("autoplay"));

        // Auth JSON secret was scrubbed into vault and absent from auth_flags + nuvio.db.
        let flags = storage.get_kv("auth_flags").unwrap().unwrap();
        assert!(flags.contains("signed_in"));
        assert!(!flags.contains("AUTH_JSON_SECRET_888"));
        assert_eq!(
            storage.vault().get_secret("auth:meta:access_token").unwrap().as_deref(),
            Some("AUTH_JSON_SECRET_888")
        );
        let db_bytes = fs::read(paths.db_path()).unwrap();
        assert!(!db_bytes.windows(20).any(|w| w == b"AUTH_JSON_SECRET_888"));
    }

    #[test]
    fn legacy_auth_skips_anonymous_user_id_and_orphan_session_flags() {
        let tmp = TestDir::new("legacy_auth_skip_guest");
        let legacy = tmp.0.join("Nuvio");
        fs::create_dir_all(&legacy).unwrap();
        fs::write(
            legacy.join("nuvio_auth.properties"),
            b"anonymous_user_id=anon-uuid-123\nhad_account_session=true\nsigned_out_notice=true\ncustom_flag=kept\n",
        )
        .unwrap();

        let paths = AppPaths::from_roots(tmp.0.join("NuvioAir"), tmp.0.join("Cache"), Some(legacy.clone()));
        let storage = AppStorage::open_with_key_provider(paths, Arc::new(MemoryKeyProvider::new())).unwrap();

        let report = import_legacy_from_dir(&storage, &legacy, &[])
            .unwrap()
            .expect("import runs");
        assert!(!report.session_migrated);

        let flags_raw = storage.get_kv("auth_flags").unwrap().unwrap();
        let flags: Value = serde_json::from_str(&flags_raw).unwrap();
        assert!(flags.get("anonymous_user_id").is_none());
        assert!(flags.get("had_account_session").is_none());
        assert!(flags.get("signed_out_notice").is_none());
        assert_eq!(flags.get("custom_flag").and_then(Value::as_str), Some("kept"));
    }
}
