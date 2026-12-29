use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AppDeepLink {
    AddonInstall { manifest_url: String },
    Party { code: String },
    Meta { media_type: String, id: String },
    Downloads,
}

/// Returns `true` for schemes accepted on desktop (`nuvio://`, `nuvioair://`, `stremio://`, case-insensitive).
pub fn is_desktop_app_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("nuvio://")
        || lower.starts_with("nuvioair://")
        || lower.starts_with("stremio://")
}

/// Parses `nuvio://`, `nuvioair://`, `stremio://`, and `https://nuvio.tv/party/<code>` deep links (`a1` §2.7).
pub fn parse_app_deep_link(raw: &str) -> Option<AppDeepLink> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    let scheme = parsed.scheme().to_ascii_lowercase();

    match scheme.as_str() {
        "stremio" => addon_install_from_custom_scheme(&parsed),
        "https" => parse_https_party(&parsed),
        "nuvio" | "nuvioair" => parse_nuvio_scheme(&parsed),
        _ => None,
    }
}

fn sanitize_party_code_param(raw: &str) -> Option<String> {
    let base = raw.split(['?', '#']).next().unwrap_or(raw);
    let compact: String = base
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-' && *c != '_')
        .collect();
    if compact.is_empty()
        || compact.len() > 32
        || compact.chars().any(char::is_control)
        || !compact.chars().all(|c| c.is_ascii_alphanumeric())
    {
        return None;
    }
    Some(compact.to_ascii_uppercase())
}

fn parse_https_party(url: &Url) -> Option<AppDeepLink> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host != "nuvio.tv" && host != "www.nuvio.tv" {
        return None;
    }
    let segs = path_segments(url);
    if segs.len() >= 2 && segs[0].eq_ignore_ascii_case("party") {
        let code = sanitize_party_code_param(&decode_segment(segs[1]))?;
        return Some(AppDeepLink::Party { code });
    }
    None
}

fn parse_nuvio_scheme(url: &Url) -> Option<AppDeepLink> {
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    let segs = path_segments(url);

    // Handle `nuvio:///route/...` by promoting the first path segment when host is empty.
    let (route, rest): (String, &[&str]) = if host.is_empty() {
        let first = segs.first()?;
        (decode_segment(first).to_ascii_lowercase(), &segs[1..])
    } else {
        (host, &segs[..])
    };

    match route.as_str() {
        "auth" => None,
        "downloads" => Some(AppDeepLink::Downloads),
        "party" => {
            let raw_code = rest
                .first()
                .map(|s| decode_segment(s))
                .filter(|s| !s.is_empty())
                .or_else(|| query_param(url, &["code"]))?;
            let code = sanitize_party_code_param(&raw_code)?;
            Some(AppDeepLink::Party { code })
        }
        "meta" => parse_meta_route(url, rest),
        "detail" | "details" | "open" | "watch" => parse_meta_route(url, rest),
        "movie" | "movies" => parse_typed_meta("movie", url, rest),
        "series" | "show" | "shows" | "tv" => parse_typed_meta("series", url, rest),
        "imdb" => parse_external_id_meta(url, rest, false),
        "tmdb" => parse_external_id_meta(url, rest, true),
        _ => addon_install_from_custom_scheme(url),
    }
}

fn parse_meta_route(url: &Url, rest: &[&str]) -> Option<AppDeepLink> {
    if rest.len() >= 2 {
        let media_type = normalize_media_type(&decode_segment(rest[0]))?;
        let id = normalize_meta_id(&decode_segment(rest[1]), false)?;
        return Some(AppDeepLink::Meta { media_type, id });
    }
    let raw_type = query_param(url, &["type", "mediatype", "media_type"])?;
    let media_type = normalize_media_type(&raw_type)?;
    let id = extract_query_meta_id(url)?;
    Some(AppDeepLink::Meta { media_type, id })
}

fn parse_typed_meta(media_type: &str, url: &Url, rest: &[&str]) -> Option<AppDeepLink> {
    let id = rest
        .first()
        .and_then(|s| normalize_meta_id(&decode_segment(s), false))
        .or_else(|| extract_query_meta_id(url))?;
    Some(AppDeepLink::Meta {
        media_type: media_type.to_owned(),
        id,
    })
}

fn parse_external_id_meta(url: &Url, rest: &[&str], is_tmdb: bool) -> Option<AppDeepLink> {
    let (media_type, raw_id) = if rest.len() >= 2 {
        if let Some(norm) = normalize_media_type(&decode_segment(rest[0])) {
            (norm, decode_segment(rest[1]))
        } else {
            return None;
        }
    } else if let Some(first) = rest.first() {
        let mtype = query_param(url, &["type", "mediatype", "media_type"])
            .and_then(|t| normalize_media_type(&t))
            .unwrap_or_else(|| "movie".to_owned());
        (mtype, decode_segment(first))
    } else {
        return None;
    };

    let id = normalize_meta_id(&raw_id, is_tmdb)?;
    Some(AppDeepLink::Meta { media_type, id })
}

fn extract_query_meta_id(url: &Url) -> Option<String> {
    if let Some(id) = query_param(url, &["id"]) {
        return normalize_meta_id(&id, false);
    }
    if let Some(imdb) = query_param(url, &["imdb", "imdbid", "imdb_id"]) {
        return normalize_meta_id(&imdb, false);
    }
    if let Some(tmdb) = query_param(url, &["tmdb", "tmdbid", "tmdb_id"]) {
        return normalize_meta_id(&tmdb, true);
    }
    None
}

fn normalize_media_type(raw: &str) -> Option<String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "movie" | "movies" => Some("movie".to_owned()),
        "series" | "show" | "shows" | "tv" => Some("series".to_owned()),
        _ => None,
    }
}

fn normalize_meta_id(raw: &str, force_tmdb: bool) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if force_tmdb {
        let stripped = trimmed
            .get(5..)
            .filter(|_| lower.starts_with("tmdb:"))
            .unwrap_or(trimmed);
        if stripped.is_empty() {
            return None;
        }
        return Some(format!("tmdb:{stripped}"));
    }
    if lower.starts_with("imdb:") {
        let stripped = trimmed[5..].trim();
        if stripped.is_empty() {
            return None;
        }
        return Some(stripped.to_owned());
    }
    Some(trimmed.to_owned())
}

fn addon_install_from_custom_scheme(url: &Url) -> Option<AppDeepLink> {
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let host = url.host_str()?;
    if !is_addon_host(host) {
        return None;
    }
    let mut manifest_url = format!("https://{host}");
    if let Some(port) = url.port() {
        manifest_url.push(':');
        manifest_url.push_str(&port.to_string());
    }
    manifest_url.push_str(url.path());
    if let Some(query) = url.query() {
        manifest_url.push('?');
        manifest_url.push_str(query);
    }
    if let Some(frag) = url.fragment() {
        manifest_url.push('#');
        manifest_url.push_str(frag);
    }
    Some(AppDeepLink::AddonInstall { manifest_url })
}

fn is_addon_host(host: &str) -> bool {
    let h = host.trim().to_ascii_lowercase();
    !h.is_empty() && (h == "localhost" || h.contains('.') || h.bytes().any(|b| b.is_ascii_digit()))
}

fn path_segments(url: &Url) -> Vec<&str> {
    url.path_segments()
        .map(|it| it.filter(|s| !s.is_empty()).collect())
        .unwrap_or_default()
}

fn query_param(url: &Url, names: &[&str]) -> Option<String> {
    for (k, v) in url.query_pairs() {
        let kl = k.to_ascii_lowercase();
        if names.iter().any(|n| kl == *n) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn decode_segment(seg: &str) -> String {
    let bytes = seg.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).trim().to_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_deep_link_variants() {
        assert!(is_desktop_app_url("NUVIO://downloads"));
        assert!(is_desktop_app_url("nuvioair://party/4GUP4J"));
        assert!(is_desktop_app_url("stremio://v3-cinemeta.strem.io/manifest.json"));
        assert!(!is_desktop_app_url("https://nuvio.tv/party/ABCD"));
        assert_eq!(
            parse_app_deep_link("nuvioair://party/4gu-p4j"),
            Some(AppDeepLink::Party {
                code: "4GUP4J".to_owned(),
            })
        );
        assert_eq!(
            parse_app_deep_link("nuvioair://meta/movie/tt0133093"),
            Some(AppDeepLink::Meta {
                media_type: "movie".to_owned(),
                id: "tt0133093".to_owned(),
            })
        );
        assert_eq!(
            parse_app_deep_link("nuvioair://downloads"),
            Some(AppDeepLink::Downloads)
        );
        assert_eq!(parse_app_deep_link("nuvio://party/bad!code"), None);

        assert_eq!(
            parse_app_deep_link("stremio://v3-cinemeta.strem.io/manifest.json?foo=1"),
            Some(AppDeepLink::AddonInstall {
                manifest_url: "https://v3-cinemeta.strem.io/manifest.json?foo=1".to_owned(),
            })
        );
        assert_eq!(
            parse_app_deep_link("nuvio://127.0.0.1:7000/manifest.json"),
            Some(AppDeepLink::AddonInstall {
                manifest_url: "https://127.0.0.1:7000/manifest.json".to_owned(),
            })
        );
        assert_eq!(
            parse_app_deep_link("nuvio://localhost:8080/manifest.json"),
            Some(AppDeepLink::AddonInstall {
                manifest_url: "https://localhost:8080/manifest.json".to_owned(),
            })
        );
        assert_eq!(
            parse_app_deep_link("https://nuvio.tv/party/XYZ123"),
            Some(AppDeepLink::Party {
                code: "XYZ123".to_owned(),
            })
        );
        assert_eq!(
            parse_app_deep_link("nuvio://party/JOIN99"),
            Some(AppDeepLink::Party {
                code: "JOIN99".to_owned(),
            })
        );
        assert_eq!(
            parse_app_deep_link("nuvio://party?code=QRY42"),
            Some(AppDeepLink::Party {
                code: "QRY42".to_owned(),
            })
        );
        assert_eq!(
            parse_app_deep_link("nuvio://downloads"),
            Some(AppDeepLink::Downloads)
        );
        assert_eq!(
            parse_app_deep_link("nuvio://auth/callback?token=abc"),
            None
        );
        assert_eq!(
            parse_app_deep_link("nuvio://meta?mediaType=movies&imdb_id=imdb:tt1234567"),
            Some(AppDeepLink::Meta {
                media_type: "movie".to_owned(),
                id: "tt1234567".to_owned(),
            })
        );
        assert_eq!(
            parse_app_deep_link("nuvio://meta?media_type=tv&tmdbId=550"),
            Some(AppDeepLink::Meta {
                media_type: "series".to_owned(),
                id: "tmdb:550".to_owned(),
            })
        );
        assert_eq!(
            parse_app_deep_link("nuvio://meta/series/tmdb%3A1399"),
            Some(AppDeepLink::Meta {
                media_type: "series".to_owned(),
                id: "tmdb:1399".to_owned(),
            })
        );
        assert_eq!(
            parse_app_deep_link("nuvio://details/movie/tt0133093"),
            Some(AppDeepLink::Meta {
                media_type: "movie".to_owned(),
                id: "tt0133093".to_owned(),
            })
        );
        assert_eq!(
            parse_app_deep_link("nuvio://watch/shows/tt0944947"),
            Some(AppDeepLink::Meta {
                media_type: "series".to_owned(),
                id: "tt0944947".to_owned(),
            })
        );
        assert_eq!(
            parse_app_deep_link("nuvio://movies/tt0111161"),
            Some(AppDeepLink::Meta {
                media_type: "movie".to_owned(),
                id: "tt0111161".to_owned(),
            })
        );
        assert_eq!(
            parse_app_deep_link("nuvio://show/tt0903747"),
            Some(AppDeepLink::Meta {
                media_type: "series".to_owned(),
                id: "tt0903747".to_owned(),
            })
        );
        assert_eq!(
            parse_app_deep_link("nuvio://imdb/imdb:tt0068646"),
            Some(AppDeepLink::Meta {
                media_type: "movie".to_owned(),
                id: "tt0068646".to_owned(),
            })
        );
        assert_eq!(
            parse_app_deep_link("nuvio://tmdb/series/1396"),
            Some(AppDeepLink::Meta {
                media_type: "series".to_owned(),
                id: "tmdb:1396".to_owned(),
            })
        );
        assert_eq!(parse_app_deep_link("nuvio://unknown-route/foo"), None);
        assert_eq!(
            parse_app_deep_link("stremio://user:pass@evil.example.com/manifest.json"),
            None
        );
        assert_eq!(parse_app_deep_link("https://example.com/party/123"), None);
    }
}
