//! Supabase Phoenix Realtime WebSocket client with unanswered heartbeat replay.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use nuvio_core::{AppError, ensure_rustls_ring_provider};
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use tokio_util::sync::CancellationToken;

use crate::endpoint::normalize_base_url;

pub const PHOENIX_TOPIC: &str = "phoenix";
pub const HEARTBEAT_EVENT: &str = "heartbeat";
pub const RECONNECT_DELAY: Duration = Duration::from_secs(3);
pub const MAX_RECONNECT_DELAY: Duration = Duration::from_secs(60);
const MAX_RECONNECT_JITTER_MS: u64 = 1_000;

/// Exponential reconnect backoff with jitter (3s base, capped at 60s).
pub fn reconnect_backoff_delay_with_jitter(attempt: u32, jitter_ms: u64) -> Duration {
    reconnect_backoff_delay_from_base(RECONNECT_DELAY, attempt, jitter_ms)
}

pub fn reconnect_backoff_delay(attempt: u32) -> Duration {
    let jitter_ms = rand::thread_rng().gen_range(0..=MAX_RECONNECT_JITTER_MS);
    reconnect_backoff_delay_with_jitter(attempt, jitter_ms)
}

fn reconnect_backoff_delay_from_base(base: Duration, attempt: u32, jitter_ms: u64) -> Duration {
    if base.is_zero() {
        return Duration::ZERO;
    }
    let max_ms = MAX_RECONNECT_DELAY.as_millis() as u64;
    let base_ms = (base.as_millis() as u64)
        .saturating_mul(1u64 << attempt.min(5))
        .min(max_ms);
    let max_jitter = (base.as_millis() as u64).min(MAX_RECONNECT_JITTER_MS);
    let capped_jitter = jitter_ms.min(max_jitter);
    Duration::from_millis(base_ms.saturating_add(capped_jitter).min(max_ms))
}

pub const PARTY_EVENTS: &[&str] = &[
    "state",
    "state_request",
    "status",
    "control",
    "member_joined",
    "member_left",
    "ended",
    "media",
    "stream",
    "chat",
];

pub const COMPANION_EVENTS: &[&str] = &["chat", "media", "member_left", "ended"];

/// Converts `https://` -> `wss://`, `http://` -> `ws://`, appending
/// `/realtime/v1?nuvio_realtime=1&apikey=<key>&vsn=1.0.0`.
pub fn realtime_url(backend_url: &str, api_key: &str) -> String {
    let base = normalize_base_url(backend_url);
    let ws_base = if let Some(rest) = base
        .get(8..)
        .filter(|_| base.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://")))
    {
        format!("wss://{rest}")
    } else if let Some(rest) = base
        .get(7..)
        .filter(|_| base.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("http://")))
    {
        format!("ws://{rest}")
    } else {
        base
    };
    let mut url = format!("{ws_base}/realtime/v1/websocket?nuvio_realtime=1");
    if !api_key.trim().is_empty() {
        url.push_str("&apikey=");
        for b in api_key.trim().bytes() {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                url.push(b as char);
            } else {
                url.push('%');
                url.push_str(&format!("{b:02X}"));
            }
        }
        url.push_str("&vsn=1.0.0");
    } else {
        url.push_str("&vsn=1.0.0");
    }
    url
}

pub fn watch_party_topic(party_id: &str) -> String {
    format!("realtime:watch-party:{party_id}")
}

fn scrub_url_secrets(raw: &str) -> String {
    const SECRET_KEYS: &[&str] = &[
        "apikey=",
        "api_key=",
        "access_token=",
        "refresh_token=",
        "token=",
        "auth=",
        "authorization=",
        "password=",
        "secret=",
        "client_secret=",
        "sig=",
        "signature=",
        "jwt=",
        "session=",
        "cookie=",
        "x-api-key=",
        "x-emby-token=",
        "x-plex-token=",
        "code=",
    ];
    let mut out = raw.to_owned();
    for key in SECRET_KEYS {
        let mut search_from = 0usize;
        while search_from < out.len() {
            let lower_tail = out[search_from..].to_ascii_lowercase();
            let Some(rel) = lower_tail.find(key) else {
                break;
            };
            let key_start = search_from + rel;
            let at_boundary = key_start == 0
                || out[..key_start]
                    .chars()
                    .next_back()
                    .is_some_and(|c| {
                        c == '?'
                            || c == '&'
                            || c.is_ascii_whitespace()
                            || matches!(c, '(' | '\'' | '"')
                    });
            let val_start = key_start + key.len();
            if !at_boundary {
                search_from = val_start;
                continue;
            }
            let val_end = out[val_start..]
                .find(['&', '#', ' ', '\'', '"', ')'])
                .map_or(out.len(), |off| val_start + off);
            out.replace_range(val_start..val_end, "[REDACTED]");
            search_from = val_start + "[REDACTED]".len();
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RealtimeMessage {
    pub topic: String,
    pub event: String,
    #[serde(default = "empty_object")]
    pub payload: Value,
    #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
    pub ref_id: Option<String>,
}

fn empty_object() -> Value {
    json!({})
}

impl RealtimeMessage {
    pub fn heartbeat(ref_id: impl Into<String>) -> Self {
        Self {
            topic: PHOENIX_TOPIC.to_owned(),
            event: HEARTBEAT_EVENT.to_owned(),
            payload: json!({}),
            ref_id: Some(ref_id.into()),
        }
    }
}

/// Tracks unanswered `phoenix`/`heartbeat` ref for exact replay on reconnect (`RealtimeSocketFactory.kt`).
#[derive(Debug, Default)]
pub struct PhoenixHeartbeatTracker {
    unanswered_ref: Option<String>,
}

impl PhoenixHeartbeatTracker {
    pub fn on_send(&mut self, msg: &RealtimeMessage) {
        if msg.topic == PHOENIX_TOPIC && msg.event == HEARTBEAT_EVENT {
            self.unanswered_ref = msg.ref_id.clone();
        }
    }

    pub fn on_receive(&mut self, msg: &RealtimeMessage) {
        if msg.topic == PHOENIX_TOPIC && self.unanswered_ref.is_some() && msg.ref_id == self.unanswered_ref {
            self.unanswered_ref = None;
        }
    }

    pub fn unanswered_ref(&self) -> Option<&str> {
        self.unanswered_ref.as_deref()
    }

    pub fn pending_replay(&self) -> Option<RealtimeMessage> {
        self.unanswered_ref.as_deref().map(RealtimeMessage::heartbeat)
    }

    pub fn clear(&mut self) {
        self.unanswered_ref = None;
    }
}

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;
type WsSink = SplitSink<WsStream, Message>;
type WsStreamHalf = SplitStream<WsStream>;

/// Thin Phoenix Realtime WebSocket client with automatic unanswered heartbeat replay on reconnect.
pub struct PhoenixRealtimeClient {
    url: tokio::sync::RwLock<String>,
    reconnect_delay: Duration,
    reconnect_attempt: AtomicU32,
    tracker: Arc<Mutex<PhoenixHeartbeatTracker>>,
    connect_mutex: Mutex<()>,
    sink: Mutex<Option<WsSink>>,
    stream: Mutex<Option<WsStreamHalf>>,
    disconnect_token: std::sync::Mutex<CancellationToken>,
}

impl PhoenixRealtimeClient {
    pub fn new(backend_url: &str, api_key: &str) -> Self {
        Self::with_url(realtime_url(backend_url, api_key), RECONNECT_DELAY)
    }

    pub fn with_url(url: impl Into<String>, reconnect_delay: Duration) -> Self {
        Self {
            url: tokio::sync::RwLock::new(url.into()),
            reconnect_delay,
            reconnect_attempt: AtomicU32::new(0),
            tracker: Arc::new(Mutex::new(PhoenixHeartbeatTracker::default())),
            connect_mutex: Mutex::new(()),
            sink: Mutex::new(None),
            stream: Mutex::new(None),
            disconnect_token: std::sync::Mutex::new(CancellationToken::new()),
        }
    }

    // tovmek-ignore: public-api-changed — url moved behind tokio::sync::RwLock for runtime server switching; zero external callers.
    pub async fn current_url(&self) -> String {
        self.url.read().await.clone()
    }

    pub async fn set_endpoint(&self, backend_url: &str, api_key: &str) {
        *self.url.write().await = realtime_url(backend_url, api_key);
    }

    pub fn reconnect_delay(&self) -> Duration {
        self.reconnect_delay
    }

    pub async fn unanswered_heartbeat_ref(&self) -> Option<String> {
        self.tracker.lock().await.unanswered_ref().map(str::to_owned)
    }

    /// Connects (or reconnects) and replays any unanswered Phoenix heartbeat verbatim.
    pub async fn connect(&self) -> Result<(), AppError> {
        let _connect_guard = self.connect_mutex.lock().await;
        self.connect_locked().await
    }

    async fn connect_locked(&self) -> Result<(), AppError> {
        ensure_rustls_ring_provider();
        let url = self.url.read().await.clone();
        let (mut ws, _resp) = connect_async(&url)
            .await
            .map_err(|e| AppError::Network(format!("realtime WS connect failed: {}", scrub_url_secrets(&e.to_string()))))?;

        let replay = { self.tracker.lock().await.pending_replay() };
        if let Some(msg) = replay {
            let text = serde_json::to_string(&msg)?;
            ws.send(Message::Text(text.into()))
                .await
                .map_err(|e| AppError::Network(format!("realtime heartbeat replay failed: {e}")))?;
        }

        let (ws_sink, ws_stream) = ws.split();
        if let Ok(mut tok) = self.disconnect_token.lock() {
            tok.cancel();
            *tok = CancellationToken::new();
        }
        *self.sink.lock().await = Some(ws_sink);
        *self.stream.lock().await = Some(ws_stream);
        self.reconnect_attempt.store(0, Ordering::Release);
        Ok(())
    }

    pub async fn reconnect(&self) -> Result<(), AppError> {
        let _connect_guard = self.connect_mutex.lock().await;
        self.disconnect().await;
        if !self.reconnect_delay.is_zero() {
            let attempt = self.reconnect_attempt.load(Ordering::Acquire);
            let jitter_ms = rand::thread_rng().gen_range(0..=MAX_RECONNECT_JITTER_MS);
            let delay = reconnect_backoff_delay_from_base(self.reconnect_delay, attempt, jitter_ms);
            tokio::time::sleep(delay).await;
        }
        match self.connect_locked().await {
            Ok(()) => Ok(()),
            Err(err) => {
                self.reconnect_attempt.fetch_add(1, Ordering::AcqRel);
                Err(err)
            }
        }
    }

    pub async fn send(&self, msg: &RealtimeMessage) -> Result<(), AppError> {
        let text = serde_json::to_string(msg)?;
        {
            let mut guard = self.sink.lock().await;
            let ws_sink = guard
                .as_mut()
                .ok_or_else(|| AppError::Network("realtime WebSocket not connected".to_owned()))?;
            ws_sink
                .send(Message::Text(text.into()))
                .await
                .map_err(|e| AppError::Network(format!("realtime WS send failed: {e}")))?;
        }
        self.tracker.lock().await.on_send(msg);
        Ok(())
    }

    pub async fn send_heartbeat(&self, ref_id: impl Into<String>) -> Result<(), AppError> {
        self.send(&RealtimeMessage::heartbeat(ref_id)).await
    }

    pub async fn recv(&self) -> Result<Option<RealtimeMessage>, AppError> {
        let cancel = self
            .disconnect_token
            .lock()
            .map(|t| t.clone())
            .unwrap_or_default();
        loop {
            let frame = {
                let mut guard = self.stream.lock().await;
                let ws_stream = guard
                    .as_mut()
                    .ok_or_else(|| AppError::Network("realtime WebSocket not connected".to_owned()))?;
                tokio::select! {
                    _ = cancel.cancelled() => {
                        *guard = None;
                        return Ok(None);
                    }
                    next = ws_stream.next() => next,
                }
            };
            match frame {
                Some(Ok(Message::Text(text))) => {
                    let msg: RealtimeMessage = serde_json::from_str(text.as_str())?;
                    self.tracker.lock().await.on_receive(&msg);
                    return Ok(Some(msg));
                }
                Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => continue,
                Some(Ok(Message::Close(_))) | None => {
                    if !cancel.is_cancelled() {
                        *self.stream.lock().await = None;
                        *self.sink.lock().await = None;
                    }
                    return Ok(None);
                }
                Some(Ok(Message::Binary(_))) | Some(Ok(Message::Frame(_))) => continue,
                Some(Err(e)) => {
                    if !cancel.is_cancelled() {
                        *self.stream.lock().await = None;
                        *self.sink.lock().await = None;
                    }
                    return Err(AppError::Network(format!("realtime WS receive failed: {e}")));
                }
            }
        }
    }

    pub async fn disconnect(&self) {
        if let Ok(tok) = self.disconnect_token.lock() {
            tok.cancel();
        }
        *self.stream.lock().await = None;
        if let Some(mut ws_sink) = self.sink.lock().await.take() {
            let _ = ws_sink.close().await;
        }
    }

    pub async fn reset(&self) {
        self.disconnect().await;
        self.reconnect_attempt.store(0, Ordering::Release);
        self.tracker.lock().await.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_http_schemes_and_tracks_heartbeat() {
        assert_eq!(
            realtime_url("https://example.supabase.co/", "abc+/="),
            "wss://example.supabase.co/realtime/v1/websocket?nuvio_realtime=1&apikey=abc%2B%2F%3D&vsn=1.0.0"
        );
        assert_eq!(
            realtime_url("http://127.0.0.1:54321", "key"),
            "ws://127.0.0.1:54321/realtime/v1/websocket?nuvio_realtime=1&apikey=key&vsn=1.0.0"
        );
        assert_eq!(watch_party_topic("abc"), "realtime:watch-party:abc");
        let mut tracker = PhoenixHeartbeatTracker::default();
        tracker.on_send(&RealtimeMessage::heartbeat("42"));
        assert_eq!(tracker.unanswered_ref(), Some("42"));
        tracker.on_receive(&RealtimeMessage {
            topic: "phoenix".to_owned(),
            event: "phx_reply".to_owned(),
            payload: json!({}),
            ref_id: Some("99".to_owned()),
        });
        assert_eq!(tracker.unanswered_ref(), Some("42"));
        tracker.on_receive(&RealtimeMessage {
            topic: "phoenix".to_owned(),
            event: "phx_reply".to_owned(),
            payload: json!({}),
            ref_id: Some("42".to_owned()),
        });
        assert_eq!(tracker.unanswered_ref(), None);
        assert_eq!(PARTY_EVENTS.len(), 10);
        assert_eq!(COMPANION_EVENTS.len(), 4);
        assert_eq!(reconnect_backoff_delay_with_jitter(0, 0), Duration::from_secs(3));
        assert_eq!(reconnect_backoff_delay_with_jitter(0, 500), Duration::from_millis(3_500));
        assert_eq!(reconnect_backoff_delay_with_jitter(1, 0), Duration::from_secs(6));
        assert_eq!(reconnect_backoff_delay_with_jitter(5, 1_000), MAX_RECONNECT_DELAY);
    }

    #[test]
    fn realtime_url_handles_multibyte_utf8_without_panicking() {
        for raw in [
            "aaaaaaaé",
            "aaaaaaéé",
            "ééééé",
            "🚀https://example.supabase.co",
            "http://é",
            "https://é",
        ] {
            let out = realtime_url(raw, "k");
            assert!(out.ends_with("/realtime/v1/websocket?nuvio_realtime=1&apikey=k&vsn=1.0.0"));
        }
        assert_eq!(
            realtime_url("HTTPS://example.supabase.co", "k"),
            "wss://example.supabase.co/realtime/v1/websocket?nuvio_realtime=1&apikey=k&vsn=1.0.0"
        );
        assert_eq!(
            realtime_url("HTTP://example.supabase.co", "k"),
            "ws://example.supabase.co/realtime/v1/websocket?nuvio_realtime=1&apikey=k&vsn=1.0.0"
        );
    }
}
