use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::state::{UiResumeState, save_resume_state_atomic, validate_deep_link_url};

pub const MAX_IPC_LINE_BYTES: usize = 64 * 1024;
pub const HANDOFF_EXIT_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_CLIENT_TIMEOUT: Duration = Duration::from_secs(2);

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

fn read_bounded_line<R: BufRead>(reader: &mut R) -> io::Result<Option<String>> {
    let mut buf = Vec::new();
    let mut limited = io::Read::take(&mut *reader, (MAX_IPC_LINE_BYTES as u64) + 1);
    let n = limited.read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(None);
    }
    if buf.len() > MAX_IPC_LINE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "IPC message exceeds max line size",
        ));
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
    let line = match read_bounded_line(&mut reader) {
        Ok(Some(l)) => l,
        Ok(None) => return,
        Err(err) => {
            let mut w = reader.into_inner();
            let _ = write_json_line(&mut w, &DaemonResponse::err(err.to_string()));
            return;
        }
    };
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return;
    }
    let response = match serde_json::from_str::<DaemonRequest>(trimmed) {
        Ok(req) => handle_request(req, state_path, stop_flag, on_event),
        Err(err) => DaemonResponse::err(format!("invalid request: {err}")),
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
    use std::fs::File;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{FromRawHandle, RawHandle};
    use std::ptr;
    use std::time::Instant;

    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, ERROR_BROKEN_PIPE, ERROR_INVALID_PARAMETER,
        ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, GetLastError, HANDLE,
        INVALID_HANDLE_VALUE, LocalFree, WAIT_OBJECT_0,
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
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
        OPEN_EXISTING, PIPE_ACCESS_DUPLEX, SYNCHRONIZE,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
        PIPE_TYPE_BYTE, PIPE_WAIT, WaitNamedPipeW,
    };
    use windows_sys::Win32::System::Threading::{
        CreateMutexW, GetCurrentProcess, OpenProcess, OpenProcessToken, WaitForSingleObject,
    };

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

    struct NonClosingPipe<'a>(HANDLE, std::marker::PhantomData<&'a ()>);

    impl io::Read for NonClosingPipe<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            use windows_sys::Win32::Storage::FileSystem::ReadFile;
            let mut read = 0u32;
            let ok = unsafe {
                ReadFile(
                    self.0,
                    buf.as_mut_ptr(),
                    buf.len().min(u32::MAX as usize) as u32,
                    &mut read,
                    ptr::null_mut(),
                )
            };
            if ok == 0 {
                let err = unsafe { GetLastError() };
                if err == ERROR_BROKEN_PIPE || err == ERROR_NO_DATA {
                    return Ok(0);
                }
                return Err(io::Error::from_raw_os_error(err as i32));
            }
            Ok(read as usize)
        }
    }

    impl io::Write for NonClosingPipe<'_> {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            use windows_sys::Win32::Storage::FileSystem::WriteFile;
            let mut written = 0u32;
            let ok = unsafe {
                WriteFile(
                    self.0,
                    buf.as_ptr(),
                    buf.len().min(u32::MAX as usize) as u32,
                    &mut written,
                    ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(written as usize)
        }

        fn flush(&mut self) -> io::Result<()> {
            // Avoid blocking `FlushFileBuffers` on a single-instance pipe server:
            // a client that writes a request and stops reading would stall IPC forever.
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
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: 0,
        };
        let pipe_w = to_wide(&endpoint.pipe_path);
        let pipe = unsafe {
            CreateNamedPipeW(
                pipe_w.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                1,
                MAX_IPC_LINE_BYTES as u32,
                MAX_IPC_LINE_BYTES as u32,
                2000,
                &sa,
            )
        };
        if pipe == INVALID_HANDLE_VALUE || pipe.is_null() {
            let err = io::Error::last_os_error();
            if let Some(tx) = ready_tx {
                let _ = tx.send(Err(err.to_string()));
            }
            return Err(IpcError::Io(err));
        }

        if let Some(tx) = ready_tx {
            let _ = tx.send(Ok(()));
        }

        while !stop_flag.load(Ordering::SeqCst) {
            let connected = unsafe { ConnectNamedPipe(pipe, ptr::null_mut()) };
            if connected == 0 {
                let err = unsafe { GetLastError() };
                if err != ERROR_PIPE_CONNECTED {
                    if stop_flag.load(Ordering::SeqCst) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                }
            }
            if !stop_flag.load(Ordering::SeqCst) {
                let stream = NonClosingPipe(pipe, std::marker::PhantomData);
                serve_stream(stream, state_path, &stop_flag, &on_event);
            }
            unsafe {
                let _ = DisconnectNamedPipe(pipe);
            }
        }

        unsafe {
            CloseHandle(pipe);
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
            let h = unsafe {
                CreateFileW(
                    pipe_w.as_ptr(),
                    FILE_GENERIC_READ | FILE_GENERIC_WRITE,
                    0,
                    ptr::null(),
                    OPEN_EXISTING,
                    0,
                    ptr::null_mut(),
                )
            };
            if h != INVALID_HANDLE_VALUE && !h.is_null() {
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

        let mut file = unsafe { File::from_raw_handle(handle as RawHandle) };
        write_json_line(&mut file, req)?;
        let mut reader = BufReader::new(file);
        let line = read_bounded_line(&mut reader)?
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
            let wait_ms = timeout.as_millis().min(u32::MAX as u128) as u32;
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
        let line = read_bounded_line(&mut reader)?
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
        if pid == 0 {
            return true;
        }
        let deadline = Instant::now() + timeout;
        loop {
            let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
            if rc != 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::ESRCH) {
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
}
