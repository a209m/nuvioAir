//! Redacted rolling debug log ring buffer and atomic exporter (`P1-23`).

use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use chrono::Utc;
use nuvio_core::{AppError, redact_sensitive};
use serde::{Deserialize, Serialize};

pub const DEFAULT_LOG_RING_CAPACITY: usize = 2000;
const REDACTED: &str = "[REDACTED]";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl LogLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Trace => "TRACE",
            Self::Debug => "DEBUG",
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    pub timestamp: String,
    pub level: LogLevel,
    pub target: String,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct LogRingBuffer {
    capacity: usize,
    entries: Arc<Mutex<VecDeque<LogEntry>>>,
}

impl Default for LogRingBuffer {
    fn default() -> Self {
        Self::new(DEFAULT_LOG_RING_CAPACITY)
    }
}

impl LogRingBuffer {
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            capacity: cap,
            entries: Arc::new(Mutex::new(VecDeque::with_capacity(cap.min(256)))),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn push(&self, level: LogLevel, target: impl AsRef<str>, message: impl AsRef<str>) {
        let entry = LogEntry {
            timestamp: Utc::now().to_rfc3339(),
            level,
            target: scrub_sensitive_text(target.as_ref()),
            message: scrub_sensitive_text(message.as_ref()),
        };
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while guard.len() >= self.capacity {
            guard.pop_front();
        }
        guard.push_back(entry);
    }

    pub fn info(&self, target: impl AsRef<str>, message: impl AsRef<str>) {
        self.push(LogLevel::Info, target, message);
    }

    pub fn warn(&self, target: impl AsRef<str>, message: impl AsRef<str>) {
        self.push(LogLevel::Warn, target, message);
    }

    pub fn error(&self, target: impl AsRef<str>, message: impl AsRef<str>) {
        self.push(LogLevel::Error, target, message);
    }

    pub fn entries(&self) -> Vec<LogEntry> {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    pub fn len(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn clear(&self) {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
    }

    pub fn export_text(&self) -> String {
        let snapshot = self.entries();
        let mut out = String::new();
        for entry in snapshot {
            out.push_str(&entry.timestamp);
            out.push_str(" [");
            out.push_str(entry.level.as_str());
            out.push_str("] ");
            out.push_str(&entry.target);
            out.push_str(": ");
            out.push_str(&entry.message);
            out.push('\n');
        }
        out
    }

    /// Exports sanitized log entries atomically to `path` (`0600` on Unix), rejecting traversal.
    pub fn export_to_file(&self, path: &Path) -> Result<usize, AppError> {
        if path.as_os_str().is_empty() {
            return Err(AppError::InvalidPath("log export path is empty".to_owned()));
        }
        if path
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        {
            return Err(AppError::InvalidPath(format!(
                "refusing path traversal in log export path: {}",
                path.display()
            )));
        }
        if path.file_name().is_none() {
            return Err(AppError::InvalidPath(format!(
                "log export path must point to a file: {}",
                path.display()
            )));
        }
        if let Ok(meta) = fs::symlink_metadata(path) {
            if meta.file_type().is_symlink() {
                return Err(AppError::InvalidPath(format!(
                    "refusing to overwrite symlink: {}",
                    path.display()
                )));
            }
            if meta.is_dir() {
                return Err(AppError::InvalidPath(format!(
                    "log export path is a directory: {}",
                    path.display()
                )));
            }
        }

        let parent = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        fs::create_dir_all(parent)?;

        static EXPORT_SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = EXPORT_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = parent.join(format!(".nuvio-log.{}.{seq}.tmp", std::process::id()));

        let text = self.export_text();
        let bytes = text.as_bytes();

        let write_res: Result<(), AppError> = (|| {
            let mut opts = OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut file = opts.open(&tmp_path)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            drop(file);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))?;
            }
            fs::rename(&tmp_path, path)?;
            Ok(())
        })();

        if let Err(err) = write_res {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
        Ok(bytes.len())
    }
}

/// Deterministically scrubs auth headers, API keys, query secrets, JWTs, ClearKey fields,
/// NNTP `AUTHINFO USER`/`PASS` credentials, password JSON fields, and URL userinfo.
pub fn scrub_sensitive_text(raw: &str) -> String {
    let base = redact_sensitive(raw);
    let step1 = scrub_header_apikey(&base);
    let step2 = scrub_bearer_basic_tokens(&step1);
    let step3 = scrub_nntp_authinfo(&step2);
    let step4 = scrub_extra_sensitive_kv(&step3);
    scrub_jwts(&step4)
}

fn scrub_bearer_basic_tokens(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut idx = 0;
    let bytes = input.as_bytes();

    while idx < bytes.len() {
        let rest = &input[idx..];
        let prev_ok = idx == 0 || !is_word_byte(bytes[idx - 1]);
        let scheme_len = if prev_ok && starts_with_ascii_ci(rest, "Bearer") {
            Some(6)
        } else if prev_ok && starts_with_ascii_ci(rest, "Basic") {
            Some(5)
        } else {
            None
        };
        if let Some(len) = scheme_len {
            let after_scheme = idx + len;
            if after_scheme < bytes.len() && (bytes[after_scheme] == b' ' || bytes[after_scheme] == b'\t') {
                let mut val_start = after_scheme;
                while val_start < bytes.len()
                    && (bytes[val_start] == b' ' || bytes[val_start] == b'\t')
                {
                    val_start += 1;
                }
                if val_start < bytes.len() && !matches!(bytes[val_start], b'\r' | b'\n') {
                    let val_end = if bytes[val_start] == b'"' {
                        consume_quoted(input, val_start, b'"')
                    } else if bytes[val_start] == b'\'' {
                        consume_quoted(input, val_start, b'\'')
                    } else {
                        input[val_start..]
                            .find(|c: char| {
                                matches!(c, '\r' | '\n' | ' ' | '\t' | '"' | '\'' | ',' | ';' | '}' | ')')
                            })
                            .map(|o| val_start + o)
                            .unwrap_or(input.len())
                    };
                    out.push_str(&input[idx..val_start]);
                    out.push_str(REDACTED);
                    idx = val_end;
                    continue;
                }
            }
        }
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        idx += ch.len_utf8();
    }
    out
}

fn scrub_header_apikey(input: &str) -> String {
    input
        .split('\n')
        .map(|line| {
            if let Some((name, _)) = line.split_once(':')
                && name.trim().eq_ignore_ascii_case("apikey")
            {
                return format!("{name}: {REDACTED}");
            }
            line.to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn scrub_nntp_authinfo(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut idx = 0;
    let bytes = input.as_bytes();

    while idx < bytes.len() {
        let rest = &input[idx..];
        if starts_with_ascii_ci(rest, "AUTHINFO") {
            let prev_ok = idx == 0 || !is_word_byte(bytes[idx - 1]);
            let after_cmd = idx + "AUTHINFO".len();
            if prev_ok && after_cmd < bytes.len() && bytes[after_cmd].is_ascii_whitespace() {
                let mut pos = after_cmd;
                while pos < bytes.len() && (bytes[pos] == b' ' || bytes[pos] == b'\t') {
                    pos += 1;
                }
                let sub = &input[pos..];
                let sub_len = if starts_with_ascii_ci(sub, "PASS") {
                    Some(4)
                } else if starts_with_ascii_ci(sub, "USER") {
                    Some(4)
                } else {
                    None
                };
                if let Some(len) = sub_len {
                    let after_sub = pos + len;
                    if after_sub < bytes.len() && (bytes[after_sub] == b' ' || bytes[after_sub] == b'\t') {
                        let mut val_start = after_sub;
                        while val_start < bytes.len()
                            && (bytes[val_start] == b' ' || bytes[val_start] == b'\t')
                        {
                            val_start += 1;
                        }
                        if val_start < bytes.len() && !matches!(bytes[val_start], b'\r' | b'\n') {
                            let val_end = input[val_start..]
                                .find(|c: char| {
                                    matches!(c, '\r' | '\n' | ' ' | '\t' | '"' | '\'' | ',' | ';')
                                })
                                .map(|o| val_start + o)
                                .unwrap_or(input.len());
                            out.push_str(&input[idx..val_start]);
                            out.push_str(REDACTED);
                            idx = val_end;
                            continue;
                        }
                    }
                }
            }
        }
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        idx += ch.len_utf8();
    }
    out
}

fn scrub_extra_sensitive_kv(input: &str) -> String {
    const ALWAYS_KEYS: &[&str] = &["auth", "sig", "key", "pass", "clear_keys", "clearkey"];
    const QUOTED_OR_QUERY_KEYS: &[&str] = &["kid", "k"];
    const OBJECT_KEYS: &[&str] = &["clear_keys", "clearkey"];

    let mut out = String::with_capacity(input.len());
    let mut idx = 0;
    let bytes = input.as_bytes();

    while idx < bytes.len() {
        let start = idx;
        while idx < bytes.len() && (bytes[idx].is_ascii_alphanumeric() || bytes[idx] == b'_' || bytes[idx] == b'-') {
            idx += 1;
        }
        let token = &input[start..idx];
        let lower = token.to_ascii_lowercase();
        let prev_byte = if start > 0 { Some(bytes[start - 1]) } else { None };
        let is_quoted = matches!(prev_byte, Some(b'"' | b'\''));
        let is_query = matches!(prev_byte, Some(b'?' | b'&'));
        let is_always = !token.is_empty() && ALWAYS_KEYS.contains(&lower.as_str());
        let is_short = !token.is_empty()
            && QUOTED_OR_QUERY_KEYS.contains(&lower.as_str())
            && (is_quoted || is_query);

        if is_always || is_short {
            let mut sep_idx = idx;
            let mut quoted_close = false;
            if sep_idx < bytes.len() && matches!(bytes[sep_idx], b'"' | b'\'') {
                sep_idx += 1;
                quoted_close = true;
            }
            while sep_idx < bytes.len() && bytes[sep_idx] == b' ' {
                sep_idx += 1;
            }
            if sep_idx < bytes.len() && (bytes[sep_idx] == b'=' || bytes[sep_idx] == b':') {
                let sep = bytes[sep_idx] as char;
                // Short keys (`kid`/`k`) must only match quoted JSON fields (`"k":`) or query params (`?k=`).
                let sep_ok = if is_short && !is_always {
                    (is_quoted && quoted_close && sep == ':') || (is_query && sep == '=')
                } else {
                    true
                };
                if sep_ok {
                    out.push_str(&input[start..sep_idx]);
                    out.push(sep);
                    let mut val_start = sep_idx + 1;
                    while val_start < bytes.len() && bytes[val_start] == b' ' {
                        out.push(' ');
                        val_start += 1;
                    }
                    let val_end = if OBJECT_KEYS.contains(&lower.as_str())
                        && bytes.get(val_start) == Some(&b'{')
                    {
                        consume_balanced_braces(input, val_start)
                    } else if OBJECT_KEYS.contains(&lower.as_str())
                        && bytes.get(val_start) == Some(&b'[')
                    {
                        consume_balanced_brackets(input, val_start)
                    } else if bytes.get(val_start) == Some(&b'"') {
                        consume_quoted(input, val_start, b'"')
                    } else if bytes.get(val_start) == Some(&b'\'') {
                        consume_quoted(input, val_start, b'\'')
                    } else {
                        input[val_start..]
                            .find(|c: char| {
                                matches!(c, ',' | '&' | ';' | '\n' | '\r' | ' ' | '\t' | '}' | ')' | ']' | '#')
                            })
                            .map(|o| val_start + o)
                            .unwrap_or(input.len())
                    };
                    out.push_str(REDACTED);
                    idx = val_end;
                    continue;
                }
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

fn scrub_jwts(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut idx = 0;
    let bytes = input.as_bytes();

    while idx < bytes.len() {
        if input[idx..].starts_with("eyJ")
            && (idx == 0 || !is_jwt_char(bytes[idx - 1]))
            && let Some(end) = match_jwt_end(bytes, idx)
        {
            out.push_str(REDACTED);
            idx = end;
            continue;
        }
        let ch = input[idx..].chars().next().unwrap();
        out.push(ch);
        idx += ch.len_utf8();
    }
    out
}

fn match_jwt_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start;
    let p1_start = i;
    while i < bytes.len() && is_jwt_char(bytes[i]) {
        i += 1;
    }
    if i == p1_start || bytes.get(i) != Some(&b'.') {
        return None;
    }
    i += 1;
    if !bytes[i..].starts_with(b"eyJ") {
        return None;
    }
    let p2_start = i;
    while i < bytes.len() && is_jwt_char(bytes[i]) {
        i += 1;
    }
    if i == p2_start || bytes.get(i) != Some(&b'.') {
        return None;
    }
    i += 1;
    let p3_start = i;
    while i < bytes.len() && is_jwt_char(bytes[i]) {
        i += 1;
    }
    if i == p3_start {
        return None;
    }
    Some(i)
}

fn consume_balanced_braces(input: &str, start: usize) -> usize {
    consume_balanced(input, start, b'{', b'}')
}

fn consume_balanced_brackets(input: &str, start: usize) -> usize {
    consume_balanced(input, start, b'[', b']')
}

fn is_escaped_by_backslashes(bytes: &[u8], idx: usize, floor: usize) -> bool {
    let mut backslashes = 0usize;
    let mut j = idx;
    while j > floor && bytes[j - 1] == b'\\' {
        backslashes += 1;
        j -= 1;
    }
    backslashes % 2 == 1
}

fn consume_balanced(input: &str, start: usize, open: u8, close: u8) -> usize {
    let bytes = input.as_bytes();
    let mut depth = 0usize;
    let mut i = start;
    let mut in_str = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if b == b'"' && !is_escaped_by_backslashes(bytes, i, start) {
                in_str = false;
            }
        } else if b == b'"' {
            in_str = true;
        } else if b == open {
            depth += 1;
        } else if b == close {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return i + 1;
            }
        }
        i += 1;
    }
    input.len()
}

fn consume_quoted(input: &str, start: usize, quote: u8) -> usize {
    let bytes = input.as_bytes();
    let floor = start + 1;
    let mut i = floor;
    while i < bytes.len() {
        if bytes[i] == quote && !is_escaped_by_backslashes(bytes, i, floor) {
            return i + 1;
        }
        i += 1;
    }
    input.len()
}

fn starts_with_ascii_ci(haystack: &str, prefix: &str) -> bool {
    haystack
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_jwt_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consume_quoted_and_balanced_count_consecutive_backslashes() {
        // Escaped backslash immediately before closing quote closes the string.
        let even = r#""abc\\","ok":1"#;
        assert_eq!(&even[..consume_quoted(even, 0, b'"')], r#""abc\\""#);

        // Odd backslash count escapes the quote so scanning continues past it.
        let odd = r#""abc\\\"still_inside","ok":1"#;
        assert_eq!(
            &odd[..consume_quoted(odd, 0, b'"')],
            r#""abc\\\"still_inside""#
        );

        let braced_even = r#"{"k":"val\\"},"after":"ok"}"#;
        assert_eq!(
            &braced_even[..consume_balanced_braces(braced_even, 0)],
            r#"{"k":"val\\"}"#
        );

        let braced_odd = r#"{"k":"val\\\"still_inside}not_end"},"after":"ok"}"#;
        assert_eq!(
            &braced_odd[..consume_balanced_braces(braced_odd, 0)],
            r#"{"k":"val\\\"still_inside}not_end"}"#
        );

        let scrubbed = scrub_sensitive_text(r#"{"pass":"secret\\","visible":"ok"}"#);
        assert_eq!(scrubbed, r#"{"pass":[REDACTED],"visible":"ok"}"#);

        let scrubbed_odd = scrub_sensitive_text(r#"{"pass":"secret\\\"still_inside","visible":"ok"}"#);
        assert_eq!(scrubbed_odd, r#"{"pass":[REDACTED],"visible":"ok"}"#);

        let scrubbed_obj =
            scrub_sensitive_text(r#"{"clear_keys":{"a":"b\\"},"visible":"ok"}"#);
        assert_eq!(scrubbed_obj, r#"{"clear_keys":[REDACTED],"visible":"ok"}"#);
    }

    #[test]
    fn scrubs_emby_authorization_profile_headers_and_apikey() {
        let raw = concat!(
            "X-Emby-Authorization: Bearer diag_emby_auth_1\n",
            "X-Profile-Token: diag_prof_tok_2\n",
            "X-Profile-Id: diag_prof_id_3\n",
            "ApiKey: diag_apikey_4\n",
            r#"{"x-emby-authorization":"diag_emby_json","x-profile-token":"diag_pt_json","x-profile-id":"diag_pi_json"}"#,
        );
        let cleaned = scrub_sensitive_text(raw);
        for leak in [
            "diag_emby_auth_1",
            "diag_prof_tok_2",
            "diag_prof_id_3",
            "diag_apikey_4",
            "diag_emby_json",
            "diag_pt_json",
            "diag_pi_json",
        ] {
            assert!(!cleaned.contains(leak), "leaked {leak} in: {cleaned}");
        }
    }
}
