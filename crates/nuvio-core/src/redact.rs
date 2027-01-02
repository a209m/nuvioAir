const REDACTED: &str = "[REDACTED]";

const SENSITIVE_KEYS: &[&str] = &[
    "cenc_decryption_keys",
    "cenc_decryption_key",
    "decryption_keys",
    "decryption_key",
    "seg_format_options",
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
    "apikey",
    "api_key",
    "x-api-key",
    "x-plex-token",
    "x-emby-authorization",
    "x-emby-token",
    "x-mediabrowser-token",
    "x-profile-token",
    "x-profile-id",
    "access_token",
    "refresh_token",
    "password",
    "passwd",
    "secret",
    "token",
];

// Single-token auth schemes only; parameter-list schemes (MediaBrowser, Digest) are
// scrubbed per-parameter by their own sensitive keys (e.g. `Token="..."`) so quoted params never leak.
const AUTH_SCHEMES: &[&str] = &["bearer", "basic", "token", "apikey"];

/// Scrubs known DRM keys, auth headers, API keys, passwords, and loopback/server-token URLs.
pub fn redact_sensitive(input: &str) -> String {
    let mut out = input.to_owned();
    out = scrub_header_lines(&out);
    out = scrub_urls(&out);
    out = scrub_key_value_pairs(&out);
    out
}

pub fn is_loopback_host(host: &str) -> bool {
    let h = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    h == "localhost"
        || h == "::1"
        || h == "0.0.0.0"
        || h == "127.0.0.1"
        || h.starts_with("127.")
        || h.ends_with(".localhost")
}

pub fn is_loopback_url(url: &str) -> bool {
    let Some(host) = extract_url_host(url) else {
        return false;
    };
    is_loopback_host(host)
}

fn scrub_header_lines(input: &str) -> String {
    let mut result = Vec::new();
    for line in input.split('\n') {
        if let Some((name, _val)) = line.split_once(':') {
            let trimmed = name.trim().to_ascii_lowercase();
            if crate::ssrf::is_sensitive_redirect_header(&trimmed)
                || trimmed == "set-cookie"
                || trimmed == "apikey"
            {
                result.push(format!("{}: {}", name, REDACTED));
                continue;
            }
        }
        result.push(line.to_owned());
    }
    result.join("\n")
}

fn scrub_urls(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    while let Some(pos) = find_url_scheme(rest) {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ')' | '>' | ']'))
            .unwrap_or(tail.len());
        let url = &tail[..end];
        if is_loopback_url(url) && url_has_token_or_userinfo(url) {
            out.push_str("[REDACTED_LOOPBACK_URL]");
        } else {
            out.push_str(&scrub_url_userinfo_and_query(url));
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

fn find_url_scheme(s: &str) -> Option<usize> {
    let lower = s.to_ascii_lowercase();
    ["https://", "http://"]
        .into_iter()
        .filter_map(|scheme| lower.find(scheme))
        .min()
}

fn extract_url_host(url: &str) -> Option<&str> {
    let after_scheme = url
        .split_once("://")
        .map(|(_, r)| r)?;
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()?;
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, h)| h)
        .unwrap_or(authority);
    if let Some(rest) = host_port.strip_prefix('[') {
        let end = rest.find(']')?;
        return Some(&rest[..end]);
    }
    Some(host_port.split(':').next().unwrap_or(host_port))
}

fn url_has_token_or_userinfo(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    if let Some((_, after)) = lower.split_once("://") {
        let auth = after.split(['/', '?', '#']).next().unwrap_or("");
        if auth.contains('@') {
            return true;
        }
    }
    // Loopback URLs with any sensitive query key or `/proxy/<token>` path segment.
    if lower.contains("/proxy/") {
        return true;
    }
    if let Some((_, query)) = lower.split_once('?') {
        let query = query.split('#').next().unwrap_or(query);
        for part in query.split('&') {
            if let Some((k, _)) = part.split_once('=') {
                if is_sensitive_key(k) {
                    return true;
                }
            }
        }
    }
    false
}

fn scrub_url_userinfo_and_query(url: &str) -> String {
    let Some((scheme, after_scheme)) = url.split_once("://") else {
        return url.to_owned();
    };
    let auth_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..auth_end];
    let rest = &after_scheme[auth_end..];

    let safe_auth = if let Some((_, host)) = authority.rsplit_once('@') {
        format!("{REDACTED}@{host}")
    } else {
        authority.to_owned()
    };

    let (path, tail) = if let Some(q) = rest.find('?') {
        (&rest[..q], &rest[q..])
    } else {
        (rest, "")
    };

    let safe_path = if let Some(idx) = path.to_ascii_lowercase().find("/proxy/") {
        format!("{}/proxy/{REDACTED}", &path[..idx])
    } else {
        path.to_owned()
    };

    let safe_tail = if let Some(stripped) = tail.strip_prefix('?') {
        let (query, frag) = match stripped.split_once('#') {
            Some((q, f)) => (q, format!("#{f}")),
            None => (stripped, String::new()),
        };
        let parts: Vec<String> = query
            .split('&')
            .map(|pair| {
                if let Some((k, _v)) = pair.split_once('=') {
                    if is_sensitive_key(k) {
                        return format!("{k}={REDACTED}");
                    }
                }
                pair.to_owned()
            })
            .collect();
        format!("?{}{}", parts.join("&"), frag)
    } else {
        tail.to_owned()
    };

    format!("{scheme}://{safe_auth}{safe_path}{safe_tail}")
}

fn scrub_key_value_pairs(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut idx = 0;
    let bytes = input.as_bytes();

    while idx < bytes.len() {
        let start = idx;
        while idx < bytes.len() && is_key_char(bytes[idx]) {
            idx += 1;
        }
        let token = &input[start..idx];
        if !token.is_empty() && is_sensitive_key(token) {
            let mut sep_idx = idx;
            // Support JSON-quoted keys like `"authorization": "Bearer ..."`.
            if sep_idx < bytes.len() && (bytes[sep_idx] == b'"' || bytes[sep_idx] == b'\'') {
                sep_idx += 1;
            }
            while sep_idx < bytes.len() && bytes[sep_idx] == b' ' {
                sep_idx += 1;
            }
            if sep_idx < bytes.len() && (bytes[sep_idx] == b'=' || bytes[sep_idx] == b':') {
                let sep = bytes[sep_idx] as char;
                out.push_str(&input[start..sep_idx]);
                out.push(sep);
                let mut val_start = sep_idx + 1;
                while val_start < bytes.len() && bytes[val_start] == b' ' {
                    out.push(' ');
                    val_start += 1;
                }
                // Handle mpv length-prefixed `%n%<payload>` values cleanly (e.g. ClearKey).
                let val_end = if bytes.get(val_start) == Some(&b'%') {
                    consume_mpv_len_prefixed(input, val_start)
                } else if bytes.get(val_start) == Some(&b'"') {
                    consume_quoted(input, val_start, b'"')
                } else if bytes.get(val_start) == Some(&b'\'') {
                    consume_quoted(input, val_start, b'\'')
                } else {
                    consume_unquoted_value(input, val_start, token)
                };
                out.push_str(REDACTED);
                idx = val_end;
                continue;
            }
        }
        out.push_str(token);
        if idx < bytes.len() {
            let ch = input[idx..].chars().next().unwrap();
            out.push(ch);
            idx += ch.len_utf8();
        }
    }
    out
}

fn consume_unquoted_value(input: &str, val_start: usize, key: &str) -> usize {
    let tail = &input[val_start..];
    let first_end = tail
        .find(|c: char| matches!(c, ',' | '&' | ';' | '\n' | '\r' | ' ' | '\t' | '}' | ')'))
        .map(|o| val_start + o)
        .unwrap_or(input.len());

    // For Authorization/Proxy-Authorization headers inline in logs (e.g. `[ffmpeg] Authorization: Bearer <jwt>`),
    // consume both the auth scheme and its credential token rather than stopping after `Bearer`.
    let key_lower = key.to_ascii_lowercase();
    if (key_lower == "authorization"
        || key_lower == "proxy-authorization"
        || key_lower == "x-emby-authorization")
        && first_end < input.len()
        && input.as_bytes()[first_end] == b' '
    {
        let word = input[val_start..first_end].to_ascii_lowercase();
        if AUTH_SCHEMES.contains(&word.as_str()) {
            let mut cred_start = first_end;
            while cred_start < input.len() && input.as_bytes()[cred_start] == b' ' {
                cred_start += 1;
            }
            if input.as_bytes().get(cred_start) == Some(&b'"') {
                return consume_quoted(input, cred_start, b'"');
            }
            if input.as_bytes().get(cred_start) == Some(&b'\'') {
                return consume_quoted(input, cred_start, b'\'');
            }
            return input[cred_start..]
                .find(|c: char| {
                    matches!(c, ',' | '&' | ';' | '\n' | '\r' | ' ' | '\t' | '}' | ')' | '"' | '\'')
                })
                .map(|o| cred_start + o)
                .unwrap_or(input.len());
        }
    }
    first_end
}

fn consume_mpv_len_prefixed(input: &str, start: usize) -> usize {
    let rest = &input[start + 1..];
    if let Some(second_pct) = rest.find('%') {
        if let Ok(len) = rest[..second_pct].parse::<usize>() {
            let payload_start = start + 1 + second_pct + 1;
            let mut end = payload_start.saturating_add(len).min(input.len());
            // Clamp forward to a valid UTF-8 character boundary so multi-byte text never panics.
            while end < input.len() && !input.is_char_boundary(end) {
                end += 1;
            }
            return end;
        }
    }
    input[start..]
        .find(|c: char| matches!(c, ',' | ';' | '\n' | '\r' | ' '))
        .map(|o| start + o)
        .unwrap_or(input.len())
}

fn consume_quoted(input: &str, start: usize, quote: u8) -> usize {
    let bytes = input.as_bytes();
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == quote {
            let mut backslashes = 0usize;
            let mut j = i;
            while j > start + 1 && bytes[j - 1] == b'\\' {
                backslashes += 1;
                j -= 1;
            }
            if backslashes % 2 == 0 {
                return i + 1;
            }
        }
        i += 1;
    }
    input.len()
}

fn is_key_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn is_sensitive_key(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    SENSITIVE_KEYS.contains(&lower.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrubs_clearkey_auth_apikey_password_and_loopback_tokens() {
        let raw = concat!(
            "demuxer-lavf-o=cenc_decryption_keys=%33%0011223344556677:8899aabbccddeeff,",
            "decryption_keys=%33%0011223344556677:8899aabbccddeeff\n",
            "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.secret\n",
            "url=https://api.example.com/v1?apikey=TOPSECRET&page=2&password=pw123\n",
            "proxy=http://127.0.0.1:49210/proxy/deadbeefcafebabe\n",
            "srv=http://localhost:8096/stream?X-Emby-Token=emby123\n",
            "creds=https://user:s3cr3t@media.example.com/file.mkv\n",
            "ok=https://cdn.example.com/video.mp4?quality=4k"
        );
        let cleaned = redact_sensitive(raw);
        for leak in [
            "0011223344556677",
            "8899aabbccddeeff",
            "eyJhbGciOiJIUzI1NiJ9",
            "TOPSECRET",
            "pw123",
            "deadbeefcafebabe",
            "emby123",
            "s3cr3t",
        ] {
            assert!(!cleaned.contains(leak), "leaked {leak} in: {cleaned}");
        }
        assert!(cleaned.contains("page=2"));
        assert!(cleaned.contains("quality=4k"));
        assert!(cleaned.contains("[REDACTED_LOOPBACK_URL]"));
    }

    #[test]
    fn scrubs_inline_bearer_json_cookies_and_utf8_len_prefix_without_panic() {
        let raw = concat!(
            "[ffmpeg] Authorization: Bearer eyJhbGciOi.SUPERSECRETJWT\n",
            "[ffmpeg] Authorization: Bearer \"QUOTED_JWT_SECRET\"\n",
            "[ffmpeg] Authorization: MediaBrowser Token=\"EMBY_SECRET_TOKEN\", Client=\"Nuvio\"\n",
            "http-header-fields=Authorization: Basic dXNlcjpwYXNz,Cookie: sid=cookie_secret_42\n",
            r#"{"authorization": "Bearer json_jwt_secret_99", "set-cookie": "s=sc_val"}"#,
            "\n",
            // Intentionally land `%1%` inside a 3-byte UTF-8 char (`€` = 3 bytes) to verify zero panic.
            "decryption_keys=%1%€trailing_utf8,seg_format_options=%12%hidden_val_1"
        );
        let cleaned = redact_sensitive(raw);
        for leak in [
            "SUPERSECRETJWT",
            "QUOTED_JWT_SECRET",
            "EMBY_SECRET_TOKEN",
            "dXNlcjpwYXNz",
            "cookie_secret_42",
            "json_jwt_secret_99",
            "sc_val",
            "hidden_val_1",
        ] {
            assert!(!cleaned.contains(leak), "leaked {leak} in: {cleaned}");
        }
        assert!(cleaned.contains("trailing_utf8"));
    }

    #[test]
    fn detects_loopback_variants() {
        assert!(is_loopback_url("http://127.0.0.1:8080/a"));
        assert!(is_loopback_url("http://127.5.1.9/a"));
        assert!(is_loopback_url("http://localhost:3000/b"));
        assert!(is_loopback_url("http://[::1]:9000/c"));
        assert!(is_loopback_url("http://0.0.0.0:8080/d"));
        assert!(!is_loopback_url("https://example.com/e"));
    }

    #[test]
    fn scrubs_all_sensitive_redirect_headers_and_apikey() {
        let raw = concat!(
            "X-Emby-Authorization: MediaBrowser Token=\"emby_auth_secret\"\n",
            "X-Profile-Token: prof_tok_secret_1\n",
            "X-Profile-Id: prof_id_secret_2\n",
            "ApiKey: raw_api_key_secret_3\n",
            "[log] X-Emby-Authorization: Bearer emby_inline_bearer_4\n",
            r#"{"x-emby-authorization":"emby_json_5","x-profile-token":"pt_json_6","x-profile-id":"pi_json_7"}"#,
            "\n",
            "q=https://srv.example.com/s?x-profile-token=qs_pt_8&x-profile-id=qs_pi_9&ok=1"
        );
        let cleaned = redact_sensitive(raw);
        for leak in [
            "emby_auth_secret",
            "prof_tok_secret_1",
            "prof_id_secret_2",
            "raw_api_key_secret_3",
            "emby_inline_bearer_4",
            "emby_json_5",
            "pt_json_6",
            "pi_json_7",
            "qs_pt_8",
            "qs_pi_9",
        ] {
            assert!(!cleaned.contains(leak), "leaked {leak} in: {cleaned}");
        }
        assert!(cleaned.contains("ok=1"));
    }
}
