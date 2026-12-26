//! Lossless unknown-field preservation (`CollectionJsonPreserver`) and strict
//! `validate_import_model` / URL safety / bounds validation for Collection JSON import/export.

use std::collections::{HashMap, HashSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use url::Url;

use crate::library::collections::{
    CollectionCatalogSource, CollectionFolder, CollectionModel, CollectionSource,
};

pub const MAX_COLLECTION_IMPORT_BYTES: usize = 10 * 1024 * 1024;
pub const MAX_PRESERVED_UNKNOWN_JSON_BYTES: usize = 256 * 1024;
pub const MAX_COLLECTIONS: usize = 200;
pub const MAX_FOLDERS_PER_COLLECTION: usize = 200;
pub const MAX_SOURCES_PER_FOLDER: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationResult {
    pub valid: bool,
    pub error: Option<String>,
    pub collection_count: usize,
    pub folder_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CollectionImportError {
    EmptyJson,
    PayloadTooLarge,
    UnknownPayloadTooLarge { bytes: usize, max: usize },
    InvalidJson(String),
    RootNotArray,
    TooManyCollections { count: usize, max: usize },
    BlankCollectionId { index: usize },
    DuplicateCollectionId { id: String },
    BlankCollectionTitle { id: String },
    TooManyFolders {
        collection_title: String,
        count: usize,
        max: usize,
    },
    BlankFolderId {
        index: usize,
        collection_title: String,
    },
    DuplicateFolderId {
        id: String,
        collection_title: String,
    },
    BlankFolderTitle {
        id: String,
        collection_title: String,
    },
    TooManySources {
        folder_title: String,
        count: usize,
        max: usize,
    },
    InvalidTraktListId { index: usize, folder_title: String },
    BlankSourceFields { index: usize, folder_title: String },
    UnsafeUrl { field: String, url: String },
}

impl fmt::Display for CollectionImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyJson => write!(f, "collection JSON is empty"),
            Self::PayloadTooLarge => {
                write!(f, "collection JSON exceeds max size of {MAX_COLLECTION_IMPORT_BYTES} bytes")
            }
            Self::UnknownPayloadTooLarge { bytes, max } => {
                write!(
                    f,
                    "preserved unknown collection JSON ({bytes} bytes) exceeds max size of {max} bytes"
                )
            }
            Self::InvalidJson(msg) => write!(f, "invalid collection JSON: {msg}"),
            Self::RootNotArray => write!(f, "collection JSON root must be an array"),
            Self::TooManyCollections { count, max } => {
                write!(f, "too many collections ({count} > {max})")
            }
            Self::BlankCollectionId { index } => {
                write!(f, "collection at index {index} has a blank id")
            }
            Self::DuplicateCollectionId { id } => write!(f, "duplicate collection id: {id}"),
            Self::BlankCollectionTitle { id } => write!(f, "collection '{id}' has a blank title"),
            Self::TooManyFolders {
                collection_title,
                count,
                max,
            } => write!(
                f,
                "collection '{collection_title}' has too many folders ({count} > {max})"
            ),
            Self::BlankFolderId {
                index,
                collection_title,
            } => write!(
                f,
                "folder at index {index} in collection '{collection_title}' has a blank id"
            ),
            Self::DuplicateFolderId {
                id,
                collection_title,
            } => write!(
                f,
                "duplicate folder id '{id}' in collection '{collection_title}'"
            ),
            Self::BlankFolderTitle {
                id,
                collection_title,
            } => write!(
                f,
                "folder '{id}' in collection '{collection_title}' has a blank title"
            ),
            Self::TooManySources {
                folder_title,
                count,
                max,
            } => write!(
                f,
                "folder '{folder_title}' has too many sources ({count} > {max})"
            ),
            Self::InvalidTraktListId {
                index,
                folder_title,
            } => write!(
                f,
                "source at index {index} in folder '{folder_title}' has invalid Trakt list id"
            ),
            Self::BlankSourceFields {
                index,
                folder_title,
            } => write!(
                f,
                "source at index {index} in folder '{folder_title}' has blank required fields"
            ),
            Self::UnsafeUrl { field, url } => {
                write!(f, "unsafe URL scheme in {field}: {url}")
            }
        }
    }
}

impl std::error::Error for CollectionImportError {}

/// Validates collection import schema, uniqueness, bounds, source fields, and URL safety.
pub fn validate_import_model(collections: &[CollectionModel]) -> Result<(), CollectionImportError> {
    if collections.len() > MAX_COLLECTIONS {
        return Err(CollectionImportError::TooManyCollections {
            count: collections.len(),
            max: MAX_COLLECTIONS,
        });
    }

    let mut collection_ids = HashSet::new();
    for (ci, collection) in collections.iter().enumerate() {
        if collection.id.trim().is_empty() {
            return Err(CollectionImportError::BlankCollectionId { index: ci + 1 });
        }
        if !collection_ids.insert(collection.id.clone()) {
            return Err(CollectionImportError::DuplicateCollectionId {
                id: collection.id.clone(),
            });
        }
        if collection.title.trim().is_empty() {
            return Err(CollectionImportError::BlankCollectionTitle {
                id: collection.id.clone(),
            });
        }
        validate_optional_http_url("backdropImageUrl", collection.backdrop_image_url.as_deref())?;

        if collection.folders.len() > MAX_FOLDERS_PER_COLLECTION {
            return Err(CollectionImportError::TooManyFolders {
                collection_title: collection.title.clone(),
                count: collection.folders.len(),
                max: MAX_FOLDERS_PER_COLLECTION,
            });
        }

        let mut folder_ids = HashSet::new();
        for (fi, folder) in collection.folders.iter().enumerate() {
            if folder.id.trim().is_empty() {
                return Err(CollectionImportError::BlankFolderId {
                    index: fi + 1,
                    collection_title: collection.title.clone(),
                });
            }
            if !folder_ids.insert(folder.id.clone()) {
                return Err(CollectionImportError::DuplicateFolderId {
                    id: folder.id.clone(),
                    collection_title: collection.title.clone(),
                });
            }
            if folder.title.trim().is_empty() {
                return Err(CollectionImportError::BlankFolderTitle {
                    id: folder.id.clone(),
                    collection_title: collection.title.clone(),
                });
            }

            validate_optional_http_url("coverImageUrl", folder.cover_image_url.as_deref())?;
            validate_optional_http_url("focusGifUrl", folder.focus_gif_url.as_deref())?;
            validate_optional_http_url("heroBackdropUrl", folder.hero_backdrop_url.as_deref())?;
            validate_optional_http_url("heroVideoUrl", folder.hero_video_url.as_deref())?;
            validate_optional_http_url("titleLogoUrl", folder.title_logo_url.as_deref())?;

            let sources = folder.resolved_sources();
            if sources.len() > MAX_SOURCES_PER_FOLDER {
                return Err(CollectionImportError::TooManySources {
                    folder_title: folder.title.clone(),
                    count: sources.len(),
                    max: MAX_SOURCES_PER_FOLDER,
                });
            }
            for (si, source) in sources.iter().enumerate() {
                if source.has_invalid_trakt_list_id() {
                    return Err(CollectionImportError::InvalidTraktListId {
                        index: si + 1,
                        folder_title: folder.title.clone(),
                    });
                }
                let invalid_addon = !source.is_tmdb()
                    && !source.is_trakt()
                    && (is_blank_opt(source.addon_id.as_deref())
                        || is_blank_opt(source.content_type.as_deref())
                        || is_blank_opt(source.catalog_id.as_deref()));
                let invalid_tmdb =
                    source.is_tmdb() && is_blank_opt(source.tmdb_source_type.as_deref());
                if invalid_addon || invalid_tmdb {
                    return Err(CollectionImportError::BlankSourceFields {
                        index: si + 1,
                        folder_title: folder.title.clone(),
                    });
                }
            }
        }
    }
    Ok(())
}

pub fn validate_collection_json(json_str: &str) -> ValidationResult {
    match import_collections_json(json_str) {
        Ok((collections, _)) => ValidationResult {
            valid: true,
            error: None,
            collection_count: collections.len(),
            folder_count: collections.iter().map(|c| c.folders.len()).sum(),
        },
        Err(err) => ValidationResult {
            valid: false,
            error: Some(err.to_string()),
            collection_count: 0,
            folder_count: 0,
        },
    }
}

pub fn import_collections_json(
    json_str: &str,
) -> Result<(Vec<CollectionModel>, Value), CollectionImportError> {
    if json_str.trim().is_empty() {
        return Err(CollectionImportError::EmptyJson);
    }
    if json_str.len() > MAX_COLLECTION_IMPORT_BYTES {
        return Err(CollectionImportError::PayloadTooLarge);
    }
    let raw: Value = serde_json::from_str(json_str)
        .map_err(|e| CollectionImportError::InvalidJson(e.to_string()))?;
    if !raw.is_array() {
        return Err(CollectionImportError::RootNotArray);
    }
    let sanitized_raw = sanitize_json_value(&raw);
    let collections: Vec<CollectionModel> = serde_json::from_value(sanitized_raw.clone())
        .map_err(|e| CollectionImportError::InvalidJson(e.to_string()))?;
    validate_import_model(&collections)?;
    let unknown_bytes = preserved_unknown_json_bytes(&sanitized_raw, &collections);
    if unknown_bytes > MAX_PRESERVED_UNKNOWN_JSON_BYTES {
        return Err(CollectionImportError::UnknownPayloadTooLarge {
            bytes: unknown_bytes,
            max: MAX_PRESERVED_UNKNOWN_JSON_BYTES,
        });
    }
    Ok((collections, sanitized_raw))
}

pub fn export_collections_json(raw_collections_json: &Value, collections: &[CollectionModel]) -> String {
    let merged = merge_collections_json(raw_collections_json, collections);
    serde_json::to_string(&merged).unwrap_or_else(|_| "[]".to_owned())
}

/// Exact port of `CollectionJsonPreserver.merge(...)`:
/// merges edited Rust models over the original raw JSON tree, preserving unknown/future fields
/// at collection, folder, `sources`, and `catalogSources` levels losslessly.
pub fn merge_collections_json(
    raw_collections_json: &Value,
    collections: &[CollectionModel],
) -> Value {
    let sanitized = sanitize_json_value(raw_collections_json);
    let bounded_raw = if preserved_unknown_json_bytes(&sanitized, collections)
        > MAX_PRESERVED_UNKNOWN_JSON_BYTES
    {
        Value::Array(Vec::new())
    } else {
        sanitized
    };
    let raw_by_id = object_array_by_key(&bounded_raw, |obj| {
        obj.get("id").and_then(Value::as_str).map(str::to_owned)
    });
    let merged: Vec<Value> = collections
        .iter()
        .map(|collection| merge_collection(raw_by_id.get(&collection.id), collection))
        .collect();
    Value::Array(merged)
}

fn merge_collection(raw: Option<&Map<String, Value>>, collection: &CollectionModel) -> Value {
    let encoded = serde_json::to_value(collection)
        .ok()
        .and_then(|v| match v {
            Value::Object(m) => Some(m),
            _ => None,
        })
        .unwrap_or_default();
    let raw_folders_by_id = raw
        .and_then(|m| m.get("folders"))
        .map(|v| {
            object_array_by_key(v, |obj| {
                obj.get("id").and_then(Value::as_str).map(str::to_owned)
            })
        })
        .unwrap_or_default();
    let merged_folders: Vec<Value> = collection
        .folders
        .iter()
        .map(|folder| merge_folder(raw_folders_by_id.get(&folder.id), folder))
        .collect();

    let mut overrides = Map::new();
    overrides.insert("folders".to_owned(), Value::Array(merged_folders));
    Value::Object(merge_objects(raw, encoded, overrides))
}

fn merge_folder(raw: Option<&Map<String, Value>>, folder: &CollectionFolder) -> Value {
    let encoded = serde_json::to_value(folder)
        .ok()
        .and_then(|v| match v {
            Value::Object(m) => Some(m),
            _ => None,
        })
        .unwrap_or_default();

    let raw_unified_by_key = raw
        .and_then(|m| m.get("sources"))
        .map(|v| object_array_by_key(v, unified_source_key))
        .unwrap_or_default();
    let merged_unified: Vec<Value> = folder
        .resolved_sources()
        .iter()
        .map(|source| merge_unified_source(&raw_unified_by_key, source))
        .collect();

    let raw_legacy_by_key = raw
        .and_then(|m| m.get("catalogSources"))
        .map(|v| object_array_by_key(v, legacy_source_key))
        .unwrap_or_default();
    let merged_legacy: Vec<Value> = folder
        .resolved_catalog_sources()
        .iter()
        .map(|source| merge_legacy_source(&raw_legacy_by_key, source))
        .collect();

    let mut overrides = Map::new();
    overrides.insert("sources".to_owned(), Value::Array(merged_unified));
    overrides.insert("catalogSources".to_owned(), Value::Array(merged_legacy));
    Value::Object(merge_objects(raw, encoded, overrides))
}

fn merge_unified_source(
    raw_by_key: &HashMap<String, Map<String, Value>>,
    source: &CollectionSource,
) -> Value {
    let encoded = serde_json::to_value(source)
        .ok()
        .and_then(|v| match v {
            Value::Object(m) => Some(m),
            _ => None,
        })
        .unwrap_or_default();
    let raw = unified_source_key(&encoded).and_then(|k| raw_by_key.get(&k));
    Value::Object(merge_objects(raw, encoded, Map::new()))
}

fn merge_legacy_source(
    raw_by_key: &HashMap<String, Map<String, Value>>,
    source: &CollectionCatalogSource,
) -> Value {
    let encoded = serde_json::to_value(source)
        .ok()
        .and_then(|v| match v {
            Value::Object(m) => Some(m),
            _ => None,
        })
        .unwrap_or_default();
    let raw = legacy_source_key(&encoded).and_then(|k| raw_by_key.get(&k));
    Value::Object(merge_objects(raw, encoded, Map::new()))
}

fn is_dangerous_json_key(key: &str) -> bool {
    matches!(key, "__proto__" | "constructor" | "prototype")
}

fn sanitize_json_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                if !is_dangerous_json_key(k) {
                    out.insert(k.clone(), sanitize_json_value(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(sanitize_json_value).collect()),
        other => other.clone(),
    }
}

fn serialized_json_bytes(value: &Value) -> usize {
    serde_json::to_vec(value).map(|b| b.len()).unwrap_or(0)
}

fn preserved_unknown_json_bytes(raw_collections_json: &Value, collections: &[CollectionModel]) -> usize {
    let raw_by_id = object_array_by_key(raw_collections_json, |obj| {
        obj.get("id").and_then(Value::as_str).map(str::to_owned)
    });
    let mut total = 0usize;
    for collection in collections {
        let Some(raw_col) = raw_by_id.get(&collection.id) else {
            continue;
        };
        let encoded_col = serde_json::to_value(collection)
            .ok()
            .and_then(|v| match v {
                Value::Object(m) => Some(m),
                _ => None,
            })
            .unwrap_or_default();
        total = total.saturating_add(unknown_object_bytes(raw_col, &encoded_col, &["folders"]));

        let raw_folders = raw_col
            .get("folders")
            .map(|v| {
                object_array_by_key(v, |obj| {
                    obj.get("id").and_then(Value::as_str).map(str::to_owned)
                })
            })
            .unwrap_or_default();
        for folder in &collection.folders {
            let Some(raw_folder) = raw_folders.get(&folder.id) else {
                continue;
            };
            let encoded_folder = serde_json::to_value(folder)
                .ok()
                .and_then(|v| match v {
                    Value::Object(m) => Some(m),
                    _ => None,
                })
                .unwrap_or_default();
            total = total.saturating_add(unknown_object_bytes(
                raw_folder,
                &encoded_folder,
                &["sources", "catalogSources"],
            ));

            if let Some(raw_sources) = raw_folder.get("sources") {
                let raw_src_map = object_array_by_key(raw_sources, unified_source_key);
                for src in folder.resolved_sources() {
                    let encoded_src = serde_json::to_value(&src)
                        .ok()
                        .and_then(|v| match v {
                            Value::Object(m) => Some(m),
                            _ => None,
                        })
                        .unwrap_or_default();
                    if let Some(raw_src) = unified_source_key(&encoded_src).and_then(|k| raw_src_map.get(&k)) {
                        total = total.saturating_add(unknown_object_bytes(raw_src, &encoded_src, &[]));
                    }
                }
            }
            if let Some(raw_legacy) = raw_folder.get("catalogSources") {
                let raw_leg_map = object_array_by_key(raw_legacy, legacy_source_key);
                for src in folder.resolved_catalog_sources() {
                    let encoded_leg = serde_json::to_value(&src)
                        .ok()
                        .and_then(|v| match v {
                            Value::Object(m) => Some(m),
                            _ => None,
                        })
                        .unwrap_or_default();
                    if let Some(raw_leg) = legacy_source_key(&encoded_leg).and_then(|k| raw_leg_map.get(&k)) {
                        total = total.saturating_add(unknown_object_bytes(raw_leg, &encoded_leg, &[]));
                    }
                }
            }
        }
    }
    total
}

fn unknown_object_bytes(
    raw: &Map<String, Value>,
    encoded: &Map<String, Value>,
    skip_keys: &[&str],
) -> usize {
    let mut total = 0usize;
    for (k, v) in raw {
        if skip_keys.contains(&k.as_str()) || encoded.contains_key(k) {
            continue;
        }
        total = total
            .saturating_add(k.len())
            .saturating_add(serialized_json_bytes(v))
            .saturating_add(4);
    }
    total
}

fn merge_objects(
    raw: Option<&Map<String, Value>>,
    encoded: Map<String, Value>,
    mut overrides: Map<String, Value>,
) -> Map<String, Value> {
    let mut out = Map::new();
    if let Some(raw_map) = raw {
        for (k, v) in raw_map {
            if !is_dangerous_json_key(k) {
                out.insert(k.clone(), sanitize_json_value(v));
            }
        }
    }
    for (k, v) in encoded {
        let final_val = overrides.remove(&k).unwrap_or(v);
        out.insert(k, final_val);
    }
    for (k, v) in overrides {
        out.insert(k, v);
    }
    out
}

fn object_array_by_key<F>(value: &Value, key_fn: F) -> HashMap<String, Map<String, Value>>
where
    F: Fn(&Map<String, Value>) -> Option<String>,
{
    let mut out = HashMap::new();
    if let Value::Array(items) = value {
        for item in items {
            if let Value::Object(obj) = item
                && let Some(key) = key_fn(obj)
            {
                out.insert(key, obj.clone());
            }
        }
    }
    out
}

fn legacy_source_key(obj: &Map<String, Value>) -> Option<String> {
    let addon_id = obj.get("addonId")?.as_str()?;
    let content_type = obj.get("type")?.as_str()?;
    let catalog_id = obj.get("catalogId")?.as_str()?;
    Some(format!("{addon_id}|{content_type}|{catalog_id}"))
}

fn unified_source_key(obj: &Map<String, Value>) -> Option<String> {
    let provider = obj
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or("addon");
    if provider.eq_ignore_ascii_case("tmdb") {
        let source_type = obj.get("tmdbSourceType")?.as_str()?;
        let tmdb_id = scalar_to_str(obj.get("tmdbId"));
        let media_type = scalar_to_str(obj.get("mediaType"));
        let sort_by = scalar_to_str(obj.get("sortBy"));
        Some(format!("{provider}|{source_type}|{tmdb_id}|{media_type}|{sort_by}"))
    } else if provider.eq_ignore_ascii_case("trakt") {
        let list_id = scalar_to_str(obj.get("traktListId"));
        if list_id.is_empty() {
            return None;
        }
        let media_type = scalar_to_str(obj.get("mediaType"));
        let sort_by = scalar_to_str(obj.get("sortBy"));
        let sort_how = scalar_to_str(obj.get("sortHow"));
        Some(format!("{provider}|{list_id}|{media_type}|{sort_by}|{sort_how}"))
    } else {
        let addon_id = obj.get("addonId")?.as_str()?;
        let content_type = obj.get("type")?.as_str()?;
        let catalog_id = obj.get("catalogId")?.as_str()?;
        Some(format!("{provider}|{addon_id}|{content_type}|{catalog_id}"))
    }
}

fn scalar_to_str(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn is_blank_opt(val: Option<&str>) -> bool {
    val.is_none_or(|s| s.trim().is_empty())
}

fn validate_optional_http_url(field: &str, raw: Option<&str>) -> Result<(), CollectionImportError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let parsed = Url::parse(trimmed).map_err(|_| CollectionImportError::UnsafeUrl {
        field: field.to_owned(),
        url: trimmed.to_owned(),
    })?;
    match parsed.scheme() {
        "http" | "https" if parsed.host_str().is_some() => Ok(()),
        _ => Err(CollectionImportError::UnsafeUrl {
            field: field.to_owned(),
            url: trimmed.to_owned(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_prototype_pollution_keys_recursively_on_import_and_export() {
        let raw_json = r#"[
            {
                "id": "col-1",
                "title": "Action",
                "__proto__": { "polluted": true },
                "constructor": { "prototype": { "bad": 1 } },
                "prototype": "drop-me",
                "futureMeta": { "ok": true, "__proto__": { "nested": 1 }, "constructor": "x" },
                "folders": [
                    {
                        "id": "fld-1",
                        "title": "Top",
                        "__proto__": { "evil": true },
                        "sources": [
                            {
                                "provider": "tmdb",
                                "tmdbSourceType": "company",
                                "tmdbId": 420,
                                "mediaType": "MOVIE",
                                "prototype": "nope",
                                "futureSrc": { "keep": 42, "constructor": { "bad": true } }
                            }
                        ]
                    }
                ]
            }
        ]"#;
        let (collections, sanitized_raw) = import_collections_json(raw_json).unwrap();
        let exported = export_collections_json(&sanitized_raw, &collections);
        assert!(!exported.contains("\"__proto__\""));
        assert!(!exported.contains("\"constructor\""));
        assert!(!exported.contains("\"prototype\""));
        assert!(exported.contains("\"futureMeta\""));
        assert!(exported.contains("\"futureSrc\""));

        // Direct merge_collections_json caller also strips dangerous keys.
        let un_sanitized: Value = serde_json::from_str(raw_json).unwrap();
        let merged = serde_json::to_string(&merge_collections_json(&un_sanitized, &collections)).unwrap();
        assert!(!merged.contains("\"__proto__\""));
        assert!(!merged.contains("\"constructor\""));
        assert!(!merged.contains("\"prototype\""));
    }

    #[test]
    fn rejects_unknown_preserved_json_exceeding_256_kib() {
        let big = "x".repeat(MAX_PRESERVED_UNKNOWN_JSON_BYTES + 1024);
        let raw_json = serde_json::json!([
            {
                "id": "col-big",
                "title": "Big",
                "extraBlob": big,
                "folders": []
            }
        ])
        .to_string();
        let err = import_collections_json(&raw_json).unwrap_err();
        assert!(matches!(err, CollectionImportError::UnknownPayloadTooLarge { .. }));
    }
}
