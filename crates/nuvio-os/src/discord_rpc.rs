//! Pure-stdlib Discord Rich Presence IPC client and activity state mapper.
//!
//! Connects directly over Windows Named Pipes (`\\.\pipe\discord-ipc-0..9`) or Unix domain sockets
//! across `$XDG_RUNTIME_DIR`, `$TMPDIR`, `/tmp`, and `/var/run` with 8-byte LE framing.

use std::io::{self, Read};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nuvio_core::AppError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const DISCORD_ACTIVITY_TYPE_WATCHING: u8 = 3;
pub const DISCORD_MAX_TEXT_LEN: usize = 128;
pub const DISCORD_MIN_TEXT_LEN: usize = 2;
pub const DISCORD_MAX_IMAGE_URL_LEN: usize = 300;
pub const DISCORD_MAX_FRAME_BYTES: usize = 1_048_576;
pub const DISCORD_RECONNECT_BACKOFF: Duration = Duration::from_secs(15);
pub const DISCORD_CLEAR_TIMEOUT: Duration = Duration::from_millis(300);
pub const DISCORD_IO_TIMEOUT: Duration = Duration::from_millis(750);
pub const DISCORD_PAUSED_SUFFIX: &str = " • Paused";
pub const DISCORD_DEFAULT_ENABLED: bool = false;
pub const DISCORD_DEFAULT_CLIENT_ID: &str = "1538974392376369212";

pub const DISCORD_OPCODE_HANDSHAKE: u32 = 0;
pub const DISCORD_OPCODE_FRAME: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscordConfig {
    pub client_id: String,
    pub enabled: bool,
}

impl Default for DiscordConfig {
    fn default() -> Self {
        Self {
            client_id: DISCORD_DEFAULT_CLIENT_ID.to_owned(),
            enabled: DISCORD_DEFAULT_ENABLED,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscordActivityTimestamps {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscordActivityAssets {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub large_image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub large_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscordActivity {
    #[serde(rename = "type")]
    pub kind: u8,
    pub name: Option<String>,
    pub details: Option<String>,
    pub state: Option<String>,
    pub timestamps: Option<DiscordActivityTimestamps>,
    pub assets: Option<DiscordActivityAssets>,
}

impl DiscordActivity {
    pub fn without_optional_fields(&self) -> Self {
        let mut plain = self.clone();
        plain.name = None;
        plain.assets = None;
        plain
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresenceSnapshot {
    Idle,
    Tab(String),
    Details {
        title: String,
    },
    Player {
        title: String,
        episode_label: Option<String>,
        poster_url: Option<String>,
        position_ms: u64,
        duration_ms: u64,
        is_playing: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetActivityResult {
    Applied,
    Rejected,
    Disconnected,
}

/// Injectable IPC pipe/socket transport for deterministic tests.
pub trait DiscordTransport: Send {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()>;
    fn read_exact(&mut self, buf: &mut [u8]) -> io::Result<()>;
    fn set_timeout(&mut self, _timeout: Duration) {}
    fn close(&mut self) {}
}

pub fn encode_discord_frame(opcode: u32, payload: &str) -> Result<Vec<u8>, AppError> {
    let payload_bytes = payload.as_bytes();
    if payload_bytes.len() > DISCORD_MAX_FRAME_BYTES {
        return Err(AppError::InvalidArgument(format!(
            "discord ipc frame length {} exceeds {} bytes",
            payload_bytes.len(),
            DISCORD_MAX_FRAME_BYTES
        )));
    }
    let mut frame = Vec::with_capacity(8 + payload_bytes.len());
    frame.extend_from_slice(&opcode.to_le_bytes());
    frame.extend_from_slice(&(payload_bytes.len() as u32).to_le_bytes());
    frame.extend_from_slice(payload_bytes);
    Ok(frame)
}

pub fn decode_discord_frame<R: Read>(reader: &mut R) -> Result<(u32, String), AppError> {
    let mut header = [0u8; 8];
    reader
        .read_exact(&mut header)
        .map_err(|e| AppError::Io(e))?;
    let opcode = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    let length = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if length > DISCORD_MAX_FRAME_BYTES {
        return Err(AppError::InvalidArgument(format!(
            "unreasonable discord ipc frame length: {length}"
        )));
    }
    let mut payload_bytes = vec![0u8; length];
    if length > 0 {
        reader
            .read_exact(&mut payload_bytes)
            .map_err(|e| AppError::Io(e))?;
    }
    let payload = String::from_utf8(payload_bytes)
        .map_err(|e| AppError::InvalidArgument(format!("discord ipc invalid utf-8: {e}")))?;
    Ok((opcode, payload))
}

fn write_frame_to(transport: &mut dyn DiscordTransport, opcode: u32, payload: &str) -> Result<(), AppError> {
    let frame = encode_discord_frame(opcode, payload)?;
    transport.write_all(&frame).map_err(AppError::Io)
}

fn read_frame_from(transport: &mut dyn DiscordTransport) -> Result<(u32, String), AppError> {
    struct TransportReader<'a>(&'a mut dyn DiscordTransport);
    impl Read for TransportReader<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read_exact(buf)?;
            Ok(buf.len())
        }
        fn read_exact(&mut self, buf: &mut [u8]) -> io::Result<()> {
            self.0.read_exact(buf)
        }
    }
    let mut reader = TransportReader(transport);
    decode_discord_frame(&mut reader)
}

/// Formats `S01E04 - Pilot` -> `S01, E04: Pilot` and `S01E04` -> `S01, E04`.
pub fn format_discord_episode_label(raw: &str) -> String {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix('S') else {
        return trimmed.to_owned();
    };
    let s_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if s_len == 0 {
        return trimmed.to_owned();
    }
    let season = &rest[..s_len];
    let Some(after_e) = rest[s_len..].strip_prefix('E') else {
        return trimmed.to_owned();
    };
    let e_len = after_e.bytes().take_while(|b| b.is_ascii_digit()).count();
    if e_len == 0 {
        return trimmed.to_owned();
    }
    let episode = &after_e[..e_len];
    let tail = after_e[e_len..].trim();
    if tail.is_empty() {
        return format!("S{season}, E{episode}");
    }
    let Some(title) = tail.strip_prefix('-') else {
        return trimmed.to_owned();
    };
    let title = title.trim();
    if title.is_empty() {
        format!("S{season}, E{episode}")
    } else {
        format!("S{season}, E{episode}: {title}")
    }
}

/// Trims text, truncates strictly at Unicode code-point boundaries to `max_chars` with trailing `…`,
/// and pads 1-character strings with a space so Discord's `2..=128` requirement holds.
pub fn to_discord_activity_text(raw: Option<&str>, max_chars: usize) -> Option<String> {
    let text = raw?.trim();
    if text.is_empty() || max_chars == 0 {
        return None;
    }
    let char_count = text.chars().count();
    let mut clamped = if char_count > max_chars {
        let keep = max_chars.saturating_sub(1);
        let prefix: String = text.chars().take(keep).collect();
        let trimmed = prefix.trim_end();
        format!("{trimmed}…")
    } else {
        text.to_owned()
    };
    while clamped.chars().count() < DISCORD_MIN_TEXT_LEN {
        clamped.push(' ');
    }
    Some(clamped)
}

/// Accepts only `http://` / `https://` artwork URLs up to 300 characters.
pub fn to_discord_activity_image(raw: Option<&str>) -> Option<String> {
    let url = raw?.trim();
    let scheme_ok = url.len() >= 7
        && (url[..7].eq_ignore_ascii_case("http://")
            || (url.len() >= 8 && url[..8].eq_ignore_ascii_case("https://")));
    if !scheme_ok || url.chars().count() > DISCORD_MAX_IMAGE_URL_LEN || url.len() > DISCORD_MAX_IMAGE_URL_LEN {
        return None;
    }
    Some(url.to_owned())
}

pub fn snapshot_to_discord_activity(
    snapshot: &PresenceSnapshot,
    now_unix_secs: i64,
) -> DiscordActivity {
    match snapshot {
        PresenceSnapshot::Idle => DiscordActivity {
            kind: DISCORD_ACTIVITY_TYPE_WATCHING,
            name: None,
            details: Some("Browsing Nuvio".to_owned()),
            state: None,
            timestamps: None,
            assets: None,
        },
        PresenceSnapshot::Tab(tab_name) => DiscordActivity {
            kind: DISCORD_ACTIVITY_TYPE_WATCHING,
            name: None,
            details: to_discord_activity_text(
                Some(&format!("Browsing {tab_name}")),
                DISCORD_MAX_TEXT_LEN,
            ),
            state: None,
            timestamps: None,
            assets: None,
        },
        PresenceSnapshot::Details { title } => DiscordActivity {
            kind: DISCORD_ACTIVITY_TYPE_WATCHING,
            name: None,
            details: to_discord_activity_text(
                Some(&format!("Viewing {title}")),
                DISCORD_MAX_TEXT_LEN,
            ),
            state: None,
            timestamps: None,
            assets: None,
        },
        PresenceSnapshot::Player {
            title,
            episode_label,
            poster_url,
            position_ms,
            duration_ms,
            is_playing,
        } => {
            let formatted_ep = episode_label.as_deref().map(format_discord_episode_label);
            let display_title = to_discord_activity_text(Some(title), DISCORD_MAX_TEXT_LEN);
            let state = if *is_playing {
                to_discord_activity_text(formatted_ep.as_deref(), DISCORD_MAX_TEXT_LEN)
            } else {
                let budget = DISCORD_MAX_TEXT_LEN - DISCORD_PAUSED_SUFFIX.chars().count();
                to_discord_activity_text(formatted_ep.as_deref(), budget)
                    .map(|ep| format!("{}{DISCORD_PAUSED_SUFFIX}", ep.trim_end()))
                    .or_else(|| Some("Paused".to_owned()))
            };
            let timestamps = if *is_playing {
                let start = now_unix_secs.saturating_sub((*position_ms / 1_000) as i64);
                let end = if *duration_ms > 0 {
                    Some(start.saturating_add((*duration_ms / 1_000) as i64))
                } else {
                    None
                };
                Some(DiscordActivityTimestamps {
                    start: Some(start),
                    end,
                })
            } else {
                None
            };
            let assets = to_discord_activity_image(poster_url.as_deref()).map(|img| {
                DiscordActivityAssets {
                    large_image: Some(img),
                    large_text: display_title.clone(),
                }
            });
            DiscordActivity {
                kind: DISCORD_ACTIVITY_TYPE_WATCHING,
                name: display_title.clone(),
                details: display_title,
                state,
                timestamps,
                assets,
            }
        }
    }
}

pub type DiscordTransportFactory = Box<dyn FnMut() -> Option<Box<dyn DiscordTransport>> + Send>;

pub struct DiscordIpcClient {
    client_id: String,
    pid: u32,
    transport_factory: DiscordTransportFactory,
    transport: Option<Box<dyn DiscordTransport>>,
    last_activity: Option<DiscordActivity>,
}

impl DiscordIpcClient {
    pub fn new(client_id: impl Into<String>) -> Self {
        Self::with_transport_factory(client_id, Box::new(open_os_transport))
    }

    pub fn with_transport_factory(
        client_id: impl Into<String>,
        transport_factory: DiscordTransportFactory,
    ) -> Self {
        Self {
            client_id: client_id.into(),
            pid: std::process::id(),
            transport_factory,
            transport: None,
            last_activity: None,
        }
    }

    pub fn is_connected(&self) -> bool {
        self.transport.is_some()
    }

    pub fn connect(&mut self) -> Result<bool, AppError> {
        if self.transport.is_some() {
            return Ok(true);
        }
        let Some(mut opened) = (self.transport_factory)() else {
            return Ok(false);
        };
        let handshake = json!({
            "v": 1,
            "client_id": self.client_id,
        })
        .to_string();

        let result: Result<(), AppError> = (|| {
            write_frame_to(opened.as_mut(), DISCORD_OPCODE_HANDSHAKE, &handshake)?;
            let (opcode, payload) = read_frame_from(opened.as_mut())?;
            let parsed: Value = serde_json::from_str(&payload)?;
            let evt = parsed.get("evt").and_then(Value::as_str);
            if opcode != DISCORD_OPCODE_FRAME || evt != Some("READY") {
                return Err(AppError::Platform(format!(
                    "unexpected discord handshake response: opcode={opcode} evt={evt:?}"
                )));
            }
            Ok(())
        })();

        match result {
            Ok(()) => {
                self.transport = Some(opened);
                Ok(true)
            }
            Err(err) => {
                opened.close();
                tracing::debug!("discord handshake failed: {err}");
                Err(err)
            }
        }
    }

    pub fn set_activity(&mut self, activity: Option<&DiscordActivity>) -> SetActivityResult {
        let Some(transport) = self.transport.as_mut() else {
            return SetActivityResult::Disconnected;
        };
        static NONCE_SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = NONCE_SEQ.fetch_add(1, Ordering::Relaxed);
        let now_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let nonce = format!("{}-{now_ns}-{seq}", self.pid);

        let cmd_json = json!({
            "cmd": "SET_ACTIVITY",
            "nonce": nonce,
            "args": {
                "pid": self.pid,
                "activity": activity,
            }
        })
        .to_string();

        let outcome: Result<SetActivityResult, AppError> = (|| {
            write_frame_to(transport.as_mut(), DISCORD_OPCODE_FRAME, &cmd_json)?;
            let (resp_opcode, resp_payload) = read_frame_from(transport.as_mut())?;
            if resp_opcode != DISCORD_OPCODE_FRAME {
                return Err(AppError::Platform(format!(
                    "unexpected discord response opcode={resp_opcode}"
                )));
            }
            let parsed: Value = serde_json::from_str(&resp_payload)?;
            let resp_cmd = parsed.get("cmd").and_then(Value::as_str);
            let resp_evt = parsed.get("evt").and_then(Value::as_str);
            let resp_nonce = parsed.get("nonce").and_then(Value::as_str);
            if resp_cmd != Some("SET_ACTIVITY") || resp_nonce != Some(nonce.as_str()) {
                return Err(AppError::Platform(format!(
                    "unexpected discord response cmd={resp_cmd:?} evt={resp_evt:?} nonce={resp_nonce:?}"
                )));
            }
            if resp_evt == Some("ERROR") {
                let msg = parsed
                    .get("data")
                    .and_then(|d| d.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                tracing::warn!("discord rejected activity: {msg}");
                return Ok(SetActivityResult::Rejected);
            }
            Ok(SetActivityResult::Applied)
        })();

        match outcome {
            Ok(status) => status,
            Err(err) => {
                tracing::debug!("discord set_activity failed: {err}");
                self.disconnect();
                SetActivityResult::Disconnected
            }
        }
    }

    /// Publishes `activity`; on `Rejected` (`evt=ERROR`), retries exactly once with plain-text fields only.
    pub fn publish_activity(&mut self, activity: &DiscordActivity) -> SetActivityResult {
        if self.last_activity.as_ref() == Some(activity) {
            return SetActivityResult::Applied;
        }
        let first = self.set_activity(Some(activity));
        let final_result = if first == SetActivityResult::Rejected {
            let plain = activity.without_optional_fields();
            self.set_activity(Some(&plain))
        } else {
            first
        };
        if final_result != SetActivityResult::Disconnected {
            self.last_activity = Some(activity.clone());
        }
        final_result
    }

    pub fn clear_and_disconnect(&mut self) {
        if self.last_activity.is_some()
            && let Some(transport) = self.transport.as_mut()
        {
            transport.set_timeout(DISCORD_CLEAR_TIMEOUT);
            let _ = self.set_activity(None);
        }
        self.last_activity = None;
        self.disconnect();
    }

    pub fn disconnect(&mut self) {
        if let Some(mut transport) = self.transport.take() {
            transport.close();
        }
        self.last_activity = None;
    }
}

impl Drop for DiscordIpcClient {
    fn drop(&mut self) {
        self.disconnect();
    }
}

#[cfg(unix)]
use std::io::Write;
#[cfg(unix)]
struct UnixPipeTransport {
    inner: std::os::unix::net::UnixStream,
}

#[cfg(unix)]
impl DiscordTransport for UnixPipeTransport {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        Write::write_all(&mut self.inner, bytes)
    }
    fn read_exact(&mut self, buf: &mut [u8]) -> io::Result<()> {
        Read::read_exact(&mut self.inner, buf)
    }
    fn set_timeout(&mut self, timeout: Duration) {
        let _ = self.inner.set_read_timeout(Some(timeout));
        let _ = self.inner.set_write_timeout(Some(timeout));
    }
}

#[cfg(target_os = "windows")]
mod win_pipe {
    use std::cell::UnsafeCell;
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use std::time::{Duration, Instant};

    pub(super) const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
    const ERROR_HANDLE_EOF: i32 = 38;
    const ERROR_BROKEN_PIPE: i32 = 109;
    const ERROR_IO_PENDING: i32 = 997;
    const ERROR_OPERATION_ABORTED: i32 = 995;
    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_TIMEOUT: u32 = 0x0000_0102;

    #[repr(C)]
    pub(super) struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        h_event: *mut c_void,
    }

    unsafe extern "system" {
        fn CreateEventW(
            lp_event_attributes: *const c_void,
            b_manual_reset: i32,
            b_initial_state: i32,
            lp_name: *const u16,
        ) -> *mut c_void;
        fn CloseHandle(h_object: *mut c_void) -> i32;
        fn WriteFile(
            h_file: *mut c_void,
            lp_buffer: *const u8,
            n_number_of_bytes_to_write: u32,
            lp_number_of_bytes_written: *mut u32,
            lp_overlapped: *mut Overlapped,
        ) -> i32;
        fn ReadFile(
            h_file: *mut c_void,
            lp_buffer: *mut u8,
            n_number_of_bytes_to_read: u32,
            lp_number_of_bytes_read: *mut u32,
            lp_overlapped: *mut Overlapped,
        ) -> i32;
        fn WaitForSingleObject(h_handle: *mut c_void, dw_milliseconds: u32) -> u32;
        fn CancelIoEx(h_file: *mut c_void, lp_overlapped: *mut Overlapped) -> i32;
        fn GetOverlappedResult(
            h_file: *mut c_void,
            lp_overlapped: *mut Overlapped,
            lp_number_of_bytes_transferred: *mut u32,
            b_wait: i32,
        ) -> i32;
    }

    struct EventHandle(*mut c_void);

    impl EventHandle {
        fn new_manual_reset() -> io::Result<Self> {
            // SAFETY: Creates an unnamed manual-reset initially non-signaled Win32 event.
            let handle = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(handle))
        }
    }

    impl Drop for EventHandle {
        fn drop(&mut self) {
            // SAFETY: `self.0` is an owned non-null Win32 event handle closed exactly once.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    fn remaining_wait_ms(deadline: Instant, timeout_msg: &'static str) -> io::Result<u32> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(io::ErrorKind::TimedOut, timeout_msg));
        }
        Ok(remaining.as_millis().max(1).min((u32::MAX - 1) as u128) as u32)
    }

    fn finish_overlapped(
        handle: *mut c_void,
        overlapped: *mut Overlapped,
        event: &EventHandle,
        started_ok: i32,
        wait_ms: u32,
        is_read: bool,
        timeout_msg: &'static str,
    ) -> io::Result<usize> {
        let mut transferred: u32 = 0;
        let map_eof = |err: io::Error| {
            if is_read && matches!(err.raw_os_error(), Some(ERROR_BROKEN_PIPE | ERROR_HANDLE_EOF)) {
                Ok(0)
            } else {
                Err(err)
            }
        };

        if started_ok != 0 {
            // SAFETY: `handle` is live and `overlapped` belongs to the completed operation.
            let ok = unsafe { GetOverlappedResult(handle, overlapped, &mut transferred, 1) };
            return if ok != 0 {
                Ok(transferred as usize)
            } else {
                map_eof(io::Error::last_os_error())
            };
        }

        let start_err = io::Error::last_os_error();
        if start_err.raw_os_error() != Some(ERROR_IO_PENDING) {
            return map_eof(start_err);
        }

        // SAFETY: `event.0` is a valid manual-reset event tied to `overlapped`.
        let wait = unsafe { WaitForSingleObject(event.0, wait_ms) };
        if wait == WAIT_OBJECT_0 {
            // SAFETY: Event signaled; `GetOverlappedResult` finalizes the completed operation.
            let ok = unsafe { GetOverlappedResult(handle, overlapped, &mut transferred, 1) };
            return if ok != 0 {
                Ok(transferred as usize)
            } else {
                map_eof(io::Error::last_os_error())
            };
        }

        let wait_err = if wait == WAIT_TIMEOUT {
            None
        } else {
            Some(io::Error::last_os_error())
        };

        // SAFETY: Cancels the pending IRP and waits (`bWait = 1`) so the kernel stops accessing
        // `overlapped` and the caller's slice before this function returns.
        let ok = unsafe {
            CancelIoEx(handle, overlapped);
            GetOverlappedResult(handle, overlapped, &mut transferred, 1)
        };
        if let Some(err) = wait_err {
            return Err(err);
        }
        if ok != 0 {
            return Ok(transferred as usize);
        }
        let cancel_err = io::Error::last_os_error();
        if cancel_err.raw_os_error() == Some(ERROR_OPERATION_ABORTED) {
            Err(io::Error::new(io::ErrorKind::TimedOut, timeout_msg))
        } else {
            map_eof(cancel_err)
        }
    }

    pub(super) fn write_all_timeout(
        file: &std::fs::File,
        bytes: &[u8],
        timeout: Duration,
    ) -> io::Result<()> {
        const TIMEOUT_MSG: &str = "discord named pipe write timed out";
        let deadline = Instant::now() + timeout;
        let handle = file.as_raw_handle();
        let mut written = 0usize;
        while written < bytes.len() {
            let wait_ms = remaining_wait_ms(deadline, TIMEOUT_MSG)?;
            let chunk_len = (bytes.len() - written).min(u32::MAX as usize) as u32;
            let chunk_ptr = bytes[written..].as_ptr();
            let event = EventHandle::new_manual_reset()?;
            let overlapped = UnsafeCell::new(Overlapped {
                internal: 0,
                internal_high: 0,
                offset: 0,
                offset_high: 0,
                h_event: event.0,
            });
            let raw_ov = overlapped.get();
            // SAFETY: `handle` is opened with `FILE_FLAG_OVERLAPPED`, `raw_ov` stays on stack with
            // no `&mut Overlapped` alias while the IRP is pending, `chunk_ptr` stays valid until
            // `finish_overlapped` returns, and `lpNumberOfBytesWritten` is null per Win32 docs.
            let ok = unsafe {
                WriteFile(
                    handle,
                    chunk_ptr,
                    chunk_len,
                    std::ptr::null_mut(),
                    raw_ov,
                )
            };
            let n = finish_overlapped(handle, raw_ov, &event, ok, wait_ms, false, TIMEOUT_MSG)?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "discord named pipe wrote zero bytes",
                ));
            }
            written += n;
        }
        Ok(())
    }

    pub(super) fn read_exact_timeout(
        file: &std::fs::File,
        buf: &mut [u8],
        timeout: Duration,
    ) -> io::Result<()> {
        const TIMEOUT_MSG: &str = "discord named pipe read timed out";
        let deadline = Instant::now() + timeout;
        let handle = file.as_raw_handle();
        let mut filled = 0usize;
        while filled < buf.len() {
            let wait_ms = remaining_wait_ms(deadline, TIMEOUT_MSG)?;
            let chunk_len = (buf.len() - filled).min(u32::MAX as usize) as u32;
            let chunk_ptr = buf[filled..].as_mut_ptr();
            let event = EventHandle::new_manual_reset()?;
            let overlapped = UnsafeCell::new(Overlapped {
                internal: 0,
                internal_high: 0,
                offset: 0,
                offset_high: 0,
                h_event: event.0,
            });
            let raw_ov = overlapped.get();
            // SAFETY: `handle` is opened with `FILE_FLAG_OVERLAPPED`, `raw_ov` stays on stack with
            // no `&mut Overlapped` alias while the IRP is pending, `chunk_ptr` is not accessed by
            // Rust until `finish_overlapped` returns, and `lpNumberOfBytesRead` is null.
            let ok = unsafe {
                ReadFile(
                    handle,
                    chunk_ptr,
                    chunk_len,
                    std::ptr::null_mut(),
                    raw_ov,
                )
            };
            let n = finish_overlapped(handle, raw_ov, &event, ok, wait_ms, true, TIMEOUT_MSG)?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "discord named pipe closed",
                ));
            }
            filled += n;
        }
        Ok(())
    }
}

#[cfg(target_os = "windows")]
struct WindowsPipeTransport {
    inner: std::fs::File,
    timeout: Duration,
}

#[cfg(target_os = "windows")]
impl DiscordTransport for WindowsPipeTransport {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        win_pipe::write_all_timeout(&self.inner, bytes, self.timeout)
    }

    fn read_exact(&mut self, buf: &mut [u8]) -> io::Result<()> {
        win_pipe::read_exact_timeout(&self.inner, buf, self.timeout)
    }

    fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }
}

#[cfg(target_os = "windows")]
fn open_os_transport() -> Option<Box<dyn DiscordTransport>> {
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;

    for i in 0..=9 {
        let path = format!(r"\\.\pipe\discord-ipc-{i}");
        if let Ok(file) = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(win_pipe::FILE_FLAG_OVERLAPPED)
            .open(path)
        {
            return Some(Box::new(WindowsPipeTransport {
                inner: file,
                timeout: DISCORD_IO_TIMEOUT,
            }));
        }
    }
    None
}

#[cfg(unix)]
fn open_os_transport() -> Option<Box<dyn DiscordTransport>> {
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;

    let mut dirs: Vec<PathBuf> = Vec::new();
    for env_key in ["XDG_RUNTIME_DIR", "TMPDIR"] {
        if let Some(val) = std::env::var_os(env_key)
            && !val.is_empty()
        {
            dirs.push(PathBuf::from(val));
        }
    }
    dirs.push(PathBuf::from("/tmp"));
    dirs.push(PathBuf::from("/var/run"));

    for dir in dirs {
        for i in 0..=9 {
            let path = dir.join(format!("discord-ipc-{i}"));
            if path.exists()
                && let Ok(stream) = UnixStream::connect(&path)
                && stream.set_read_timeout(Some(DISCORD_IO_TIMEOUT)).is_ok()
                && stream.set_write_timeout(Some(DISCORD_IO_TIMEOUT)).is_ok()
            {
                return Some(Box::new(UnixPipeTransport { inner: stream }));
            }
        }
    }
    None
}

#[cfg(not(any(target_os = "windows", unix)))]
fn open_os_transport() -> Option<Box<dyn DiscordTransport>> {
    None
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;
    use std::ffi::{OsStr, c_void};
    use std::fs::OpenOptions;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::sync::mpsc;
    use std::time::Instant;

    const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;
    const ERROR_PIPE_CONNECTED: i32 = 535;
    const INVALID_HANDLE_VALUE: *mut c_void = (-1isize) as *mut c_void;

    unsafe extern "system" {
        fn CreateNamedPipeW(
            lp_name: *const u16,
            dw_open_mode: u32,
            dw_pipe_mode: u32,
            n_max_instances: u32,
            n_out_buffer_size: u32,
            n_in_buffer_size: u32,
            n_default_time_out: u32,
            lp_security_attributes: *const c_void,
        ) -> *mut c_void;
        fn ConnectNamedPipe(h_named_pipe: *mut c_void, lp_overlapped: *mut c_void) -> i32;
        fn ReadFile(
            h_file: *mut c_void,
            lp_buffer: *mut u8,
            n_number_of_bytes_to_read: u32,
            lp_number_of_bytes_read: *mut u32,
            lp_overlapped: *mut win_pipe::Overlapped,
        ) -> i32;
        fn WriteFile(
            h_file: *mut c_void,
            lp_buffer: *const u8,
            n_number_of_bytes_to_write: u32,
            lp_number_of_bytes_written: *mut u32,
            lp_overlapped: *mut win_pipe::Overlapped,
        ) -> i32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
    }

    struct RawHandleGuard(*mut c_void);
    // SAFETY: Pipe handle is exclusively moved to the server thread and closed once on drop.
    unsafe impl Send for RawHandleGuard {}
    impl Drop for RawHandleGuard {
        fn drop(&mut self) {
            // SAFETY: Valid handle created by `CreateNamedPipeW`, closed once.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    fn create_test_pipe(tag: &str) -> (String, RawHandleGuard) {
        static PIPE_SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
        let pipe_name = format!(r"\\.\pipe\nuvio-discord-rpc-{tag}-{}-{seq}", std::process::id());
        let wide: Vec<u16> = OsStr::new(&pipe_name)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `wide` is null-terminated UTF-16; creates a single-instance loopback test pipe.
        let server_raw = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                0,
                1,
                64,
                64,
                0,
                std::ptr::null(),
            )
        };
        assert_ne!(server_raw, INVALID_HANDLE_VALUE);
        (pipe_name, RawHandleGuard(server_raw))
    }

    fn accept_client(server: &RawHandleGuard) {
        // SAFETY: Valid pipe handle owned by caller thread; null overlapped for blocking accept.
        let connected = unsafe { ConnectNamedPipe(server.0, std::ptr::null_mut()) };
        if connected == 0 {
            let err = io::Error::last_os_error();
            assert_eq!(err.raw_os_error(), Some(ERROR_PIPE_CONNECTED));
        }
    }

    fn open_client_pipe(pipe_name: &str, timeout: Duration) -> WindowsPipeTransport {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(win_pipe::FILE_FLAG_OVERLAPPED)
            .open(pipe_name)
            .expect("open loopback named pipe");
        WindowsPipeTransport {
            inner: file,
            timeout,
        }
    }

    #[test]
    fn windows_pipe_write_times_out_when_server_does_not_read() {
        let (pipe_name, server) = create_test_pipe("write-timeout");
        let (done_tx, done_rx) = mpsc::channel::<()>();

        let server_thread = std::thread::spawn(move || {
            let server = server;
            accept_client(&server);
            // Deliberately never read so client writes fill kernel buffer and time out.
            let _ = done_rx.recv_timeout(Duration::from_secs(5));
        });

        let mut transport = open_client_pipe(&pipe_name, Duration::from_millis(150));

        let payload = vec![0x42u8; 64 * 1024];
        let mut timed_out_elapsed = None;
        for _ in 0..32 {
            let started = Instant::now();
            if let Err(err) = transport.write_all(&payload) {
                assert_eq!(err.kind(), io::ErrorKind::TimedOut, "unexpected error: {err:?}");
                timed_out_elapsed = Some(started.elapsed());
                break;
            }
        }
        let elapsed = timed_out_elapsed.expect("expected write_all to time out on full pipe");
        assert!(elapsed < Duration::from_secs(2), "timeout took too long: {elapsed:?}");

        drop(transport);
        let _ = done_tx.send(());
        server_thread.join().unwrap();
    }

    #[test]
    fn windows_pipe_read_times_out_on_silent_server() {
        let (pipe_name, server) = create_test_pipe("read-timeout");
        let (done_tx, done_rx) = mpsc::channel::<()>();

        let server_thread = std::thread::spawn(move || {
            let server = server;
            accept_client(&server);
            let _ = done_rx.recv_timeout(Duration::from_secs(5));
        });

        let mut transport = open_client_pipe(&pipe_name, Duration::from_millis(150));
        let mut buf = [0u8; 16];
        let started = Instant::now();
        let err = transport
            .read_exact(&mut buf)
            .expect_err("expected read_exact to time out on silent server");
        let elapsed = started.elapsed();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut, "unexpected error: {err:?}");
        assert!(elapsed < Duration::from_secs(2), "timeout took too long: {elapsed:?}");

        drop(transport);
        let _ = done_tx.send(());
        server_thread.join().unwrap();
    }

    #[test]
    fn windows_pipe_read_returns_unexpected_eof_on_server_close() {
        let (pipe_name, server) = create_test_pipe("read-eof");

        let server_thread = std::thread::spawn(move || {
            let server = server;
            accept_client(&server);
            // Allow client to enter pending overlapped ReadFile before closing server end.
            std::thread::sleep(Duration::from_millis(40));
            drop(server);
        });

        let mut transport = open_client_pipe(&pipe_name, Duration::from_secs(2));
        let mut buf = [0u8; 16];
        let err = transport
            .read_exact(&mut buf)
            .expect_err("expected UnexpectedEof on closed pipe");
        assert_eq!(
            err.kind(),
            io::ErrorKind::UnexpectedEof,
            "unexpected error: {err:?}"
        );

        drop(transport);
        server_thread.join().unwrap();
    }

    #[test]
    fn windows_pipe_overlapped_write_and_read_round_trip() {
        let (pipe_name, server) = create_test_pipe("round-trip");
        let payload: Vec<u8> = (0..4096u32).map(|i| (i % 251) as u8).collect();
        let expected_len = payload.len();
        let (done_tx, done_rx) = mpsc::channel::<()>();

        let server_thread = std::thread::spawn(move || {
            let server = server;
            accept_client(&server);
            let mut echoed = vec![0u8; expected_len];
            let mut read_total = 0usize;
            while read_total < expected_len {
                let mut got: u32 = 0;
                // SAFETY: Synchronous server pipe handle is valid; slice bounds are in range.
                let ok = unsafe {
                    ReadFile(
                        server.0,
                        echoed[read_total..].as_mut_ptr(),
                        (expected_len - read_total) as u32,
                        &mut got,
                        std::ptr::null_mut(),
                    )
                };
                assert_ne!(ok, 0, "server ReadFile failed: {:?}", io::Error::last_os_error());
                assert!(got > 0, "server ReadFile hit EOF early");
                read_total += got as usize;
            }
            let mut write_total = 0usize;
            while write_total < expected_len {
                let mut put: u32 = 0;
                // SAFETY: Synchronous server pipe handle is valid; slice bounds are in range.
                let ok = unsafe {
                    WriteFile(
                        server.0,
                        echoed[write_total..].as_ptr(),
                        (expected_len - write_total) as u32,
                        &mut put,
                        std::ptr::null_mut(),
                    )
                };
                assert_ne!(ok, 0, "server WriteFile failed: {:?}", io::Error::last_os_error());
                assert!(put > 0, "server WriteFile wrote 0 bytes");
                write_total += put as usize;
            }
            let _ = done_rx.recv_timeout(Duration::from_secs(5));
        });

        let mut transport = open_client_pipe(&pipe_name, Duration::from_secs(2));
        transport.write_all(&payload).expect("overlapped write_all");
        let mut received = vec![0u8; payload.len()];
        transport
            .read_exact(&mut received)
            .expect("overlapped read_exact");
        assert_eq!(received, payload);

        drop(transport);
        let _ = done_tx.send(());
        server_thread.join().unwrap();
    }
}
