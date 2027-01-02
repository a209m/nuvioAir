use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::state::{UiResumeState, save_resume_state_atomic, validate_deep_link_url};

pub const MAX_IPC_LINE_BYTES: usize = 64 * 1024;
const MAX_IPC_ERROR_BYTES: usize = 512;
pub const HANDOFF_EXIT_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_CLIENT_TIMEOUT: Duration = Duration::from_secs(2);
#[cfg(target_os = "windows")]
const SERVER_IO_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DaemonRequest {
    Ping,
    Handoff {
        resume_state: UiResumeState,
        main_pid: u32,
    },
    Open,
    DeepLink {
        url: String,
    },
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DaemonResponse {
    Ack { ok: bool, message: String },
}

impl DaemonResponse {
    pub fn ok(message: impl Into<String>) -> Self {
        Self::Ack {
            ok: true,
            message: message.into(),
        }
    }

    pub fn err(message: impl Into<String>) -> Self {
        Self::Ack {
            ok: false,
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonEvent {
    Handoff { main_pid: u32 },
    Open,
    DeepLink(String),
    Quit,
}

#[derive(Debug)]
pub enum IpcError {
    AlreadyRunning,
    Io(io::Error),
    Protocol(String),
}

impl std::fmt::Display for IpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AlreadyRunning => f.write_str("nuvio-daemon instance already running"),
            Self::Io(err) => write!(f, "IPC I/O error: {err}"),
            Self::Protocol(msg) => write!(f, "IPC protocol error: {msg}"),
        }
    }
}

impl std::error::Error for IpcError {}

impl From<io::Error> for IpcError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

fn sanitize_endpoint_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(64));
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
            if out.len() >= 64 {
                break;
            }
        }
    }
    if out.is_empty() {
        "default".to_owned()
    } else {
        out
    }
}

fn default_user_tag() -> String {
    #[cfg(target_os = "windows")]
    if let Ok(sid) = platform::current_user_sid_string() {
        return sanitize_endpoint_id(&sid);
    }
    let raw = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "user".to_owned());
    sanitize_endpoint_id(&raw)
}

#[derive(Debug, Clone)]
pub struct IpcEndpoint {
    name: String,
    #[cfg(target_os = "windows")]
    pipe_path: String,
    #[cfg(target_os = "windows")]
    mutex_name: String,
    #[cfg(unix)]
    socket_path: std::path::PathBuf,
    #[cfg(unix)]
    lock_path: std::path::PathBuf,
}

impl IpcEndpoint {
    pub fn default_for_user() -> Self {
        Self::with_custom_name(&default_user_tag())
    }

    pub fn with_custom_name(raw_name: &str) -> Self {
        let name = sanitize_endpoint_id(raw_name);
        #[cfg(target_os = "windows")]
        {
            Self {
                pipe_path: format!(r"\\.\pipe\nuvio-air-daemon-{name}"),
                mutex_name: format!(r"Local\nuvio-air-daemon-{name}"),
                name,
            }
        }
        #[cfg(unix)]
        {
            let dir = unix_runtime_dir();
            Self {
                socket_path: dir.join(format!("{name}.sock")),
                lock_path: dir.join(format!("{name}.lock")),
                name,
            }
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    #[cfg(target_os = "windows")]
    pub fn pipe_path(&self) -> &str {
        &self.pipe_path
    }

    #[cfg(unix)]
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }
}

#[cfg(unix)]
fn unix_runtime_dir() -> std::path::PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        return xdg.join("nuvio-air");
    }
    let uid = unsafe { libc::getuid() };
    let base = std::env::var_os("TMPDIR")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join(format!("nuvio-air-{uid}"))
}

#[cfg(unix)]
fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    Ok(())
}

fn truncate_error_message(mut msg: String, max_bytes: usize) -> String {
    if msg.len() <= max_bytes {
        return msg;
    }
    let mut end = max_bytes;
    while end > 0 && !msg.is_char_boundary(end) {
        end -= 1;
    }
    msg.truncate(end);
    msg
}

fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    stop_flag: Option<&AtomicBool>,
) -> io::Result<Option<String>> {
    let mut buf = Vec::new();
    // Use fill_buf/consume instead of read_until so ErrorKind::Interrupted propagates
    // immediately on server shutdown while still retrying transient EINTR otherwise.
    loop {
        let available = match reader.fill_buf() {
            Ok(buf) => buf,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {
                if stop_flag.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
                    return Err(err);
                }
                continue;
            }
            Err(err) => return Err(err),
        };
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            break;
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if buf.len() + take > MAX_IPC_LINE_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "IPC message exceeds max line size",
                ));
            }
            buf.extend_from_slice(&available[..take]);
            reader.consume(take);
            break;
        }
        if buf.len() + available.len() > MAX_IPC_LINE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "IPC message exceeds max line size",
            ));
        }
        buf.extend_from_slice(available);
        let len = available.len();
        reader.consume(len);
    }
    let s = String::from_utf8(buf)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(Some(s))
}

fn handle_request(
    req: DaemonRequest,
    state_path: &Path,
    stop_flag: &AtomicBool,
    on_event: &(dyn Fn(DaemonEvent) + Send + Sync),
) -> DaemonResponse {
    match req {
        DaemonRequest::Ping => DaemonResponse::ok("pong"),
        DaemonRequest::Handoff {
            resume_state,
            main_pid,
        } => {
            if stop_flag.load(Ordering::Acquire) {
                return DaemonResponse::err("daemon is shutting down");
            }
            if let Err(err) = save_resume_state_atomic(state_path, &resume_state) {
                return DaemonResponse::err(format!("failed to save resume state: {err}"));
            }
            on_event(DaemonEvent::Handoff { main_pid });
            DaemonResponse::ok("handoff accepted")
        }
        DaemonRequest::Open => {
            on_event(DaemonEvent::Open);
            DaemonResponse::ok("opening")
        }
        DaemonRequest::DeepLink { url } => match validate_deep_link_url(&url) {
            Ok(valid) => {
                on_event(DaemonEvent::DeepLink(valid));
                DaemonResponse::ok("deep link accepted")
            }
            Err(err) => DaemonResponse::err(err),
        },
        DaemonRequest::Quit => {
            stop_flag.store(true, Ordering::SeqCst);
            on_event(DaemonEvent::Quit);
            DaemonResponse::ok("quitting")
        }
    }
}

fn serve_stream<S: io::Read + io::Write>(
    stream: S,
    state_path: &Path,
    stop_flag: &AtomicBool,
    on_event: &(dyn Fn(DaemonEvent) + Send + Sync),
) {
    let mut reader = BufReader::new(stream);
    let line = match read_bounded_line(&mut reader, Some(stop_flag)) {
        Ok(Some(l)) => l,
        Ok(None) => return,
        Err(err) => {
            if matches!(
                err.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) {
                return;
            }
            let mut w = reader.into_inner();
            let msg = truncate_error_message(err.to_string(), MAX_IPC_ERROR_BYTES);
            let _ = write_json_line(&mut w, &DaemonResponse::err(msg));
            return;
        }
    };
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return;
    }
    let response = match serde_json::from_str::<DaemonRequest>(trimmed) {
        Ok(req) => handle_request(req, state_path, stop_flag, on_event),
        Err(err) => DaemonResponse::err(truncate_error_message(
            format!("invalid request: {err}"),
            MAX_IPC_ERROR_BYTES,
        )),
    };
    let mut writer = reader.into_inner();
    let _ = write_json_line(&mut writer, &response);
}

fn write_json_line<W: Write, T: Serialize>(writer: &mut W, value: &T) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(value)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    bytes.push(b'\n');
    writer.write_all(&bytes)?;
    writer.flush()
}

pub fn send_request(endpoint: &IpcEndpoint, req: &DaemonRequest) -> Result<DaemonResponse, IpcError> {
    send_request_with_timeout(endpoint, req, DEFAULT_CLIENT_TIMEOUT)
}

#[cfg(target_os = "windows")]
mod platform {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use std::time::Instant;

    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, ERROR_BROKEN_PIPE, ERROR_HANDLE_EOF,
        ERROR_INVALID_PARAMETER, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_OPERATION_ABORTED,
        ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, GetLastError, HANDLE,
        INVALID_HANDLE_VALUE, LocalFree, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{
        GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
        TokenUser,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_GENERIC_READ,
        FILE_GENERIC_WRITE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, SYNCHRONIZE, WriteFile,
    };
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
        PIPE_TYPE_BYTE, PIPE_WAIT, WaitNamedPipeW,
    };
    use windows_sys::Win32::System::Threading::{
        CreateEventW, CreateMutexW, GetCurrentProcess, OpenProcess, OpenProcessToken, ResetEvent,
        WaitForSingleObject,
    };

    const OVERLAPPED_WAIT_SLICE_MS: u32 = 50;
    const ACK_DRAIN_GRACE: Duration = Duration::from_millis(50);

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    struct LocalSd(PSECURITY_DESCRIPTOR);
    impl Drop for LocalSd {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    LocalFree(self.0);
                }
            }
        }
    }

    /// Queries the current process token user SID string (e.g. `S-1-5-21-...`).
    pub fn current_user_sid_string() -> Result<String, io::Error> {
        unsafe {
            let mut token: HANDLE = ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut needed = 0u32;
            GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed);
            if needed == 0 {
                let err = io::Error::last_os_error();
                CloseHandle(token);
                return Err(err);
            }
            let mut buf = vec![0u8; needed as usize];
            let ok = GetTokenInformation(
                token,
                TokenUser,
                buf.as_mut_ptr().cast(),
                needed,
                &mut needed,
            );
            CloseHandle(token);
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            let token_user = &*(buf.as_ptr().cast::<TOKEN_USER>());
            let mut sid_wstr: *mut u16 = ptr::null_mut();
            if ConvertSidToStringSidW(token_user.User.Sid, &mut sid_wstr) == 0 || sid_wstr.is_null()
            {
                return Err(io::Error::last_os_error());
            }
            let mut len = 0usize;
            while *sid_wstr.add(len) != 0 {
                len += 1;
            }
            let sid_str = String::from_utf16_lossy(std::slice::from_raw_parts(sid_wstr, len));
            LocalFree(sid_wstr.cast());
            Ok(sid_str)
        }
    }

    /// Builds a protected DACL granting full access exclusively to the current user SID.
    fn current_user_dacl_sd() -> Result<LocalSd, io::Error> {
        let sid_str = current_user_sid_string()?;
        unsafe {
            let sddl = to_wide(&format!("D:P(A;;GA;;;{sid_str})"));
            let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                ptr::null_mut(),
            ) == 0
                || sd.is_null()
            {
                return Err(io::Error::last_os_error());
            }
            Ok(LocalSd(sd))
        }
    }

    pub struct SingleInstanceGuard {
        handle: HANDLE,
    }

    // Kernel mutex handle lifetime is process-scoped and safe to drop from any thread.
    unsafe impl Send for SingleInstanceGuard {}
    unsafe impl Sync for SingleInstanceGuard {}

    impl SingleInstanceGuard {
        pub fn acquire(endpoint: &IpcEndpoint) -> Result<Self, IpcError> {
            let wide = to_wide(&endpoint.mutex_name);
            unsafe {
                let handle = CreateMutexW(ptr::null(), 0, wide.as_ptr());
                if handle.is_null() {
                    return Err(IpcError::Io(io::Error::last_os_error()));
                }
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    CloseHandle(handle);
                    return Err(IpcError::AlreadyRunning);
                }
                Ok(Self { handle })
            }
        }
    }

    impl Drop for SingleInstanceGuard {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe {
                    CloseHandle(self.handle);
                }
            }
        }
    }

    struct OwnedHandle(HANDLE);

    impl OwnedHandle {
        fn is_valid(handle: HANDLE) -> bool {
            !handle.is_null() && handle != INVALID_HANDLE_VALUE
        }

        fn raw(&self) -> HANDLE {
            self.0
        }
    }

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if Self::is_valid(self.0) {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    fn is_pipe_eof(err: &io::Error) -> bool {
        matches!(
            err.raw_os_error().map(|code| code as u32),
            Some(ERROR_BROKEN_PIPE | ERROR_NO_DATA | ERROR_HANDLE_EOF)
        )
    }

    fn prepare_overlapped(event: HANDLE) -> io::Result<OVERLAPPED> {
        if unsafe { ResetEvent(event) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        ov.hEvent = event;
        Ok(ov)
    }

    fn finish_cancelled_overlapped(
        pipe: HANDLE,
        ov: &mut OVERLAPPED,
        wait_err: io::Error,
    ) -> io::Result<u32> {
        unsafe {
            // Always cancel and wait synchronously before `ov` or caller buffers leave scope.
            let _ = CancelIoEx(pipe, ov);
            let mut transferred = 0u32;
            if GetOverlappedResult(pipe, ov, &mut transferred, 1) != 0 {
                return Ok(transferred);
            }
            let err = GetLastError();
            if err == ERROR_OPERATION_ABORTED {
                return Err(wait_err);
            }
            Err(io::Error::from_raw_os_error(err as i32))
        }
    }

    fn wait_overlapped(
        pipe: HANDLE,
        event: HANDLE,
        ov: &mut OVERLAPPED,
        deadline: Option<Instant>,
        stop_flag: Option<&AtomicBool>,
    ) -> io::Result<u32> {
        loop {
            if stop_flag.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
                let err = io::Error::new(io::ErrorKind::Interrupted, "IPC server stopping");
                return finish_cancelled_overlapped(pipe, ov, err);
            }
            let slice_ms = match deadline {
                Some(dl) => {
                    let remaining = dl.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        let err = io::Error::new(io::ErrorKind::TimedOut, "IPC pipe I/O timed out");
                        return finish_cancelled_overlapped(pipe, ov, err);
                    }
                    (remaining.as_millis().min(OVERLAPPED_WAIT_SLICE_MS as u128) as u32).max(1)
                }
                None => OVERLAPPED_WAIT_SLICE_MS,
            };
            let wait_res = unsafe { WaitForSingleObject(event, slice_ms) };
            if wait_res == WAIT_OBJECT_0 {
                let mut transferred = 0u32;
                if unsafe { GetOverlappedResult(pipe, ov, &mut transferred, 0) } != 0 {
                    return Ok(transferred);
                }
                return Err(io::Error::last_os_error());
            }
            if wait_res != WAIT_TIMEOUT {
                let err = io::Error::last_os_error();
                return finish_cancelled_overlapped(pipe, ov, err);
            }
        }
    }

    fn complete_immediate_overlapped(pipe: HANDLE, ov: &OVERLAPPED) -> io::Result<u32> {
        let mut transferred = 0u32;
        if unsafe { GetOverlappedResult(pipe, ov, &mut transferred, 0) } != 0 {
            Ok(transferred)
        } else {
            Err(io::Error::last_os_error())
        }
    }

    fn connect_named_pipe_overlapped(
        pipe: HANDLE,
        event: HANDLE,
        stop_flag: &AtomicBool,
    ) -> io::Result<bool> {
        let mut ov = prepare_overlapped(event)?;
        if unsafe { ConnectNamedPipe(pipe, &mut ov) } != 0 {
            return Ok(true);
        }
        match unsafe { GetLastError() } {
            ERROR_PIPE_CONNECTED => Ok(true),
            ERROR_IO_PENDING => match wait_overlapped(pipe, event, &mut ov, None, Some(stop_flag)) {
                Ok(_) => Ok(true),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => Ok(false),
                Err(err) => Err(err),
            },
            other => Err(io::Error::from_raw_os_error(other as i32)),
        }
    }

    fn check_pre_io(deadline: Instant, stop_flag: Option<&AtomicBool>) -> io::Result<()> {
        if stop_flag.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "IPC server stopping",
            ));
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "IPC pipe I/O timed out",
            ));
        }
        Ok(())
    }

    fn read_pipe_overlapped(
        pipe: HANDLE,
        event: HANDLE,
        buf: &mut [u8],
        deadline: Instant,
        stop_flag: Option<&AtomicBool>,
    ) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        check_pre_io(deadline, stop_flag)?;
        let mut ov = prepare_overlapped(event)?;
        let len = buf.len().min(u32::MAX as usize) as u32;
        let ok = unsafe { ReadFile(pipe, buf.as_mut_ptr(), len, ptr::null_mut(), &mut ov) };
        let res = if ok != 0 {
            complete_immediate_overlapped(pipe, &ov)
        } else {
            let err = unsafe { GetLastError() };
            if err == ERROR_IO_PENDING {
                wait_overlapped(pipe, event, &mut ov, Some(deadline), stop_flag)
            } else {
                Err(io::Error::from_raw_os_error(err as i32))
            }
        };
        match res {
            Ok(n) => Ok(n as usize),
            Err(err) if is_pipe_eof(&err) => Ok(0),
            Err(err) => Err(err),
        }
    }

    fn write_pipe_overlapped(
        pipe: HANDLE,
        event: HANDLE,
        buf: &[u8],
        deadline: Instant,
    ) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        // Do not abort writes on `stop_flag`: `DaemonRequest::Quit` sets `stop_flag`
        // before sending its ACK, and `deadline` bounds stalled-reader writes.
        check_pre_io(deadline, None)?;
        let mut ov = prepare_overlapped(event)?;
        let len = buf.len().min(u32::MAX as usize) as u32;
        let ok = unsafe { WriteFile(pipe, buf.as_ptr(), len, ptr::null_mut(), &mut ov) };
        let res = if ok != 0 {
            complete_immediate_overlapped(pipe, &ov)
        } else {
            let err = unsafe { GetLastError() };
            if err == ERROR_IO_PENDING {
                wait_overlapped(pipe, event, &mut ov, Some(deadline), None)
            } else {
                Err(io::Error::from_raw_os_error(err as i32))
            }
        };
        res.map(|n| n as usize)
    }

    struct NonClosingPipe<'a> {
        pipe: HANDLE,
        event: HANDLE,
        read_deadline: Instant,
        write_timeout: Duration,
        write_deadline: Option<Instant>,
        stop_flag: &'a AtomicBool,
    }

    impl io::Read for NonClosingPipe<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            read_pipe_overlapped(
                self.pipe,
                self.event,
                buf,
                self.read_deadline,
                Some(self.stop_flag),
            )
        }
    }

    impl io::Write for NonClosingPipe<'_> {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let deadline = *self
                .write_deadline
                .get_or_insert_with(|| Instant::now() + self.write_timeout);
            write_pipe_overlapped(self.pipe, self.event, buf, deadline)
        }

        fn flush(&mut self) -> io::Result<()> {
            // Avoid blocking `FlushFileBuffers` on a single-instance pipe server:
            // probe briefly via an overlapped read so legitimate clients read the
            // ACK and close (<1 ms via ERROR_BROKEN_PIPE), while non-reading
            // clients time out after ACK_DRAIN_GRACE and get disconnected.
            let mut probe = [0u8; 1];
            let _ = read_pipe_overlapped(
                self.pipe,
                self.event,
                &mut probe,
                Instant::now() + ACK_DRAIN_GRACE,
                None,
            );
            Ok(())
        }
    }

    struct OverlappedClientPipe {
        // Drop `pipe` before `event` so the kernel handle closes before its wait event.
        pipe: OwnedHandle,
        event: OwnedHandle,
        deadline: Instant,
    }

    impl io::Read for OverlappedClientPipe {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            read_pipe_overlapped(self.pipe.raw(), self.event.raw(), buf, self.deadline, None)
        }
    }

    impl io::Write for OverlappedClientPipe {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            write_pipe_overlapped(self.pipe.raw(), self.event.raw(), buf, self.deadline)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    pub fn bind_and_run_server<F>(
        endpoint: &IpcEndpoint,
        state_path: &Path,
        stop_flag: Arc<AtomicBool>,
        ready_tx: Option<std::sync::mpsc::Sender<Result<(), String>>>,
        on_event: F,
    ) -> Result<(), IpcError>
    where
        F: Fn(DaemonEvent) + Send + Sync,
    {
        let sd = match current_user_dacl_sd() {
            Ok(s) => s,
            Err(err) => {
                if let Some(tx) = ready_tx {
                    let _ = tx.send(Err(err.to_string()));
                }
                return Err(IpcError::Io(err));
            }
        };
        let event_raw = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if !OwnedHandle::is_valid(event_raw) {
            let err = io::Error::last_os_error();
            if let Some(tx) = ready_tx {
                let _ = tx.send(Err(err.to_string()));
            }
            return Err(IpcError::Io(err));
        }
        let event = OwnedHandle(event_raw);

        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: 0,
        };
        let pipe_w = to_wide(&endpoint.pipe_path);
        let pipe_raw = unsafe {
            CreateNamedPipeW(
                pipe_w.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                1,
                MAX_IPC_LINE_BYTES as u32,
                MAX_IPC_LINE_BYTES as u32,
                2000,
                &sa,
            )
        };
        if !OwnedHandle::is_valid(pipe_raw) {
            let err = io::Error::last_os_error();
            if let Some(tx) = ready_tx {
                let _ = tx.send(Err(err.to_string()));
            }
            return Err(IpcError::Io(err));
        }
        let pipe = OwnedHandle(pipe_raw);

        if let Some(tx) = ready_tx {
            let _ = tx.send(Ok(()));
        }

        while !stop_flag.load(Ordering::SeqCst) {
            match connect_named_pipe_overlapped(pipe.raw(), event.raw(), &stop_flag) {
                Ok(true) => {}
                Ok(false) => break,
                Err(_) => {
                    if stop_flag.load(Ordering::SeqCst) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                }
            }
            if !stop_flag.load(Ordering::SeqCst) {
                let stream = NonClosingPipe {
                    pipe: pipe.raw(),
                    event: event.raw(),
                    read_deadline: Instant::now() + SERVER_IO_TIMEOUT,
                    write_timeout: SERVER_IO_TIMEOUT,
                    write_deadline: None,
                    stop_flag: &stop_flag,
                };
                serve_stream(stream, state_path, &stop_flag, &on_event);
            }
            if unsafe { DisconnectNamedPipe(pipe.raw()) } == 0 {
                let err = unsafe { GetLastError() };
                if err != ERROR_PIPE_NOT_CONNECTED {
                    tracing::warn!(
                        error = %io::Error::from_raw_os_error(err as i32),
                        "DisconnectNamedPipe failed"
                    );
                }
            }
        }

        Ok(())
    }

    pub fn send_request_with_timeout(
        endpoint: &IpcEndpoint,
        req: &DaemonRequest,
        timeout: Duration,
    ) -> Result<DaemonResponse, IpcError> {
        let pipe_w = to_wide(&endpoint.pipe_path);
        let deadline = Instant::now() + timeout;
        let handle = loop {
            if Instant::now() >= deadline {
                return Err(IpcError::Io(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out waiting for named pipe",
                )));
            }
            let h = unsafe {
                CreateFileW(
                    pipe_w.as_ptr(),
                    FILE_GENERIC_READ | FILE_GENERIC_WRITE,
                    0,
                    ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED,
                    ptr::null_mut(),
                )
            };
            if OwnedHandle::is_valid(h) {
                break h;
            }
            let err = unsafe { GetLastError() };
            if err == ERROR_PIPE_BUSY {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(IpcError::Io(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "timed out waiting for busy named pipe",
                    )));
                }
                let wait_ms = remaining.as_millis().min(200) as u32;
                unsafe {
                    let _ = WaitNamedPipeW(pipe_w.as_ptr(), wait_ms.max(1));
                }
                continue;
            }
            return Err(IpcError::Io(io::Error::from_raw_os_error(err as i32)));
        };

        let pipe = OwnedHandle(handle);
        if Instant::now() >= deadline {
            return Err(IpcError::Io(io::Error::new(
                io::ErrorKind::TimedOut,
                "IPC pipe I/O timed out",
            )));
        }
        let event_raw = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if !OwnedHandle::is_valid(event_raw) {
            return Err(IpcError::Io(io::Error::last_os_error()));
        }
        let event = OwnedHandle(event_raw);

        let mut client_pipe = OverlappedClientPipe {
            pipe,
            event,
            deadline,
        };
        write_json_line(&mut client_pipe, req)?;
        let mut reader = BufReader::new(client_pipe);
        let line = read_bounded_line(&mut reader, None)?
            .ok_or_else(|| IpcError::Protocol("daemon closed pipe without response".to_owned()))?;
        serde_json::from_str::<DaemonResponse>(line.trim())
            .map_err(|e| IpcError::Protocol(format!("invalid daemon response: {e}")))
    }

    pub fn wake_server(endpoint: &IpcEndpoint) {
        let _ = send_request_with_timeout(
            endpoint,
            &DaemonRequest::Ping,
            Duration::from_millis(150),
        );
    }

    pub fn wait_for_pid_exit(pid: u32, timeout: Duration) -> bool {
        if pid == 0 {
            return true;
        }
        unsafe {
            let handle = OpenProcess(SYNCHRONIZE, 0, pid);
            if handle.is_null() {
                return GetLastError() == ERROR_INVALID_PARAMETER;
            }
            let wait_ms = timeout.as_millis().min((u32::MAX - 1) as u128) as u32;
            let res = WaitForSingleObject(handle, wait_ms);
            CloseHandle(handle);
            res == WAIT_OBJECT_0
        }
    }
}

#[cfg(unix)]
mod platform {
    use super::*;
    use std::fs::{File, OpenOptions};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::io::AsRawFd;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::time::Instant;

    pub struct SingleInstanceGuard {
        _file: File,
    }

    impl SingleInstanceGuard {
        pub fn acquire(endpoint: &IpcEndpoint) -> Result<Self, IpcError> {
            let dir = endpoint
                .lock_path
                .parent()
                .ok_or_else(|| IpcError::Protocol("lock path has no parent".to_owned()))?;
            ensure_private_dir(dir)?;
            let file = OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .open(&endpoint.lock_path)?;
            let _ = std::fs::set_permissions(
                &endpoint.lock_path,
                std::fs::Permissions::from_mode(0o600),
            );
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc != 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EWOULDBLOCK)
                    || err.raw_os_error() == Some(libc::EAGAIN)
                {
                    return Err(IpcError::AlreadyRunning);
                }
                return Err(IpcError::Io(err));
            }
            Ok(Self { _file: file })
        }
    }

    pub fn bind_and_run_server<F>(
        endpoint: &IpcEndpoint,
        state_path: &Path,
        stop_flag: Arc<AtomicBool>,
        ready_tx: Option<std::sync::mpsc::Sender<Result<(), String>>>,
        on_event: F,
    ) -> Result<(), IpcError>
    where
        F: Fn(DaemonEvent) + Send + Sync,
    {
        let dir = endpoint
            .socket_path
            .parent()
            .ok_or_else(|| IpcError::Protocol("socket path has no parent".to_owned()))?;
        if let Err(err) = ensure_private_dir(dir) {
            if let Some(tx) = ready_tx {
                let _ = tx.send(Err(err.to_string()));
            }
            return Err(IpcError::Io(err));
        }

        // Callers must hold `SingleInstanceGuard` (`flock`) before probing/unlinking
        // stale sockets so concurrent launches cannot unlink a live bound inode.
        if endpoint.socket_path.exists() {
            match UnixStream::connect(&endpoint.socket_path) {
                Ok(_) => {
                    let msg = "active daemon already bound to socket".to_owned();
                    if let Some(tx) = ready_tx {
                        let _ = tx.send(Err(msg));
                    }
                    return Err(IpcError::AlreadyRunning);
                }
                Err(_) => {
                    let _ = std::fs::remove_file(&endpoint.socket_path);
                }
            }
        }

        let listener = match UnixListener::bind(&endpoint.socket_path) {
            Ok(l) => l,
            Err(err) => {
                if let Some(tx) = ready_tx {
                    let _ = tx.send(Err(err.to_string()));
                }
                return Err(IpcError::Io(err));
            }
        };
        if let Err(err) = std::fs::set_permissions(
            &endpoint.socket_path,
            std::fs::Permissions::from_mode(0o600),
        ) {
            let _ = std::fs::remove_file(&endpoint.socket_path);
            if let Some(tx) = ready_tx {
                let _ = tx.send(Err(err.to_string()));
            }
            return Err(IpcError::Io(err));
        }

        if let Some(tx) = ready_tx {
            let _ = tx.send(Ok(()));
        }

        while !stop_flag.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((stream, _)) => {
                    if stop_flag.load(Ordering::SeqCst) {
                        break;
                    }
                    let _ = stream.set_read_timeout(Some(DEFAULT_CLIENT_TIMEOUT));
                    let _ = stream.set_write_timeout(Some(DEFAULT_CLIENT_TIMEOUT));
                    serve_stream(stream, state_path, &stop_flag, &on_event);
                }
                Err(err) => {
                    if stop_flag.load(Ordering::SeqCst) {
                        break;
                    }
                    tracing::debug!(%err, "unix socket accept error");
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }

        let _ = std::fs::remove_file(&endpoint.socket_path);
        Ok(())
    }

    pub fn send_request_with_timeout(
        endpoint: &IpcEndpoint,
        req: &DaemonRequest,
        timeout: Duration,
    ) -> Result<DaemonResponse, IpcError> {
        let mut stream = UnixStream::connect(&endpoint.socket_path)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        write_json_line(&mut stream, req)?;
        let mut reader = BufReader::new(stream);
        let line = read_bounded_line(&mut reader, None)?
            .ok_or_else(|| IpcError::Protocol("daemon closed socket without response".to_owned()))?;
        serde_json::from_str::<DaemonResponse>(line.trim())
            .map_err(|e| IpcError::Protocol(format!("invalid daemon response: {e}")))
    }

    pub fn wake_server(endpoint: &IpcEndpoint) {
        let _ = send_request_with_timeout(
            endpoint,
            &DaemonRequest::Ping,
            Duration::from_millis(150),
        );
    }

    pub fn wait_for_pid_exit(pid: u32, timeout: Duration) -> bool {
        let Ok(raw_pid) = libc::pid_t::try_from(pid) else {
            return true;
        };
        if raw_pid <= 0 {
            return true;
        }
        let deadline = Instant::now() + timeout;
        loop {
            let rc = unsafe { libc::kill(raw_pid, 0) };
            if rc != 0 {
                let err = io::Error::last_os_error();
                if matches!(err.raw_os_error(), Some(libc::ESRCH | libc::EINVAL)) {
                    return true;
                }
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

pub use platform::{SingleInstanceGuard, bind_and_run_server, send_request_with_timeout, wait_for_pid_exit, wake_server};

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicU64;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    fn unique_endpoint(tag: &str) -> IpcEndpoint {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        IpcEndpoint::with_custom_name(&format!("test-{tag}-{}-{seq}", std::process::id()))
    }

    #[test]
    fn single_instance_lock_blocks_second_acquire_and_releases_on_drop() {
        let ep = unique_endpoint("lock");
        let first = SingleInstanceGuard::acquire(&ep).expect("first lock succeeds");
        assert!(matches!(
            SingleInstanceGuard::acquire(&ep),
            Err(IpcError::AlreadyRunning)
        ));
        drop(first);
        let third = SingleInstanceGuard::acquire(&ep).expect("lock succeeds after drop");
        drop(third);
    }

    #[test]
    fn ipc_round_trip_handles_ping_handoff_deeplink_open_and_quit() {
        let ep = unique_endpoint("roundtrip");
        let tmp_dir = std::env::temp_dir().join(format!(
            "nuvio-daemon-ipc-test-{}-{}",
            std::process::id(),
            TEST_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let state_path = crate::state::resume_state_path(&tmp_dir);

        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let events: Arc<Mutex<Vec<DaemonEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let events_srv = Arc::clone(&events);
        let ep_srv = ep.clone();
        let state_srv = state_path.clone();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();

        let server = std::thread::spawn(move || {
            bind_and_run_server(&ep_srv, &state_srv, stop_srv, Some(ready_tx), move |ev| {
                events_srv.lock().unwrap().push(ev);
            })
        });
        ready_rx.recv().unwrap().unwrap();

        // Ping
        assert_eq!(
            send_request(&ep, &DaemonRequest::Ping).unwrap(),
            DaemonResponse::ok("pong")
        );

        // Handoff writes state atomically before ACK
        let resume = UiResumeState {
            route: "/library".to_owned(),
            profile_index: 2,
            scroll_anchor: 128.0,
            updated_at_ms: crate::state::now_epoch_ms(),
        };
        assert_eq!(
            send_request(
                &ep,
                &DaemonRequest::Handoff {
                    resume_state: resume.clone(),
                    main_pid: 4242,
                },
            )
            .unwrap(),
            DaemonResponse::ok("handoff accepted")
        );
        assert_eq!(
            crate::state::load_resume_state(&state_path, crate::state::now_epoch_ms()),
            Some(resume)
        );

        // Valid deep link accepted; invalid rejected without emitting event
        assert_eq!(
            send_request(
                &ep,
                &DaemonRequest::DeepLink {
                    url: "nuvio://party/NUV234".to_owned(),
                },
            )
            .unwrap(),
            DaemonResponse::ok("deep link accepted")
        );
        let bad = send_request(
            &ep,
            &DaemonRequest::DeepLink {
                url: "https://evil.example/payload".to_owned(),
            },
        )
        .unwrap();
        assert!(matches!(bad, DaemonResponse::Ack { ok: false, .. }));

        // Open
        assert_eq!(
            send_request(&ep, &DaemonRequest::Open).unwrap(),
            DaemonResponse::ok("opening")
        );

        // Quit stops loop cleanly
        assert_eq!(
            send_request(&ep, &DaemonRequest::Quit).unwrap(),
            DaemonResponse::ok("quitting")
        );

        server.join().unwrap().unwrap();
        let recorded = events.lock().unwrap().clone();
        assert_eq!(
            recorded,
            vec![
                DaemonEvent::Handoff { main_pid: 4242 },
                DaemonEvent::DeepLink("nuvio://party/NUV234".to_owned()),
                DaemonEvent::Open,
                DaemonEvent::Quit,
            ]
        );

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn handle_request_rejects_handoff_when_stop_flag_is_set() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "nuvio-daemon-stop-handoff-test-{}-{}",
            std::process::id(),
            TEST_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let state_path = crate::state::resume_state_path(&tmp_dir);
        let stop = AtomicBool::new(true);
        let events: Mutex<Vec<DaemonEvent>> = Mutex::new(Vec::new());
        let resp = handle_request(
            DaemonRequest::Handoff {
                resume_state: UiResumeState {
                    route: "/library".to_owned(),
                    profile_index: 1,
                    scroll_anchor: 0.0,
                    updated_at_ms: crate::state::now_epoch_ms(),
                },
                main_pid: 1234,
            },
            &state_path,
            &stop,
            &|ev| events.lock().unwrap().push(ev),
        );
        assert!(matches!(resp, DaemonResponse::Ack { ok: false, .. }));
        assert!(events.lock().unwrap().is_empty());
        assert!(!state_path.exists());
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    struct ScriptedReader {
        chunks: Vec<io::Result<Vec<u8>>>,
        idx: usize,
        buf: Vec<u8>,
        pos: usize,
    }

    impl ScriptedReader {
        fn new(chunks: Vec<io::Result<Vec<u8>>>) -> Self {
            Self {
                chunks,
                idx: 0,
                buf: Vec::new(),
                pos: 0,
            }
        }
    }

    impl io::Read for ScriptedReader {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            let reader = self;
            let avail = reader.fill_buf()?;
            if avail.is_empty() {
                return Ok(0);
            }
            let n = avail.len().min(out.len());
            out[..n].copy_from_slice(&avail[..n]);
            reader.consume(n);
            Ok(n)
        }
    }

    impl BufRead for ScriptedReader {
        fn fill_buf(&mut self) -> io::Result<&[u8]> {
            if self.pos < self.buf.len() {
                return Ok(&self.buf[self.pos..]);
            }
            if self.idx >= self.chunks.len() {
                return Ok(&[]);
            }
            let item = std::mem::replace(&mut self.chunks[self.idx], Ok(Vec::new()));
            self.idx += 1;
            match item {
                Ok(data) => {
                    self.buf = data;
                    self.pos = 0;
                    Ok(&self.buf)
                }
                Err(err) => Err(err),
            }
        }

        fn consume(&mut self, amt: usize) {
            self.pos = (self.pos + amt).min(self.buf.len());
        }
    }

    #[test]
    fn read_bounded_line_covers_limits_chunks_eof_utf8_and_interrupted() {
        // Exact limit with trailing LF
        let mut exact = vec![b'a'; MAX_IPC_LINE_BYTES - 1];
        exact.push(b'\n');
        let mut r_exact = BufReader::new(&exact[..]);
        assert_eq!(
            read_bounded_line(&mut r_exact, None).unwrap().unwrap().len(),
            MAX_IPC_LINE_BYTES
        );

        // One byte over limit rejected
        let mut over = vec![b'a'; MAX_IPC_LINE_BYTES];
        over.push(b'\n');
        let mut r_over = BufReader::new(&over[..]);
        assert_eq!(
            read_bounded_line(&mut r_over, None).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        // Multi-chunk line, EOF without LF, empty stream, invalid UTF-8
        let mut r_multi = ScriptedReader::new(vec![
            Ok(b"{\"type\":".to_vec()),
            Ok(b"\"ping\"}\n".to_vec()),
        ]);
        assert_eq!(
            read_bounded_line(&mut r_multi, None).unwrap().as_deref(),
            Some("{\"type\":\"ping\"}\n")
        );

        let mut r_eof = BufReader::new(&b"no-newline"[..]);
        assert_eq!(
            read_bounded_line(&mut r_eof, None).unwrap().as_deref(),
            Some("no-newline")
        );

        let mut r_empty = BufReader::new(&b""[..]);
        assert_eq!(read_bounded_line(&mut r_empty, None).unwrap(), None);

        let mut r_utf8 = BufReader::new(&[0xffu8, b'\n'][..]);
        assert_eq!(
            read_bounded_line(&mut r_utf8, None).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        // EINTR retries when stop_flag is None or false
        let mut r_retry_none = ScriptedReader::new(vec![
            Err(io::Error::new(io::ErrorKind::Interrupted, "eintr")),
            Ok(b"ok\n".to_vec()),
        ]);
        assert_eq!(
            read_bounded_line(&mut r_retry_none, None).unwrap().as_deref(),
            Some("ok\n")
        );

        let stop_false = AtomicBool::new(false);
        let mut r_retry_false = ScriptedReader::new(vec![
            Err(io::Error::new(io::ErrorKind::Interrupted, "eintr")),
            Ok(b"ok\n".to_vec()),
        ]);
        assert_eq!(
            read_bounded_line(&mut r_retry_false, Some(&stop_false))
                .unwrap()
                .as_deref(),
            Some("ok\n")
        );

        // Interrupted aborts immediately when stop_flag is true
        let stop_true = AtomicBool::new(true);
        let mut r_stop = ScriptedReader::new(vec![
            Err(io::Error::new(io::ErrorKind::Interrupted, "stop")),
            Ok(b"never\n".to_vec()),
        ]);
        assert_eq!(
            read_bounded_line(&mut r_stop, Some(&stop_true))
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );

        // UTF-8 safe error truncation
        let long_utf8 = "é".repeat(400);
        let truncated = truncate_error_message(long_utf8, MAX_IPC_ERROR_BYTES);
        assert!(truncated.len() <= MAX_IPC_ERROR_BYTES);
        assert!(truncated.ends_with('é'));
    }
}

#[cfg(all(test, target_os = "windows"))]
mod windows_tests {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use std::sync::atomic::AtomicU64;
    use std::time::Instant;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, GetLastError, HANDLE,
        INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_GENERIC_READ,
        FILE_GENERIC_WRITE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, WriteFile,
    };
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT,
    };
    use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

    static WIN_TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    struct TestPipeClient(HANDLE);

    impl Drop for TestPipeClient {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    fn connect_raw_pipe(pipe_path: &str) -> TestPipeClient {
        let wide: Vec<u16> = OsStr::new(pipe_path)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_GENERIC_READ | FILE_GENERIC_WRITE,
                0,
                ptr::null(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            )
        };
        assert!(
            !handle.is_null() && handle != INVALID_HANDLE_VALUE,
            "CreateFileW failed: {}",
            io::Error::last_os_error()
        );
        TestPipeClient(handle)
    }

    fn spawn_server(
        tag: &str,
    ) -> (
        IpcEndpoint,
        Arc<AtomicBool>,
        std::thread::JoinHandle<Result<(), IpcError>>,
        std::path::PathBuf,
    ) {
        let seq = WIN_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let ep = IpcEndpoint::with_custom_name(&format!("wintest-{tag}-{}-{seq}", std::process::id()));
        let tmp_dir = std::env::temp_dir().join(format!(
            "nuvio-daemon-win-ipc-{tag}-{}-{seq}",
            std::process::id()
        ));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let state_path = crate::state::resume_state_path(&tmp_dir);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let ep_srv = ep.clone();
        let state_srv = state_path.clone();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            bind_and_run_server(&ep_srv, &state_srv, stop_srv, Some(ready_tx), |_| {})
        });
        ready_rx.recv().unwrap().unwrap();
        (ep, stop, server, tmp_dir)
    }

    #[test]
    fn windows_silent_stalled_client_times_out_and_allows_subsequent_ping() {
        let (ep, stop, server, tmp_dir) = spawn_server("silent");
        let stalled = connect_raw_pipe(ep.pipe_path());
        std::thread::sleep(Duration::from_millis(30));

        // Keep stalled handle open while verifying a legitimate Ping recovers cleanly.
        let resp = send_request(&ep, &DaemonRequest::Ping).unwrap();
        assert_eq!(resp, DaemonResponse::ok("pong"));

        drop(stalled);
        stop.store(true, Ordering::SeqCst);
        server.join().unwrap().unwrap();
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn windows_partial_line_stalled_client_times_out_and_allows_subsequent_ping() {
        let (ep, stop, server, tmp_dir) = spawn_server("partial");
        let stalled = connect_raw_pipe(ep.pipe_path());
        let partial = br#"{"type":"ping""#;
        let mut written = 0u32;
        let ok = unsafe {
            WriteFile(
                stalled.0,
                partial.as_ptr(),
                partial.len() as u32,
                &mut written,
                ptr::null_mut(),
            )
        };
        assert_ne!(ok, 0, "WriteFile failed: {}", io::Error::last_os_error());
        assert_eq!(written as usize, partial.len());
        std::thread::sleep(Duration::from_millis(30));

        // Keep stalled handle open while verifying a legitimate Ping recovers cleanly.
        let resp = send_request(&ep, &DaemonRequest::Ping).unwrap();
        assert_eq!(resp, DaemonResponse::ok("pong"));

        drop(stalled);
        stop.store(true, Ordering::SeqCst);
        server.join().unwrap().unwrap();
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn windows_stop_flag_exits_promptly_while_silent_client_connected() {
        let (ep, stop, server, tmp_dir) = spawn_server("stop");
        let stalled = connect_raw_pipe(ep.pipe_path());
        std::thread::sleep(Duration::from_millis(50));

        let start = Instant::now();
        stop.store(true, Ordering::SeqCst);
        server.join().unwrap().unwrap();
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(500),
            "server took {elapsed:?} to exit after stop_flag"
        );

        drop(stalled);
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn windows_slow_drip_client_hits_total_read_deadline_and_allows_ping() {
        let (ep, stop, server, tmp_dir) = spawn_server("slowdrip");
        let stalled = connect_raw_pipe(ep.pipe_path());
        let pipe_handle = stalled.0 as usize;
        let done = Arc::new(AtomicBool::new(false));
        let done_writer = Arc::clone(&done);
        let drip = std::thread::spawn(move || {
            let h = pipe_handle as HANDLE;
            let payload = br#"{"type":"ping""#;
            for &b in payload {
                if done_writer.load(Ordering::Acquire) {
                    break;
                }
                let mut written = 0u32;
                let ok = unsafe { WriteFile(h, &b, 1, &mut written, ptr::null_mut()) };
                if ok == 0 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(150));
            }
        });

        let resp = send_request(&ep, &DaemonRequest::Ping).unwrap();
        assert_eq!(resp, DaemonResponse::ok("pong"));

        done.store(true, Ordering::Release);
        let _ = drip.join();
        drop(stalled);
        stop.store(true, Ordering::SeqCst);
        server.join().unwrap().unwrap();
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn windows_client_send_request_times_out_on_stalled_server() {
        let seq = WIN_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let ep = IpcEndpoint::with_custom_name(&format!(
            "wintest-stalled-srv-{}-{seq}",
            std::process::id()
        ));
        let pipe_path = ep.pipe_path().to_owned();
        let release = Arc::new(AtomicBool::new(false));
        let release_srv = Arc::clone(&release);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();

        let server = std::thread::spawn(move || {
            let wide: Vec<u16> = OsStr::new(&pipe_path)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
            assert!(!event.is_null() && event != INVALID_HANDLE_VALUE);
            let _event_guard = TestPipeClient(event);
            let pipe = unsafe {
                CreateNamedPipeW(
                    wide.as_ptr(),
                    PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                    1,
                    MAX_IPC_LINE_BYTES as u32,
                    MAX_IPC_LINE_BYTES as u32,
                    2000,
                    ptr::null(),
                )
            };
            assert!(!pipe.is_null() && pipe != INVALID_HANDLE_VALUE);
            let _pipe_guard = TestPipeClient(pipe);

            ready_tx.send(()).unwrap();

            let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
            ov.hEvent = event;
            let connected = if unsafe { ConnectNamedPipe(pipe, &mut ov) } != 0 {
                true
            } else {
                match unsafe { GetLastError() } {
                    ERROR_PIPE_CONNECTED => true,
                    ERROR_IO_PENDING => loop {
                        if release_srv.load(Ordering::Acquire) {
                            unsafe {
                                let _ = CancelIoEx(pipe, &ov);
                                let mut transferred = 0u32;
                                let _ = GetOverlappedResult(pipe, &ov, &mut transferred, 1);
                            }
                            break false;
                        }
                        if unsafe { WaitForSingleObject(event, 20) } == WAIT_OBJECT_0 {
                            let mut transferred = 0u32;
                            break unsafe { GetOverlappedResult(pipe, &ov, &mut transferred, 0) }
                                != 0;
                        }
                    },
                    _ => false,
                }
            };

            if connected {
                while !release_srv.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        });

        ready_rx.recv().unwrap();

        let start = Instant::now();
        let result = send_request_with_timeout(&ep, &DaemonRequest::Ping, Duration::from_millis(200));
        let elapsed = start.elapsed();

        release.store(true, Ordering::Release);
        server.join().unwrap();

        assert!(
            matches!(&result, Err(IpcError::Io(err)) if err.kind() == io::ErrorKind::TimedOut),
            "expected TimedOut, got {result:?}"
        );
        assert!(
            elapsed < Duration::from_secs(1),
            "client took {elapsed:?} to time out"
        );
    }

    #[test]
    fn windows_non_reading_client_does_not_stall_server_flush() {
        let (ep, stop, server, tmp_dir) = spawn_server("nonreader");
        let non_reader = connect_raw_pipe(ep.pipe_path());
        let req = b"{\"type\":\"ping\"}\n";
        let mut written = 0u32;
        let ok = unsafe {
            WriteFile(
                non_reader.0,
                req.as_ptr(),
                req.len() as u32,
                &mut written,
                ptr::null_mut(),
            )
        };
        assert_ne!(ok, 0, "WriteFile failed: {}", io::Error::last_os_error());
        assert_eq!(written as usize, req.len());

        // Keep `non_reader` open without reading the ACK while verifying recovery.
        let start = Instant::now();
        let resp = send_request(&ep, &DaemonRequest::Ping).unwrap();
        let elapsed = start.elapsed();
        assert_eq!(resp, DaemonResponse::ok("pong"));
        assert!(
            elapsed < Duration::from_secs(1),
            "subsequent ping took {elapsed:?} behind non-reading client"
        );

        drop(non_reader);
        stop.store(true, Ordering::SeqCst);
        server.join().unwrap().unwrap();
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn wait_for_pid_exit_handles_zero_and_self() {
        assert!(wait_for_pid_exit(0, Duration::from_millis(50)));
        assert!(!wait_for_pid_exit(
            std::process::id(),
            Duration::from_millis(60)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn wait_for_pid_exit_rejects_out_of_range_unix_pid_immediately() {
        for bad in [0, (i32::MAX as u32) + 1, u32::MAX] {
            let start = Instant::now();
            assert!(wait_for_pid_exit(bad, Duration::from_millis(200)));
            assert!(start.elapsed() < Duration::from_millis(50));
        }
    }
}
