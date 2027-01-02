use nuvio_core::AppError;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const ADDON_PLAYER_RESOURCE: &str = "player";
pub const ADDON_LIBRARY_RESOURCE: &str = "library";

const HEX: &[u8; 16] = b"0123456789ABCDEF";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddonManifest {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub logo_url: Option<String>,
    pub background_url: Option<String>,
    pub resources: Vec<AddonResource>,
    pub types: Vec<String>,
    pub id_prefixes: Vec<String>,
    pub catalogs: Vec<AddonCatalog>,
    pub behavior_hints: AddonBehaviorHints,
    pub transport_url: String,
}

impl AddonManifest {
    pub fn supports_resource(&self, name: &str, media_type: &str, id: &str) -> bool {
        self.resources.iter().any(|resource| {
            resource.name == name
                && resource.types.iter().any(|t| t == media_type)
                && (resource.id_prefixes.is_empty()
                    || resource.id_prefixes.iter().any(|p| id.starts_with(p)))
        })
    }

    /// Subtitle matching accepts `"subtitles"` or `"subtitle"` alias, normalizes `"tv"` -> `"series"`,
    /// and permits empty `types` on subtitle resources (matching `AddonSubtitleLoader.kt`).
    pub fn supports_subtitle_resource(&self, media_type: &str, id: &str) -> bool {
        let canonical = canonical_subtitle_type(media_type);
        self.resources.iter().any(|resource| {
            let name_ok = resource.name.eq_ignore_ascii_case("subtitles")
                || resource.name.eq_ignore_ascii_case("subtitle");
            let type_ok = resource.types.is_empty()
                || resource
                    .types
                    .iter()
                    .any(|t| canonical_subtitle_type(t) == canonical);
            let prefix_ok = resource.id_prefixes.is_empty()
                || resource.id_prefixes.iter().any(|p| id.starts_with(p));
            name_ok && type_ok && prefix_ok
        })
    }

    pub fn is_tracking_addon(&self) -> bool {
        self.resources
            .iter()
            .any(|r| r.name == ADDON_PLAYER_RESOURCE || r.name == ADDON_LIBRARY_RESOURCE)
    }

    pub fn configure_url(&self) -> Option<String> {
        if self.behavior_hints.configurable || self.behavior_hints.configuration_required {
            Some(to_configure_url(&self.transport_url))
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddonResource {
    pub name: String,
    pub types: Vec<String>,
    pub id_prefixes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddonCatalog {
    pub catalog_type: String,
    pub id: String,
    pub name: String,
    pub extra: Vec<AddonExtraProperty>,
    pub extra_required: Vec<String>,
    pub show_in_home: Option<bool>,
}

impl AddonCatalog {
    pub fn required_extra_names(&self) -> Vec<String> {
        let mut out = Vec::new();
        for e in &self.extra {
            if e.is_required {
                let t = e.name.trim();
                if !t.is_empty() {
                    out.push(t.to_owned());
                }
            }
        }
        for name in &self.extra_required {
            let t = name.trim();
            if !t.is_empty() {
                out.push(t.to_owned());
            }
        }
        out
    }

    pub fn requires_extra(&self, name: &str) -> bool {
        self.required_extra_names()
            .iter()
            .any(|n| n.eq_ignore_ascii_case(name))
    }

    pub fn is_search_only(&self) -> bool {
        self.requires_extra("search")
    }

    pub fn required_genre_default(&self) -> Option<&str> {
        if !self.requires_extra("genre") {
            return None;
        }
        let candidates = self.extra.iter().filter(|e| {
            e.name.trim().eq_ignore_ascii_case("genre")
                && e.default_value.as_deref().is_some_and(|v| !v.trim().is_empty())
        });
        let mut first_any = None;
        for e in candidates {
            if e.is_required {
                return e.default_value.as_deref().map(str::trim);
            }
            if first_any.is_none() {
                first_any = e.default_value.as_deref().map(str::trim);
            }
        }
        first_any
    }

    pub fn can_be_requested_with(&self, genre: Option<&str>) -> bool {
        let non_blank = genre.is_some_and(|g| !g.trim().is_empty());
        self.required_extra_names()
            .iter()
            .all(|n| n.eq_ignore_ascii_case("genre") && non_blank)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddonExtraProperty {
    pub name: String,
    pub is_required: bool,
    pub options: Vec<String>,
    pub options_limit: Option<i32>,
    pub default_value: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddonBehaviorHints {
    pub configurable: bool,
    pub configuration_required: bool,
    pub adult: bool,
    pub p2p: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagedAddon {
    pub manifest_url: String,
    pub manifest: Option<AddonManifest>,
    pub user_set_name: Option<String>,
    pub enabled: bool,
    pub sort_order: i64,
    pub refreshed_at: Option<i64>,
    pub is_refreshing: bool,
    pub error_message: Option<String>,
}

impl ManagedAddon {
    pub fn is_active(&self) -> bool {
        self.enabled && self.manifest.is_some()
    }

    pub fn display_title(&self) -> &str {
        if let Some(custom) = self.user_set_name.as_deref() {
            let trimmed = custom.trim();
            let manifest_name = self.manifest.as_ref().map(|m| m.name.as_str());
            if !trimmed.is_empty() && manifest_name != Some(trimmed) {
                return trimmed;
            }
        }
        if let Some(m) = &self.manifest {
            return m.name.as_str();
        }
        let base = self.manifest_url.split('?').next().unwrap_or(&self.manifest_url);
        let tail = base.rsplit('/').next().unwrap_or("");
        if tail.is_empty() { "Addon" } else { tail }
    }
}

/// Normalizes `"tv"` -> `"series"` (lowercase) for subtitle resource matching.
pub fn canonical_subtitle_type(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower == "tv" {
        "series".to_owned()
    } else {
        lower
    }
}

/// Parses a Stremio addon manifest JSON string, resolving relative `logo` and `background` URLs
/// against `manifest_url`.
pub fn parse_manifest(manifest_url: &str, payload: &str) -> Result<AddonManifest, AppError> {
    let root: Value = serde_json::from_str(payload)?;
    let obj = root
        .as_object()
        .ok_or_else(|| AppError::InvalidArgument("addon manifest root must be a JSON object".to_owned()))?;

    let default_types = json_string_list(obj.get("types"));
    let default_prefixes = json_string_list(obj.get("idPrefixes"));

    let id = required_non_blank(obj, "id")?;
    let name = required_non_blank(obj, "name")?;
    let version = required_non_blank(obj, "version")?;
    let description = optional_string(obj.get("description")).unwrap_or_default();
    let logo_url = optional_string(obj.get("logo"))
        .filter(|s| !s.trim().is_empty())
        .map(|s| resolve_against_manifest(&s, manifest_url));
    let background_url = optional_string(obj.get("background"))
        .filter(|s| !s.trim().is_empty())
        .map(|s| resolve_against_manifest(&s, manifest_url));

    let resources = parse_resources(obj.get("resources"), &default_types, &default_prefixes)?;
    let catalogs = parse_catalogs(obj.get("catalogs"))?;
    let behavior_hints = parse_behavior_hints(obj.get("behaviorHints"));

    Ok(AddonManifest {
        id,
        name,
        description,
        version,
        logo_url,
        background_url,
        resources,
        types: default_types,
        id_prefixes: default_prefixes,
        catalogs,
        behavior_hints,
        transport_url: manifest_url.to_owned(),
    })
}

fn parse_resources(
    value: Option<&Value>,
    default_types: &[String],
    default_prefixes: &[String],
) -> Result<Vec<AddonResource>, AppError> {
    let Some(arr) = value.and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        match entry {
            Value::String(name) => {
                if !name.trim().is_empty() {
                    out.push(AddonResource {
                        name: name.clone(),
                        types: default_types.to_vec(),
                        id_prefixes: default_prefixes.to_vec(),
                    });
                }
            }
            Value::Object(map) => {
                let name = required_non_blank(map, "name")?;
                let types = json_string_list(map.get("types"));
                let prefixes = json_string_list(map.get("idPrefixes"));
                out.push(AddonResource {
                    name,
                    types: if types.is_empty() {
                        default_types.to_vec()
                    } else {
                        types
                    },
                    id_prefixes: if prefixes.is_empty() {
                        default_prefixes.to_vec()
                    } else {
                        prefixes
                    },
                });
            }
            _ => {}
        }
    }
    Ok(out)
}

fn parse_catalogs(value: Option<&Value>) -> Result<Vec<AddonCatalog>, AppError> {
    let Some(arr) = value.and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let Some(map) = entry.as_object() else {
            continue;
        };
        let catalog_type = required_non_blank(map, "type")?;
        let id = required_non_blank(map, "id")?;
        let name = optional_string(map.get("name"))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| id.clone());
        let show_in_home = map.get("showInHome").and_then(Value::as_bool);
        let extra_required = map
            .get("extraRequired")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let extra = map
            .get("extra")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_object)
                    .filter_map(|e| {
                        let prop_name = optional_string(e.get("name"))
                            .filter(|s| !s.trim().is_empty())?;
                        let default_value = e
                            .get("default")
                            .and_then(primitive_non_bool_string)
                            .map(|s| s.trim().to_owned())
                            .filter(|s| !s.is_empty());
                        let options_limit = e.get("optionsLimit").and_then(|v| match v {
                            Value::Number(n) => n.as_i64().map(|x| x as i32),
                            Value::String(s) => s.parse().ok(),
                            _ => None,
                        });
                        Some(AddonExtraProperty {
                            name: prop_name,
                            is_required: e.get("isRequired").and_then(Value::as_bool).unwrap_or(false),
                            options: json_string_list(e.get("options")),
                            options_limit,
                            default_value,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.push(AddonCatalog {
            catalog_type,
            id,
            name,
            extra,
            extra_required,
            show_in_home,
        });
    }
    Ok(out)
}

fn parse_behavior_hints(value: Option<&Value>) -> AddonBehaviorHints {
    let Some(map) = value.and_then(Value::as_object) else {
        return AddonBehaviorHints::default();
    };
    AddonBehaviorHints {
        configurable: map.get("configurable").and_then(Value::as_bool).unwrap_or(false),
        configuration_required: map
            .get("configurationRequired")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        adult: map.get("adult").and_then(Value::as_bool).unwrap_or(false),
        p2p: map.get("p2p").and_then(Value::as_bool).unwrap_or(false),
    }
}

/// Resolves relative logo/background paths against `manifest_url` matching `AddonManifestParser.kt`.
pub fn resolve_against_manifest(target: &str, manifest_url: &str) -> String {
    if let Some(rest) = strip_prefix_ignore_ascii_case(target, "http://") {
        return format!("http://{rest}");
    }
    if let Some(rest) = strip_prefix_ignore_ascii_case(target, "https://") {
        return format!("https://{rest}");
    }
    if let Some(rest) = strip_prefix_ignore_ascii_case(target, "data:") {
        return format!("data:{rest}");
    }
    if target.starts_with("//") {
        return format!("https:{target}");
    }
    let without_query = manifest_url.split('?').next().unwrap_or(manifest_url);
    let manifest_base = without_query
        .rsplit_once('/')
        .map(|(dir, _)| dir)
        .unwrap_or("");
    if target.starts_with('/') {
        let scheme_and_host = if let Some((scheme, rest)) = manifest_base.split_once("://") {
            let host = rest.split('/').next().unwrap_or(rest);
            format!("{scheme}://{host}")
        } else {
            manifest_base.to_owned()
        };
        format!("{scheme_and_host}{target}")
    } else {
        format!("{manifest_base}/{target}")
    }
}

/// Normalizes user-supplied manifest URLs:
/// - `stremio://` -> `https://`
/// - scheme-less -> `https://`
/// - strips `#fragment`
/// - trims trailing `/` and appends `/manifest.json` if absent
/// - preserves `?query` after `/manifest.json`
/// - percent-encodes unsafe HTTP characters
pub fn normalize_manifest_url(raw_url: &str) -> Result<String, AppError> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return Err(AppError::InvalidArgument("addon manifest URL must not be empty".to_owned()));
    }
    let with_scheme = if let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, "http://") {
        format!("http://{rest}")
    } else if let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, "https://") {
        format!("https://{rest}")
    } else if let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, "stremio://") {
        format!("https://{rest}")
    } else {
        format!("https://{trimmed}")
    };
    let without_fragment = with_scheme.split('#').next().unwrap_or(&with_scheme);
    ensure_manifest_suffix(without_fragment)
}

pub fn ensure_manifest_suffix(url: &str) -> Result<String, AppError> {
    let (path_raw, query) = match url.split_once('?') {
        Some((p, q)) => (p, q),
        None => (url, ""),
    };
    let path = path_raw.trim_end_matches('/');
    let with_suffix = if path.ends_with("/manifest.json") {
        path.to_owned()
    } else {
        format!("{path}/manifest.json")
    };
    let combined = if query.is_empty() {
        with_suffix
    } else {
        format!("{with_suffix}?{query}")
    };
    Ok(encode_unsafe_http_url_chars(&combined))
}

/// Strips `?query` and `/manifest.json` suffix, appends `/configure` for external configuration UI.
pub fn to_configure_url(manifest_url: &str) -> String {
    let base = manifest_url
        .split('?')
        .next()
        .unwrap_or(manifest_url)
        .trim_end_matches('/');
    if let Some(prefix) = base.strip_suffix("/manifest.json") {
        format!("{prefix}/configure")
    } else {
        format!("{base}/configure")
    }
}

pub fn addon_transport_base_url(manifest_url: &str) -> String {
    let before_query = manifest_url.split('?').next().unwrap_or(manifest_url);
    let stripped = before_query.strip_suffix("/manifest.json").unwrap_or(before_query);
    encode_unsafe_http_url_chars(stripped)
}

/// Builds a Stremio resource URL with strict RFC-3986 path-segment encoding on `id`
/// and verbatim `?query` forwarding from `manifest_url`.
pub fn build_addon_resource_url(
    manifest_url: &str,
    resource: &str,
    media_type: &str,
    id: &str,
    extra_path_segment: Option<&str>,
) -> String {
    let encoded_type = encode_addon_path_segment(media_type);
    let encoded_id = encode_addon_path_segment(id);
    let base = addon_transport_base_url(manifest_url);
    let query = match manifest_url.split_once('?') {
        Some((_, q)) if !q.trim().is_empty() => format!("?{q}"),
        _ => String::new(),
    };
    let path = match extra_path_segment {
        Some(extra) if !extra.is_empty() => {
            format!("{base}/{resource}/{encoded_type}/{encoded_id}/{extra}.json")
        }
        _ => format!("{base}/{resource}/{encoded_type}/{encoded_id}.json"),
    };
    encode_unsafe_http_url_chars(&format!("{path}{query}"))
}

/// Strict RFC-3986 unreserved encoding (`A-Za-z0-9-._~`, everything else `%XX` uppercase UTF-8).
pub fn encode_addon_path_segment(input: &str) -> String {
    const UNRESERVED: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'~');
    percent_encoding::utf8_percent_encode(input, UNRESERVED).to_string()
}

/// Percent-encodes unsafe HTTP URL chars matching `AddonTransportUrls.kt:53-81`.
pub fn encode_unsafe_http_url_chars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            ' ' => out.push_str("%20"),
            '"' => out.push_str("%22"),
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            '\\' => out.push_str("%5C"),
            '^' => out.push_str("%5E"),
            '`' => out.push_str("%60"),
            '{' => out.push_str("%7B"),
            '|' => out.push_str("%7C"),
            '}' => out.push_str("%7D"),
            c if (c as u32) <= 0x1F || (c as u32) == 0x7F => {
                let mut buf = [0u8; 4];
                for byte in c.encode_utf8(&mut buf).as_bytes() {
                    out.push('%');
                    out.push(HEX[(byte >> 4) as usize] as char);
                    out.push(HEX[(byte & 0x0F) as usize] as char);
                }
            }
            other => out.push(other),
        }
    }
    out
}

fn required_non_blank(map: &serde_json::Map<String, Value>, key: &str) -> Result<String, AppError> {
    optional_string(map.get(key))
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| AppError::InvalidArgument(format!("addon manifest missing required field: {key}")))
}

fn optional_string(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn primitive_non_bool_string(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn strip_prefix_ignore_ascii_case<'a>(input: &'a str, prefix: &str) -> Option<&'a str> {
    let bytes = input.as_bytes().get(..prefix.len())?;
    if bytes.eq_ignore_ascii_case(prefix.as_bytes()) {
        input.get(prefix.len()..)
    } else {
        None
    }
}

fn json_string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| optional_string(Some(v)))
                .filter(|s| !s.trim().is_empty())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_urls_canonicalize_uppercase_schemes_safely() {
        assert_eq!(
            resolve_against_manifest("HTTP://cdn.example/logo.png", "https://a.example/manifest.json"),
            "http://cdn.example/logo.png"
        );
        assert_eq!(
            resolve_against_manifest("HTTPS://cdn.example/bg.png", "https://a.example/manifest.json"),
            "https://cdn.example/bg.png"
        );
        assert_eq!(
            resolve_against_manifest("DATA:image/png;base64,AAAA", "https://a.example/manifest.json"),
            "data:image/png;base64,AAAA"
        );
        assert_eq!(
            normalize_manifest_url("HTTP://addon.example").unwrap(),
            "http://addon.example/manifest.json"
        );
        assert_eq!(
            normalize_manifest_url("HTTPS://addon.example/").unwrap(),
            "https://addon.example/manifest.json"
        );
        assert_eq!(
            normalize_manifest_url("STREMIO://addon.example/path").unwrap(),
            "https://addon.example/path/manifest.json"
        );
        // UTF-8 prefix must never panic during ASCII scheme check.
        assert_eq!(
            normalize_manifest_url("日本語.example").unwrap(),
            "https://日本語.example/manifest.json"
        );
    }
}
