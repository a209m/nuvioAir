//! Crash-only sanitized Sentry envelope reporter (zero extra Sentry SDK crate).
//!
//! Strips `server_name`, `user`, and `request`, drops known noisy issues, scrubs secrets
//! via [`scrub_sensitive_text`], and posts over the SSRF-safe `reqwest` client.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use chrono::Utc;
use nuvio_core::{AppError, build_ssrf_http_client, validate_url_for_ssrf};
use reqwest::header::CONTENT_TYPE;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

use crate::diagnostics::{LogRingBuffer, scrub_sensitive_text};

pub const SENTRY_TIMEOUT: Duration = Duration::from_secs(5);
pub const SENTRY_MAX_BREADCRUMBS: usize = 50;
pub const SENTRY_IGNORED_ISSUES: &[&str] = &["Large HTTP payload", "File IO on Main Thread"];

#[derive(Debug, Clone)]
pub struct SentryConfig {
    pub dsn: String,
    pub enabled: bool,
    pub traces_sample_rate: f64,
    pub send_default_pii: bool,
    pub environment: String,
    pub release: String,
    pub dist: String,
    pub allow_private_network: bool,
}

impl Default for SentryConfig {
    fn default() -> Self {
        Self {
            dsn: String::new(),
            enabled: true,
            traces_sample_rate: 0.0,
            send_default_pii: false,
            environment: "production".to_owned(),
            release: format!("com.nuvio.media.desktop@{}", env!("CARGO_PKG_VERSION")),
            dist: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
            allow_private_network: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDsn {
    pub raw_dsn: String,
    pub scheme: String,
    pub public_key: String,
    pub host: String,
    pub port: Option<u16>,
    pub prefix: String,
    pub project_id: String,
    pub envelope_url: String,
}

impl ParsedDsn {
    /// Returns a password-free DSN reconstructed strictly from parsed components.
    pub fn sanitized_dsn(&self) -> String {
        let port_part = self.port.map(|p| format!(":{p}")).unwrap_or_default();
        format!(
            "{}://{}@{}{}{}/{}",
            self.scheme, self.public_key, self.host, port_part, self.prefix, self.project_id
        )
    }

    pub fn parse(raw: &str) -> Result<Self, AppError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(AppError::InvalidArgument("sentry DSN is empty".to_owned()));
        }
        let parsed = Url::parse(trimmed)
            .map_err(|e| AppError::InvalidArgument(format!("invalid sentry DSN: {e}")))?;
        let scheme = parsed.scheme();
        if scheme != "http" && scheme != "https" {
            return Err(AppError::InvalidArgument(format!(
                "unsupported sentry DSN scheme: {scheme}"
            )));
        }
        let public_key = parsed.username().trim().to_owned();
        if public_key.is_empty() {
            return Err(AppError::InvalidArgument(
                "sentry DSN missing public key".to_owned(),
            ));
        }
        let host = parsed
            .host_str()
            .ok_or_else(|| AppError::InvalidArgument("sentry DSN missing host".to_owned()))?;
        let segments: Vec<&str> = parsed
            .path()
            .trim_matches('/')
            .split('/')
            .filter(|s| !s.is_empty())
            .collect();
        let Some(project_id) = segments.last().copied() else {
            return Err(AppError::InvalidArgument(
                "sentry DSN missing project id".to_owned(),
            ));
        };
        if !project_id.bytes().all(|b| b.is_ascii_digit()) {
            return Err(AppError::InvalidArgument(format!(
                "invalid sentry project id: {project_id}"
            )));
        }
        let prefix = if segments.len() > 1 {
            format!("/{}", segments[..segments.len() - 1].join("/"))
        } else {
            String::new()
        };
        let port = parsed.port();
        let port_part = port.map(|p| format!(":{p}")).unwrap_or_default();
        let envelope_url = format!("{scheme}://{host}{port_part}{prefix}/api/{project_id}/envelope/");
        Ok(Self {
            raw_dsn: trimmed.to_owned(),
            scheme: scheme.to_owned(),
            public_key,
            host: host.to_owned(),
            port,
            prefix,
            project_id: project_id.to_owned(),
            envelope_url,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentryException {
    #[serde(rename = "type")]
    pub kind: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentryBreadcrumb {
    pub timestamp: String,
    pub category: String,
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SentryEvent {
    pub event_id: String,
    pub timestamp: String,
    pub level: String,
    pub platform: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dist: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logger: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transaction: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exception: Option<Vec<SentryException>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub breadcrumbs: Option<Vec<SentryBreadcrumb>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tags: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, Value>,
}

impl SentryEvent {
    pub fn crash(kind: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            event_id: generate_event_id(),
            timestamp: Utc::now().to_rfc3339(),
            level: "fatal".to_owned(),
            platform: "native".to_owned(),
            release: None,
            dist: None,
            environment: None,
            logger: Some("nuvio.crash".to_owned()),
            transaction: None,
            message: None,
            server_name: None,
            user: None,
            request: None,
            exception: Some(vec![SentryException {
                kind: kind.into(),
                value: value.into(),
            }]),
            breadcrumbs: None,
            tags: BTreeMap::new(),
            extra: BTreeMap::new(),
        }
    }
}

/// Strips PII fields (`server_name`, `user`, `request`), drops ignored noisy issues,
/// and scrubs secrets from messages, exceptions, breadcrumbs, tags, and extra values.
pub fn sanitize_sentry_event(mut event: SentryEvent) -> Option<SentryEvent> {
    event.server_name = None;
    event.user = None;
    event.request = None;

    if should_drop_event(&event) {
        return None;
    }

    event.message = event.message.map(|m| scrub_sensitive_text(&m));
    event.logger = event.logger.map(|l| scrub_sensitive_text(&l));
    event.transaction = event.transaction.map(|t| scrub_sensitive_text(&t));

    if let Some(excs) = event.exception.as_mut() {
        for exc in excs {
            exc.kind = scrub_sensitive_text(&exc.kind);
            exc.value = scrub_sensitive_text(&exc.value);
        }
    }
    if let Some(crumbs) = event.breadcrumbs.as_mut() {
        if crumbs.len() > SENTRY_MAX_BREADCRUMBS {
            let drain = crumbs.len() - SENTRY_MAX_BREADCRUMBS;
            crumbs.drain(..drain);
        }
        for crumb in crumbs {
            crumb.category = scrub_sensitive_text(&crumb.category);
            crumb.message = scrub_sensitive_text(&crumb.message);
        }
    }
    for val in event.tags.values_mut() {
        *val = scrub_sensitive_text(val);
    }
    for val in event.extra.values_mut() {
        scrub_json_value(val);
    }

    Some(event)
}

fn should_drop_event(event: &SentryEvent) -> bool {
    let mut fields: Vec<&str> = Vec::new();
    if let Some(m) = event.message.as_deref() {
        fields.push(m);
    }
    if let Some(l) = event.logger.as_deref() {
        fields.push(l);
    }
    if let Some(t) = event.transaction.as_deref() {
        fields.push(t);
    }
    if let Some(excs) = event.exception.as_deref() {
        for exc in excs {
            fields.push(&exc.kind);
            fields.push(&exc.value);
        }
    }
    fields.into_iter().any(|text| {
        let lower = text.to_ascii_lowercase();
        SENTRY_IGNORED_ISSUES
            .iter()
            .any(|ignored| lower.contains(&ignored.to_ascii_lowercase()))
    })
}

fn scrub_json_value(value: &mut Value) {
    match value {
        Value::String(s) => *s = scrub_sensitive_text(s),
        Value::Array(items) => {
            for item in items {
                scrub_json_value(item);
            }
        }
        Value::Object(map) => {
            for val in map.values_mut() {
                scrub_json_value(val);
            }
        }
        _ => {}
    }
}

pub fn build_sentry_envelope(dsn: &ParsedDsn, event: &SentryEvent) -> Result<Vec<u8>, AppError> {
    let payload = serde_json::to_vec(event)?;
    let envelope_header = json!({
        "event_id": event.event_id,
        "sent_at": Utc::now().to_rfc3339(),
        "dsn": dsn.sanitized_dsn(),
    })
    .to_string();
    let item_header = json!({
        "type": "event",
        "length": payload.len(),
        "content_type": "application/json",
    })
    .to_string();

    let mut out = Vec::with_capacity(envelope_header.len() + item_header.len() + payload.len() + 3);
    out.extend_from_slice(envelope_header.as_bytes());
    out.push(b'\n');
    out.extend_from_slice(item_header.as_bytes());
    out.push(b'\n');
    out.extend_from_slice(&payload);
    out.push(b'\n');
    Ok(out)
}

/// Sanitizes and posts a single crash event envelope over SSRF-safe `reqwest` client.
/// Returns `Ok(false)` when reporting is disabled or the event is dropped by the sanitizer.
pub async fn send_sentry_event(
    config: &SentryConfig,
    mut event: SentryEvent,
) -> Result<bool, AppError> {
    if !config.enabled || config.dsn.trim().is_empty() {
        return Ok(false);
    }
    let dsn = ParsedDsn::parse(&config.dsn)?;
    validate_url_for_ssrf(&dsn.envelope_url, config.allow_private_network)?;

    event.release = event.release.or_else(|| Some(config.release.clone()));
    event.dist = event.dist.or_else(|| Some(config.dist.clone()));
    event.environment = event.environment.or_else(|| Some(config.environment.clone()));

    let Some(clean) = sanitize_sentry_event(event) else {
        return Ok(false);
    };
    let envelope = build_sentry_envelope(&dsn, &clean)?;
    let client = build_ssrf_http_client(config.allow_private_network, true, SENTRY_TIMEOUT)?;
    let auth_header = format!(
        "Sentry sentry_version=7, sentry_key={}, sentry_client=nuvio-air/{}",
        dsn.public_key,
        env!("CARGO_PKG_VERSION")
    );
    let resp = client
        .post(&dsn.envelope_url)
        .header(CONTENT_TYPE, "application/x-sentry-envelope")
        .header("X-Sentry-Auth", auth_header)
        .body(envelope)
        .send()
        .await
        .map_err(|e| AppError::Network(format!("sentry envelope upload failed: {e}")))?;

    if !resp.status().is_success() {
        return Err(AppError::Http {
            status: resp.status().as_u16(),
            message: "sentry envelope rejected".to_owned(),
        });
    }
    Ok(true)
}

static SENTRY_RUNTIME_ENABLED: AtomicBool = AtomicBool::new(false);
static SENTRY_HOOK_INSTALLED: AtomicBool = AtomicBool::new(false);
static SENTRY_RUNTIME_STATE: Mutex<Option<(SentryConfig, Option<LogRingBuffer>)>> = Mutex::new(None);

/// Returns whether runtime Sentry crash reporting is currently enabled.
pub fn is_sentry_runtime_enabled() -> bool {
    SENTRY_RUNTIME_ENABLED.load(Ordering::Acquire)
}

fn take_active_crash_config() -> Option<(SentryConfig, Option<LogRingBuffer>)> {
    if !SENTRY_RUNTIME_ENABLED.load(Ordering::Acquire) {
        return None;
    }
    // Never block inside a panic hook; skip reporting if the panicking thread holds the lock.
    let guard = SENTRY_RUNTIME_STATE.try_lock().ok()?;
    let (cfg, ring) = guard.as_ref()?;
    if !cfg.enabled || ParsedDsn::parse(&cfg.dsn).is_err() {
        return None;
    }
    Some((cfg.clone(), ring.clone()))
}

/// Synchronizes runtime Sentry crash reporting state and installs the panic hook once.
///
/// Enabling validates `config.dsn`, stores the latest config/log ring, sets the runtime flag,
/// and installs the process panic hook once via `compare_exchange`. Disabling clears the flag
/// immediately with no restart required. Returns `true` when reporting is active.
pub fn sync_crash_hook(config: SentryConfig, log_ring: Option<LogRingBuffer>) -> bool {
    let active = config.enabled && ParsedDsn::parse(&config.dsn).is_ok();
    {
        let mut guard = SENTRY_RUNTIME_STATE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !active {
            *guard = None;
            SENTRY_RUNTIME_ENABLED.store(false, Ordering::Release);
            return false;
        }
        *guard = Some((config, log_ring));
        SENTRY_RUNTIME_ENABLED.store(true, Ordering::Release);
    }

    if SENTRY_HOOK_INSTALLED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            prev(info);
            let Some((cfg, log_ring)) = take_active_crash_config() else {
                return;
            };
            let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
                (*s).to_owned()
            } else if let Some(s) = info.payload().downcast_ref::<String>() {
                s.clone()
            } else {
                "panic".to_owned()
            };
            let location = info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_default();
            let mut event = SentryEvent::crash("Panic", format!("{payload} ({location})"));
            event
                .tags
                .insert("desktop.platform".to_owned(), std::env::consts::OS.to_owned());
            event.tags.insert(
                "desktop.architecture".to_owned(),
                std::env::consts::ARCH.to_owned(),
            );
            if let Some(ring) = log_ring.as_ref() {
                let crumbs: Vec<SentryBreadcrumb> = ring
                    .entries()
                    .into_iter()
                    .rev()
                    .take(SENTRY_MAX_BREADCRUMBS)
                    .rev()
                    .map(|e| SentryBreadcrumb {
                        timestamp: e.timestamp,
                        category: e.target,
                        level: e.level.as_str().to_ascii_lowercase(),
                        message: e.message,
                    })
                    .collect();
                event.breadcrumbs = Some(crumbs);
            }
            let _ = std::thread::spawn(move || {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    let _ = rt.block_on(send_sentry_event(&cfg, event));
                }
            })
            .join();
        }));
    }
    true
}

/// Installs a crash-only panic hook when `config.enabled` is true and DSN parses cleanly.
/// Returns `true` when runtime crash reporting is active.
pub fn install_crash_hook(config: SentryConfig, log_ring: Option<LogRingBuffer>) -> bool {
    sync_crash_hook(config, log_ring)
}

fn generate_event_id() -> String {
    static EVENT_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = EVENT_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = Utc::now().timestamp_nanos_opt().unwrap_or(0) as u128;
    let pid = std::process::id() as u128;
    let mixed = (nanos << 32) ^ (pid << 16) ^ (seq as u128);
    format!("{mixed:032x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_toggle_updates_enabled_flag_and_hook_guard_live() {
        let valid_dsn = "https://key@o0.ingest.sentry.io/1";

        let disabled = SentryConfig {
            dsn: valid_dsn.to_owned(),
            enabled: false,
            ..Default::default()
        };
        assert!(!sync_crash_hook(disabled.clone(), None));
        assert!(!is_sentry_runtime_enabled());
        assert!(take_active_crash_config().is_none());

        let invalid = SentryConfig {
            dsn: "not-a-dsn".to_owned(),
            enabled: true,
            ..Default::default()
        };
        assert!(!sync_crash_hook(invalid, None));
        assert!(!is_sentry_runtime_enabled());
        assert!(take_active_crash_config().is_none());

        let ring = LogRingBuffer::default();
        ring.info("sentry_test", "toggle on");
        let enabled = SentryConfig {
            dsn: valid_dsn.to_owned(),
            enabled: true,
            ..Default::default()
        };
        assert!(sync_crash_hook(enabled, Some(ring)));
        assert!(is_sentry_runtime_enabled());
        assert!(take_active_crash_config().is_some());

        // Second sync while already installed keeps hook active without re-wrapping panic hook.
        let enabled_again = SentryConfig {
            dsn: valid_dsn.to_owned(),
            enabled: true,
            ..Default::default()
        };
        assert!(sync_crash_hook(enabled_again, None));
        assert!(is_sentry_runtime_enabled());

        // Turning off disables the live panic-hook guard immediately.
        assert!(!sync_crash_hook(disabled, None));
        assert!(!is_sentry_runtime_enabled());
        assert!(take_active_crash_config().is_none());
    }
}
