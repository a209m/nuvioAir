use std::path::PathBuf;
use std::sync::Arc;

use nuvio_app::facade::{RemoteImageError, parse_remote_image_fetch_uri};
use nuvio_app::{AppFacade, AssetError, parse_asset_uri, parse_sub_uri, resolve_sub_file_path};
use nuvio_os::sniff_safe_image_mime;
use tauri::http::{Response, StatusCode, Uri};
use tauri::UriSchemeResponder;

const ALLOWED_HOSTS: &[&str] = &[
    "",
    "localhost",
    "nuvio-img.localhost",
    "nuvio-palette.localhost",
];

const TRUSTED_ORIGINS: &[&str] = &[
    "http://tauri.localhost",
    "https://tauri.localhost",
    "tauri://localhost",
    "http://localhost:5173",
    "http://127.0.0.1:5173",
];

fn default_origin() -> &'static str {
    if cfg!(target_os = "windows") {
        "http://tauri.localhost"
    } else {
        "tauri://localhost"
    }
}

/// Matches request `Origin` strictly against trusted app origins (never `*` or reflected input).
pub fn resolve_allowed_origin(request: &tauri::http::Request<Vec<u8>>) -> &'static str {
    let Some(origin) = request.headers().get("origin").and_then(|v| v.to_str().ok()) else {
        return default_origin();
    };
    let normalized = origin.trim().trim_end_matches('/').to_ascii_lowercase();
    TRUSTED_ORIGINS
        .iter()
        .copied()
        .find(|&allowed| allowed == normalized)
        .unwrap_or_else(default_origin)
}

/// Strictly validates protocol keys as 64-char lowercase hex SHA-256 (`^[0-9a-f]{64}$`).
/// Rejects path traversal (`..`), slashes, backslashes, drive prefixes, and arbitrary URLs.
pub fn extract_protocol_key(uri: &Uri) -> Option<String> {
    let host = uri.host().unwrap_or_default().to_ascii_lowercase();
    if !ALLOWED_HOSTS.contains(&host.as_str()) {
        return None;
    }
    let path = uri.path();
    let key = path.strip_prefix('/')?;
    if is_valid_sha256_hex(key) {
        Some(key.to_owned())
    } else {
        None
    }
}

pub fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn plain_response(
    status: StatusCode,
    body: &'static str,
    allow_origin: &'static str,
) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header("Content-Type", "text/plain; charset=utf-8")
        .header("X-Content-Type-Options", "nosniff")
        .header("Access-Control-Allow-Origin", allow_origin)
        .header("Vary", "Origin")
        .body(body.as_bytes().to_vec())
        .expect("build error response")
}

fn asset_error_response(
    status: StatusCode,
    body: &'static str,
    allow_origin: &'static str,
) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header("Content-Type", "text/plain; charset=utf-8")
        .header("X-Content-Type-Options", "nosniff")
        .header("Content-Security-Policy", "default-src 'none'; sandbox")
        .header("Access-Control-Allow-Origin", allow_origin)
        .header("Vary", "Origin")
        .body(body.as_bytes().to_vec())
        .expect("build asset error response")
}

pub fn handle_img_request(
    images_dir: PathBuf,
    facade: Arc<AppFacade>,
    request: tauri::http::Request<Vec<u8>>,
    responder: UriSchemeResponder,
) {
    let allow_origin = resolve_allowed_origin(&request);
    if let Some(key) = extract_protocol_key(request.uri()) {
        tauri::async_runtime::spawn_blocking(move || {
            let file_path = images_dir.join(&key);
            let bytes = match std::fs::read(&file_path) {
                Ok(b) => b,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    responder.respond(asset_error_response(
                        StatusCode::NOT_FOUND,
                        "image not found",
                        allow_origin,
                    ));
                    return;
                }
                Err(_) => {
                    responder.respond(asset_error_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "failed to read image cache",
                        allow_origin,
                    ));
                    return;
                }
            };

            let mime = match sniff_safe_image_mime(&bytes) {
                Ok(m) => m,
                Err(_) => {
                    responder.respond(asset_error_response(
                        StatusCode::UNSUPPORTED_MEDIA_TYPE,
                        "unsupported or unsafe image format",
                        allow_origin,
                    ));
                    return;
                }
            };

            let resp = Response::builder()
                .status(StatusCode::OK)
                .header("Content-Type", mime)
                .header("X-Content-Type-Options", "nosniff")
                .header("Content-Security-Policy", "default-src 'none'; sandbox")
                .header("Access-Control-Allow-Origin", allow_origin)
                .header("Vary", "Origin")
                .header("Cache-Control", "public, max-age=31536000, immutable")
                .body(bytes)
                .expect("build image response");
            responder.respond(resp);
        });
        return;
    }

    if request.uri().path() == "/fetch" {
        let raw_uri = request.uri().to_string();
        let req = match parse_remote_image_fetch_uri(&raw_uri) {
            Ok(parsed) => parsed,
            Err(_) => {
                responder.respond(asset_error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid or disallowed image URL",
                    allow_origin,
                ));
                return;
            }
        };

        tauri::async_runtime::spawn(async move {
            match facade.fetch_remote_image(&req.url, req.width, req.blur).await {
                Ok((bytes, mime)) => {
                    let resp = Response::builder()
                        .status(StatusCode::OK)
                        .header("Content-Type", mime)
                        .header("X-Content-Type-Options", "nosniff")
                        .header("Content-Security-Policy", "default-src 'none'; sandbox")
                        .header("Access-Control-Allow-Origin", allow_origin)
                        .header("Vary", "Origin")
                        .header("Cache-Control", "public, max-age=31536000, immutable")
                        .body(bytes)
                        .expect("build remote image response");
                    responder.respond(resp);
                }
                Err(RemoteImageError::BadRequest(_)) => {
                    responder.respond(asset_error_response(
                        StatusCode::BAD_REQUEST,
                        "invalid or disallowed image URL",
                        allow_origin,
                    ));
                }
                Err(RemoteImageError::UnsupportedMedia) => {
                    responder.respond(asset_error_response(
                        StatusCode::UNSUPPORTED_MEDIA_TYPE,
                        "unsupported or unsafe image format",
                        allow_origin,
                    ));
                }
                Err(RemoteImageError::Upstream(_) | RemoteImageError::Io(_)) => {
                    responder.respond(asset_error_response(
                        StatusCode::BAD_GATEWAY,
                        "failed to fetch remote image",
                        allow_origin,
                    ));
                }
            }
        });
        return;
    }

    responder.respond(asset_error_response(
        StatusCode::BAD_REQUEST,
        "invalid image cache key",
        allow_origin,
    ));
}

pub fn handle_palette_request(
    images_dir: PathBuf,
    facade: Arc<AppFacade>,
    request: tauri::http::Request<Vec<u8>>,
    responder: UriSchemeResponder,
) {
    let allow_origin = resolve_allowed_origin(&request);
    let Some(key) = extract_protocol_key(request.uri()) else {
        responder.respond(plain_response(
            StatusCode::BAD_REQUEST,
            "invalid palette cache key",
            allow_origin,
        ));
        return;
    };

    tauri::async_runtime::spawn_blocking(move || {
        let file_path = images_dir.join(&key);
        if !file_path.is_file() {
            responder.respond(plain_response(
                StatusCode::NOT_FOUND,
                "image not found",
                allow_origin,
            ));
            return;
        }

        let rgb = if let Some(cached) = facade.palette_cache().get(&key) {
            cached
        } else {
            let bytes = match std::fs::read(&file_path) {
                Ok(b) => b,
                Err(_) => {
                    responder.respond(plain_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "failed to read image cache",
                        allow_origin,
                    ));
                    return;
                }
            };
            match facade.palette_cache().get_or_extract(&key, &bytes) {
                Ok(hex) => hex,
                Err(_) => {
                    responder.respond(plain_response(
                        StatusCode::UNSUPPORTED_MEDIA_TYPE,
                        "unsupported or unsafe image format",
                        allow_origin,
                    ));
                    return;
                }
            }
        };

        let body = serde_json::json!({ "rgb": rgb }).to_string().into_bytes();
        let resp = Response::builder()
            .status(StatusCode::OK)
            .header("Content-Type", "application/json")
            .header("X-Content-Type-Options", "nosniff")
            .header("Access-Control-Allow-Origin", allow_origin)
            .header("Vary", "Origin")
            .body(body)
            .expect("build palette response");
        responder.respond(resp);
    });
}

pub fn handle_asset_request(
    facade: Arc<AppFacade>,
    request: tauri::http::Request<Vec<u8>>,
    responder: UriSchemeResponder,
) {
    let allow_origin = resolve_allowed_origin(&request);
    let raw_uri = request.uri().to_string();
    let Some(target) = parse_asset_uri(&raw_uri) else {
        responder.respond(asset_error_response(
            StatusCode::BAD_REQUEST,
            "invalid asset URI or disallowed bucket",
            allow_origin,
        ));
        return;
    };

    let cache_control = if target.is_member_bucket() {
        "private, no-store"
    } else {
        "public, max-age=86400"
    };

    tauri::async_runtime::spawn(async move {
        match facade.fetch_storage_asset(&target).await {
            Ok((bytes, mime)) => {
                let resp = Response::builder()
                    .status(StatusCode::OK)
                    .header("Content-Type", mime)
                    .header("X-Content-Type-Options", "nosniff")
                    .header("Content-Security-Policy", "default-src 'none'; sandbox")
                    .header("Access-Control-Allow-Origin", allow_origin)
                    .header("Vary", "Origin")
                    .header("Cache-Control", cache_control)
                    .body(bytes)
                    .expect("build asset response");
                responder.respond(resp);
            }
            Err(AssetError::NotFound) => {
                responder.respond(asset_error_response(
                    StatusCode::NOT_FOUND,
                    "asset not found",
                    allow_origin,
                ));
            }
            Err(AssetError::Unauthorized) => {
                responder.respond(asset_error_response(
                    StatusCode::UNAUTHORIZED,
                    "asset access unauthorized",
                    allow_origin,
                ));
            }
            Err(AssetError::UnsafeMedia) => {
                responder.respond(asset_error_response(
                    StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    "unsupported or unsafe asset format",
                    allow_origin,
                ));
            }
            Err(AssetError::Io(_) | AssetError::Upstream(_)) => {
                responder.respond(asset_error_response(
                    StatusCode::BAD_GATEWAY,
                    "failed to fetch asset",
                    allow_origin,
                ));
            }
        }
    });
}

const ALLOWED_SUB_RESPONSE_MIMES: &[&str] = &[
    "text/vtt; charset=utf-8",
    "text/plain; charset=utf-8",
    "font/ttf",
    "font/otf",
    "font/woff2",
    "application/json; charset=utf-8",
];

pub fn handle_sub_request(
    facade: Arc<AppFacade>,
    request: tauri::http::Request<Vec<u8>>,
    responder: UriSchemeResponder,
) {
    let allow_origin = resolve_allowed_origin(&request);
    let raw_uri = request.uri().to_string();
    let Some((target, mime)) = parse_sub_uri(&raw_uri) else {
        responder.respond(asset_error_response(
            StatusCode::BAD_REQUEST,
            "invalid or disallowed subtitle/font URI",
            allow_origin,
        ));
        return;
    };
    if !ALLOWED_SUB_RESPONSE_MIMES.contains(&mime) {
        responder.respond(asset_error_response(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "disallowed subtitle or font MIME type",
            allow_origin,
        ));
        return;
    }

    let fonts_dir = facade.subtitle_fonts_dir();
    let downloads_dir = facade.downloads_dir();
    tauri::async_runtime::spawn_blocking(move || {
        let path = match resolve_sub_file_path(&fonts_dir, &downloads_dir, &target) {
            Ok(p) => p,
            Err(nuvio_core::AppError::NotFound(_)) => {
                responder.respond(asset_error_response(
                    StatusCode::NOT_FOUND,
                    "subtitle or font resource not found",
                    allow_origin,
                ));
                return;
            }
            Err(_) => {
                responder.respond(asset_error_response(
                    StatusCode::FORBIDDEN,
                    "forbidden subtitle or font path",
                    allow_origin,
                ));
                return;
            }
        };

        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                responder.respond(asset_error_response(
                    StatusCode::NOT_FOUND,
                    "subtitle or font resource not found",
                    allow_origin,
                ));
                return;
            }
            Err(_) => {
                responder.respond(asset_error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "failed to read subtitle or font resource",
                    allow_origin,
                ));
                return;
            }
        };

        let resp = Response::builder()
            .status(StatusCode::OK)
            .header("Content-Type", mime)
            .header("X-Content-Type-Options", "nosniff")
            .header("Content-Security-Policy", "default-src 'none'; sandbox")
            .header("Access-Control-Allow-Origin", allow_origin)
            .header("Vary", "Origin")
            .header("Cache-Control", "private, max-age=3600")
            .body(bytes)
            .expect("build sub response");
        responder.respond(resp);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_strict_lowercase_sha256_keys_only() {
        let valid = "a".repeat(64);
        assert!(extract_protocol_key(&format!("nuvio-img://localhost/{valid}").parse().unwrap()).is_some());
        assert!(extract_protocol_key(&format!("http://nuvio-img.localhost/{valid}").parse().unwrap()).is_some());

        // Reject uppercase, wrong length, traversal, backslashes, drive prefixes, nested paths, external hosts.
        assert!(extract_protocol_key(&format!("nuvio-img://localhost/{}", "A".repeat(64)).parse().unwrap()).is_none());
        assert!(extract_protocol_key(&"nuvio-img://localhost/abcd".parse().unwrap()).is_none());
        assert!(extract_protocol_key(&"nuvio-img://localhost/../../etc/passwd".parse().unwrap()).is_none());
        assert!(extract_protocol_key(&format!("nuvio-img://localhost/{valid}/extra").parse().unwrap()).is_none());
        assert!(extract_protocol_key(&"nuvio-img://localhost/C:/Windows/win.ini".parse().unwrap()).is_none());
        assert!(extract_protocol_key(&format!("nuvio-img://evil.example/{valid}").parse().unwrap()).is_none());
        assert!(extract_protocol_key(&"nuvio-img://localhost/..%2fsecret".parse().unwrap()).is_none());
    }

    #[test]
    fn cors_origin_allowlist_never_returns_wildcard_or_untrusted_origin() {
        let make_req = |origin: Option<&str>| {
            let mut b = tauri::http::Request::builder().uri("nuvio-img://localhost/test");
            if let Some(o) = origin {
                b = b.header("origin", o);
            }
            b.body(Vec::new()).unwrap()
        };
        assert_eq!(resolve_allowed_origin(&make_req(Some("http://localhost:5173"))), "http://localhost:5173");
        assert_eq!(resolve_allowed_origin(&make_req(Some("https://tauri.localhost/"))), "https://tauri.localhost");
        let untrusted = resolve_allowed_origin(&make_req(Some("https://evil.example")));
        assert_ne!(untrusted, "*");
        assert_ne!(untrusted, "https://evil.example");
        assert_eq!(untrusted, default_origin());
        assert_eq!(resolve_allowed_origin(&make_req(None)), default_origin());
    }

    #[test]
    fn nuvio_asset_protocol_blocks_traversal_and_unknown_buckets() {
        assert!(parse_asset_uri("nuvio-asset://localhost/avatars/cat/1.png").is_some());
        assert!(parse_asset_uri("http://nuvio-asset.localhost/membership-profile-avatars/a.png").is_some());
        assert!(parse_asset_uri("nuvio-asset://localhost/membership-profile-backgrounds/bg.webp").is_some());

        for rejected in [
            "nuvio-asset://evil.example/avatars/1.png",
            "nuvio-asset://localhost/secrets/1.png",
            "nuvio-asset://localhost/avatars/../../etc/passwd",
            "nuvio-asset://localhost/avatars/%2e%2e/secret.png",
            "nuvio-asset://localhost/avatars/%2E%2E/secret.png",
            "nuvio-asset://localhost/avatars/a%2fb.png",
            "nuvio-asset://localhost/avatars/a%2Fb.png",
            "nuvio-asset://localhost/avatars/a\\b.png",
            "nuvio-asset://localhost/avatars/a.png?sig=1",
            "nuvio-asset://localhost/avatars/a.png#x",
            "nuvio-asset://localhost/avatars//a.png",
            "nuvio-asset://localhost/avatars/a.png/",
            "nuvio-asset://localhost//avatars/a.png",
        ] {
            assert!(parse_asset_uri(rejected).is_none(), "expected reject for {rejected}");
        }
    }

    #[test]
    fn remote_image_fetch_uri_parses_clamps_and_blocks_ssrf() {
        let r1 = parse_remote_image_fetch_uri(
            "nuvio-img://localhost/fetch?url=https%3A%2F%2Fimage.tmdb.org%2Ft%2Fp%2Fw500%2Fabc.jpg",
        )
        .unwrap();
        assert_eq!(r1.url, "https://image.tmdb.org/t/p/w500/abc.jpg");
        assert_eq!(r1.width, 780);
        assert!(!r1.blur);

        let r2 = parse_remote_image_fetch_uri(
            "http://nuvio-img.localhost/fetch?url=https%3A%2F%2Fimage.tmdb.org%2Ft%2Fp%2Foriginal%2Fabc.jpg&w=2048",
        )
        .unwrap();
        assert_eq!(r2.url, "https://image.tmdb.org/t/p/original/abc.jpg");
        assert_eq!(r2.width, 1920);
        assert!(!r2.blur);

        let r_clamped_hi = parse_remote_image_fetch_uri(
            "http://nuvio-img.localhost/fetch?url=https%3A%2F%2Fimage.tmdb.org%2Fa.jpg&w=9999",
        )
        .unwrap();
        assert_eq!(r_clamped_hi.width, 1920);

        let r_1280 = parse_remote_image_fetch_uri(
            "http://nuvio-img.localhost/fetch?url=https%3A%2F%2Fimage.tmdb.org%2Fa.jpg&w=1280",
        )
        .unwrap();
        assert_eq!(r_1280.width, 1280);

        let r_640 = parse_remote_image_fetch_uri(
            "http://nuvio-img.localhost/fetch?url=https%3A%2F%2Fimage.tmdb.org%2Fa.jpg&w=640",
        )
        .unwrap();
        assert_eq!(r_640.width, 780);

        let r_500 = parse_remote_image_fetch_uri(
            "http://nuvio-img.localhost/fetch?url=https%3A%2F%2Fimage.tmdb.org%2Fa.jpg&w=500",
        )
        .unwrap();
        assert_eq!(r_500.width, 500);

        let r_mid = parse_remote_image_fetch_uri(
            "http://nuvio-img.localhost/fetch?url=https%3A%2F%2Fimage.tmdb.org%2Fa.jpg&w=360",
        )
        .unwrap();
        assert_eq!(r_mid.width, 342);

        let r_342 = parse_remote_image_fetch_uri(
            "http://nuvio-img.localhost/fetch?url=https%3A%2F%2Fimage.tmdb.org%2Fa.jpg&w=342",
        )
        .unwrap();
        assert_eq!(r_342.width, 342);

        let r_361 = parse_remote_image_fetch_uri(
            "http://nuvio-img.localhost/fetch?url=https%3A%2F%2Fimage.tmdb.org%2Fa.jpg&w=361",
        )
        .unwrap();
        assert_eq!(r_361.width, 500);

        let r_clamped_lo = parse_remote_image_fetch_uri(
            "http://nuvio-img.localhost/fetch?url=https%3A%2F%2Fimage.tmdb.org%2Fa.jpg&w=100",
        )
        .unwrap();
        assert_eq!(r_clamped_lo.width, 160);

        let r_blur = parse_remote_image_fetch_uri(
            "http://nuvio-img.localhost/fetch?url=https%3A%2F%2Fimage.tmdb.org%2Fa.jpg&w=1280&blur=1",
        )
        .unwrap();
        assert_eq!(r_blur.width, 160);
        assert!(r_blur.blur);

        for blocked in [
            "http://nuvio-img.localhost/fetch?url=http%3A%2F%2F127.0.0.1%2Fx.png",
            "nuvio-img://localhost/fetch?url=http%3A%2F%2Flocalhost%2Fx.png",
            "nuvio-img://localhost/fetch?url=http%3A%2F%2F192.168.1.5%2Fx.png",
            "nuvio-img://localhost/fetch?url=file%3A%2F%2F%2Fetc%2Fpasswd",
            "nuvio-img://localhost/fetch?url=javascript%3Aalert(1)",
            "nuvio-img://evil.example/fetch?url=https%3A%2F%2Fimage.tmdb.org%2Fa.jpg",
            "http://localhost/fetch?url=https%3A%2F%2Fimage.tmdb.org%2Fa.jpg",
        ] {
            assert!(
                parse_remote_image_fetch_uri(blocked).is_err(),
                "expected reject for {blocked}"
            );
        }
    }

    #[test]
    fn image_mime_sniff_rejects_svg_and_html_payloads() {
        assert!(sniff_safe_image_mime(b"<svg xmlns='http://www.w3.org/2000/svg'></svg>").is_err());
        assert!(sniff_safe_image_mime(b"<!doctype html><html><body>hi</body></html>").is_err());
        assert!(sniff_safe_image_mime(b"<?xml version='1.0'?><svg/>").is_err());
    }

    #[test]
    fn nuvio_sub_protocol_allows_strict_fonts_and_download_subs_only() {
        use nuvio_app::SubResourceTarget;

        assert_eq!(
            parse_sub_uri("nuvio-sub://localhost/fonts/Inter-Regular.ttf"),
            Some((
                SubResourceTarget::Font {
                    filename: "Inter-Regular.ttf".to_owned(),
                },
                "font/ttf",
            ))
        );
        assert_eq!(
            parse_sub_uri("http://nuvio-sub.localhost/fonts/MyFont.woff2"),
            Some((
                SubResourceTarget::Font {
                    filename: "MyFont.woff2".to_owned(),
                },
                "font/woff2",
            ))
        );
        assert_eq!(
            parse_sub_uri("nuvio-sub://localhost/downloads/0123456789abcdef0123456789abcdef/0.vtt"),
            Some((
                SubResourceTarget::DownloadSubtitle {
                    opaque_id: "0123456789abcdef0123456789abcdef".to_owned(),
                    filename: "0.vtt".to_owned(),
                },
                "text/vtt; charset=utf-8",
            ))
        );

        for rejected in [
            "nuvio-sub://evil.example/fonts/a.ttf",
            "http://localhost/fonts/a.ttf",
            "nuvio-sub://localhost/fonts/../secret.ttf",
            "nuvio-sub://localhost/fonts/%2e%2e/secret.ttf",
            "nuvio-sub://localhost/fonts/sub%2ffile.ttf",
            "nuvio-sub://localhost/fonts/a\\b.ttf",
            "nuvio-sub://localhost/fonts/a%00.ttf",
            "nuvio-sub://localhost/fonts/a.exe",
            "nuvio-sub://localhost/fonts/a.srt",
            "nuvio-sub://localhost/downloads/bad$id/0.srt",
            "nuvio-sub://localhost/downloads/0123456789abcdef/0.ttf",
            "nuvio-sub://localhost/downloads/0123456789abcdef/0.html",
            "nuvio-sub://localhost/downloads/0123456789abcdef/../manifest.json",
            "nuvio-sub://localhost/downloads/0123456789abcdef/0.srt?x=1",
            "nuvio-sub://localhost/other/0.srt",
            // Double-encoded traversal, ADS, Windows verbatim UNC, device paths, reserved DOS names
            "nuvio-sub://localhost/fonts/%252e%252e/secret.ttf",
            "nuvio-sub://localhost/fonts/..%252fsecret.ttf",
            "nuvio-sub://localhost/downloads/0123456789abcdef/0.srt%3a$DATA",
            "nuvio-sub://localhost/downloads/0123456789abcdef/0.srt:stream",
            "nuvio-sub://localhost/fonts/CON.ttf",
            "nuvio-sub://localhost/fonts/NUL.otf",
            "nuvio-sub://localhost/fonts/AUX.woff2",
            "nuvio-sub://localhost/fonts/COM1.ttf",
            "nuvio-sub://localhost/fonts/LPT9.ttf",
            "nuvio-sub://localhost/downloads/CON/0.vtt",
            "nuvio-sub://localhost/downloads/0123456789abcdef/NUL.vtt",
            "nuvio-sub://localhost/fonts/\\\\?\\UNC\\server\\share\\a.ttf",
            "nuvio-sub://localhost/fonts/\\\\.\\pipe\\foo.ttf",
            "nuvio-sub://localhost/downloads/0123456789abcdef/0.sub",
        ] {
            assert!(parse_sub_uri(rejected).is_none(), "expected reject for {rejected}");
        }
        assert_eq!(
            parse_sub_uri("nuvio-sub://localhost/downloads/0123456789abcdef/manifest.json"),
            Some((
                SubResourceTarget::DownloadSubtitle {
                    opaque_id: "0123456789abcdef".to_owned(),
                    filename: "manifest.json".to_owned(),
                },
                "application/json; charset=utf-8",
            ))
        );
    }

    #[test]
    fn nuvio_sub_canonicalize_rejects_escape_and_accepts_staged_files() {
        use nuvio_app::SubResourceTarget;
        let temp_root = std::env::temp_dir().join(format!(
            "nuvio-sub-proto-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&temp_root);
        let fonts = temp_root.join("subtitle-font-active");
        let subs = temp_root.join("downloads").join("abc123").join(".subtitles");
        std::fs::create_dir_all(&fonts).unwrap();
        std::fs::create_dir_all(&subs).unwrap();
        std::fs::write(fonts.join("test.ttf"), b"fontdata").unwrap();
        std::fs::write(subs.join("0.srt"), b"1\n00:00:01,000 --> 00:00:02,000\nhi\n").unwrap();

        let ok_font = resolve_sub_file_path(
            &fonts,
            &temp_root.join("downloads"),
            &SubResourceTarget::Font {
                filename: "test.ttf".to_owned(),
            },
        );
        assert!(ok_font.is_ok());

        let ok_sub = resolve_sub_file_path(
            &fonts,
            &temp_root.join("downloads"),
            &SubResourceTarget::DownloadSubtitle {
                opaque_id: "abc123".to_owned(),
                filename: "0.srt".to_owned(),
            },
        );
        assert!(ok_sub.is_ok());

        let bad_ext = resolve_sub_file_path(
            &fonts,
            &temp_root.join("downloads"),
            &SubResourceTarget::Font {
                filename: "../secret.ttf".to_owned(),
            },
        );
        assert!(bad_ext.is_err());

        let bad_id = resolve_sub_file_path(
            &fonts,
            &temp_root.join("downloads"),
            &SubResourceTarget::DownloadSubtitle {
                opaque_id: "../etc".to_owned(),
                filename: "0.srt".to_owned(),
            },
        );
        assert!(bad_id.is_err());

        // Symlink/junction check on ancestor component (`.subtitles` directory or font file).
        #[cfg(target_os = "windows")]
        {
            let target_outside = temp_root.join("outside");
            std::fs::create_dir_all(&target_outside).unwrap();
            std::fs::write(target_outside.join("leak.vtt"), b"WEBVTT").unwrap();
            let junction_item = temp_root.join("downloads").join("juncitem");
            std::fs::create_dir_all(&junction_item).unwrap();
            let junction_subs = junction_item.join(".subtitles");
            let status = std::process::Command::new("cmd")
                .args([
                    "/C",
                    "mklink",
                    "/J",
                    &junction_subs.to_string_lossy(),
                    &target_outside.to_string_lossy(),
                ])
                .output();
            if status.is_ok_and(|o| o.status.success()) {
                let res = resolve_sub_file_path(
                    &fonts,
                    &temp_root.join("downloads"),
                    &SubResourceTarget::DownloadSubtitle {
                        opaque_id: "juncitem".to_owned(),
                        filename: "leak.vtt".to_owned(),
                    },
                );
                assert!(res.is_err(), "expected NTFS junction .subtitles to be rejected");
            }
        }

        let _ = std::fs::remove_dir_all(&temp_root);
    }
}
