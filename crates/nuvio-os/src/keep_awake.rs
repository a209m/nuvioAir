//! Ref-counted keep-awake / idle inhibition manager with RAII guards.
//!
//! - Windows: dedicated thread calling `SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED)`
//! - macOS: `caffeinate -d -i -w <pid>` child process
//! - Linux: dual D-Bus (`org.freedesktop.ScreenSaver` + `org.gnome.SessionManager`) with
//!   `systemd-inhibit --what=idle:sleep --mode=block cat` fallback

use std::sync::{Arc, Mutex};

use nuvio_core::AppError;

pub trait KeepAwakeBackend: Send + 'static {
    fn acquire(&mut self) -> Result<(), AppError>;
    fn release(&mut self) -> Result<(), AppError>;
}

struct KeepAwakeInner {
    ref_count: usize,
    active: bool,
    backend: Box<dyn KeepAwakeBackend>,
}

/// Ref-counted keep-awake controller; platform inhibitor is active iff `ref_count > 0`.
#[derive(Clone)]
pub struct KeepAwakeManager {
    inner: Arc<Mutex<KeepAwakeInner>>,
}

impl Default for KeepAwakeManager {
    fn default() -> Self {
        Self::new()
    }
}

impl KeepAwakeManager {
    pub fn new() -> Self {
        Self::with_backend(default_backend())
    }

    pub fn with_backend(backend: Box<dyn KeepAwakeBackend>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(KeepAwakeInner {
                ref_count: 0,
                active: false,
                backend,
            })),
        }
    }

    pub fn acquire(&self) -> Result<KeepAwakeGuard, AppError> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.ref_count == 0 {
            guard.backend.acquire()?;
            guard.active = true;
        }
        guard.ref_count += 1;
        Ok(KeepAwakeGuard {
            manager: self.clone(),
            released: false,
        })
    }

    pub fn is_active(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).active
    }

    pub fn ref_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ref_count
    }

    fn release_one(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.ref_count = guard.ref_count.saturating_sub(1);
        if guard.ref_count == 0 && guard.active {
            if let Err(err) = guard.backend.release() {
                tracing::warn!("keep-awake release failed: {err}");
            }
            guard.active = false;
        }
    }
}

/// RAII token holding one keep-awake reference; releases automatically on drop.
pub struct KeepAwakeGuard {
    manager: KeepAwakeManager,
    released: bool,
}

impl KeepAwakeGuard {
    pub fn release(mut self) {
        if !self.released {
            self.released = true;
            self.manager.release_one();
        }
    }
}

impl Drop for KeepAwakeGuard {
    fn drop(&mut self) {
        if !self.released {
            self.released = true;
            self.manager.release_one();
        }
    }
}

fn default_backend() -> Box<dyn KeepAwakeBackend> {
    #[cfg(target_os = "windows")]
    {
        return Box::new(WindowsKeepAwakeBackend::new());
    }
    #[cfg(target_os = "macos")]
    {
        return Box::new(MacOsKeepAwakeBackend::default());
    }
    #[cfg(target_os = "linux")]
    {
        return Box::new(LinuxKeepAwakeBackend::default());
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        Box::new(NoopKeepAwakeBackend)
    }
}

#[cfg(target_os = "windows")]
pub struct WindowsKeepAwakeBackend {
    tx: Option<std::sync::mpsc::Sender<WinCmd>>,
    worker: Option<std::thread::JoinHandle<()>>,
}

#[cfg(target_os = "windows")]
enum WinCmd {
    Acquire(std::sync::mpsc::Sender<Result<(), AppError>>),
    Release,
    Shutdown,
}

#[cfg(target_os = "windows")]
impl Default for WindowsKeepAwakeBackend {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(target_os = "windows")]
impl WindowsKeepAwakeBackend {
    pub fn new() -> Self {
        use windows::Win32::System::Power::{
            ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
        };

        let (tx, rx) = std::sync::mpsc::channel::<WinCmd>();
        let worker = std::thread::Builder::new()
            .name("nuvio-win-keep-awake".to_owned())
            .spawn(move || {
                // `SetThreadExecutionState` is per-thread, so keep acquire & release on this worker.
                while let Ok(cmd) = rx.recv() {
                    match cmd {
                        WinCmd::Acquire(reply) => {
                            let prev = unsafe {
                                SetThreadExecutionState(
                                    ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED,
                                )
                            };
                            let res = if prev.0 == 0 {
                                Err(AppError::Platform(
                                    "SetThreadExecutionState failed to enable keep-awake".to_owned(),
                                ))
                            } else {
                                Ok(())
                            };
                            let _ = reply.send(res);
                        }
                        WinCmd::Release => {
                            unsafe {
                                let _ = SetThreadExecutionState(ES_CONTINUOUS);
                            }
                        }
                        WinCmd::Shutdown => {
                            unsafe {
                                let _ = SetThreadExecutionState(ES_CONTINUOUS);
                            }
                            break;
                        }
                    }
                }
            })
            .ok();

        Self {
            tx: worker.as_ref().map(|_| tx),
            worker,
        }
    }
}

#[cfg(target_os = "windows")]
impl KeepAwakeBackend for WindowsKeepAwakeBackend {
    fn acquire(&mut self) -> Result<(), AppError> {
        let tx = self
            .tx
            .as_ref()
            .ok_or_else(|| AppError::Platform("keep-awake worker unavailable".to_owned()))?;
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        tx.send(WinCmd::Acquire(reply_tx))
            .map_err(|_| AppError::Platform("keep-awake worker exited".to_owned()))?;
        reply_rx
            .recv()
            .map_err(|_| AppError::Platform("keep-awake worker dropped reply".to_owned()))?
    }

    fn release(&mut self) -> Result<(), AppError> {
        if let Some(tx) = self.tx.as_ref() {
            let _ = tx.send(WinCmd::Release);
        }
        Ok(())
    }
}

#[cfg(target_os = "windows")]
impl Drop for WindowsKeepAwakeBackend {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(WinCmd::Shutdown);
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(target_os = "macos")]
#[derive(Default)]
pub struct MacOsKeepAwakeBackend {
    child: Option<std::process::Child>,
}

#[cfg(target_os = "macos")]
impl KeepAwakeBackend for MacOsKeepAwakeBackend {
    fn acquire(&mut self) -> Result<(), AppError> {
        if self.child.is_some() {
            return Ok(());
        }
        let pid = std::process::id().to_string();
        let child = std::process::Command::new("/usr/bin/caffeinate")
            .args(["-d", "-i", "-w", &pid])
            .spawn()
            .map_err(|e| AppError::Platform(format!("failed to spawn caffeinate: {e}")))?;
        self.child = Some(child);
        Ok(())
    }

    fn release(&mut self) -> Result<(), AppError> {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
impl Drop for MacOsKeepAwakeBackend {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

#[cfg(target_os = "linux")]
#[derive(Default)]
pub struct LinuxKeepAwakeBackend {
    // Use async zbus (`tokio` feature only; `blocking-api` is intentionally disabled in Cargo.toml).
    tx: Option<std::sync::mpsc::Sender<LinuxCmd>>,
    worker: Option<std::thread::JoinHandle<()>>,
    active: bool,
}

#[cfg(target_os = "linux")]
enum LinuxCmd {
    Acquire(std::sync::mpsc::Sender<Result<(), AppError>>),
    Release,
    Shutdown,
}

#[cfg(target_os = "linux")]
impl LinuxKeepAwakeBackend {
    fn ensure_worker(&mut self) -> Result<&std::sync::mpsc::Sender<LinuxCmd>, AppError> {
        if self.tx.is_none() {
            let (tx, rx) = std::sync::mpsc::channel::<LinuxCmd>();
            let worker = std::thread::Builder::new()
                .name("nuvio-linux-keep-awake".to_owned())
                .spawn(move || {
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .ok();
                    let mut dbus_conn: Option<zbus::Connection> = None;
                    let mut screensaver_cookie: Option<u32> = None;
                    let mut gnome_cookie: Option<u32> = None;
                    let mut systemd_child: Option<std::process::Child> = None;

                    let release_all = |conn: &mut Option<zbus::Connection>,
                                       ss: &mut Option<u32>,
                                       gm: &mut Option<u32>,
                                       child: &mut Option<std::process::Child>,
                                       rt: &Option<tokio::runtime::Runtime>| {
                        if let (Some(c), Some(rt)) = (conn.take(), rt.as_ref()) {
                            rt.block_on(async {
                                if let Some(cookie) = ss.take() {
                                    let _ = c
                                        .call_method(
                                            Some("org.freedesktop.ScreenSaver"),
                                            "/org/freedesktop/ScreenSaver",
                                            Some("org.freedesktop.ScreenSaver"),
                                            "UnInhibit",
                                            &(cookie,),
                                        )
                                        .await;
                                }
                                if let Some(cookie) = gm.take() {
                                    let _ = c
                                        .call_method(
                                            Some("org.gnome.SessionManager"),
                                            "/org/gnome/SessionManager",
                                            Some("org.gnome.SessionManager"),
                                            "Uninhibit",
                                            &(cookie,),
                                        )
                                        .await;
                                }
                            });
                        }
                        if let Some(mut proc_child) = child.take() {
                            drop(proc_child.stdin.take());
                            let _ = proc_child.kill();
                            let _ = proc_child.wait();
                        }
                    };

                    while let Ok(cmd) = rx.recv() {
                        match cmd {
                            LinuxCmd::Acquire(reply) => {
                                if let Some(rt_ref) = rt.as_ref() {
                                    rt_ref.block_on(async {
                                        if let Ok(conn) = zbus::Connection::session().await {
                                            if let Ok(msg) = conn
                                                .call_method(
                                                    Some("org.freedesktop.ScreenSaver"),
                                                    "/org/freedesktop/ScreenSaver",
                                                    Some("org.freedesktop.ScreenSaver"),
                                                    "Inhibit",
                                                    &("Nuvio", "Media playback"),
                                                )
                                                .await
                                                && let Ok(cookie) =
                                                    msg.body().deserialize::<u32>()
                                            {
                                                screensaver_cookie = Some(cookie);
                                            }
                                            if let Ok(msg) = conn
                                                .call_method(
                                                    Some("org.gnome.SessionManager"),
                                                    "/org/gnome/SessionManager",
                                                    Some("org.gnome.SessionManager"),
                                                    "Inhibit",
                                                    &(
                                                        "Nuvio",
                                                        0u32,
                                                        "Media playback",
                                                        4u32 | 8u32,
                                                    ),
                                                )
                                                .await
                                                && let Ok(cookie) =
                                                    msg.body().deserialize::<u32>()
                                            {
                                                gnome_cookie = Some(cookie);
                                            }
                                            dbus_conn = Some(conn);
                                        }
                                    });
                                }
                                let res = if screensaver_cookie.is_none() && gnome_cookie.is_none()
                                {
                                    match std::process::Command::new("systemd-inhibit")
                                        .args([
                                            "--what=idle:sleep",
                                            "--who=Nuvio",
                                            "--why=Media playback",
                                            "--mode=block",
                                            "cat",
                                        ])
                                        .stdin(std::process::Stdio::piped())
                                        .stdout(std::process::Stdio::null())
                                        .stderr(std::process::Stdio::null())
                                        .spawn()
                                    {
                                        Ok(child) => {
                                            systemd_child = Some(child);
                                            Ok(())
                                        }
                                        Err(e) => Err(AppError::Platform(format!(
                                            "systemd-inhibit failed: {e}"
                                        ))),
                                    }
                                } else {
                                    Ok(())
                                };
                                let _ = reply.send(res);
                            }
                            LinuxCmd::Release => {
                                release_all(
                                    &mut dbus_conn,
                                    &mut screensaver_cookie,
                                    &mut gnome_cookie,
                                    &mut systemd_child,
                                    &rt,
                                );
                            }
                            LinuxCmd::Shutdown => {
                                release_all(
                                    &mut dbus_conn,
                                    &mut screensaver_cookie,
                                    &mut gnome_cookie,
                                    &mut systemd_child,
                                    &rt,
                                );
                                break;
                            }
                        }
                    }
                })
                .map_err(|e| AppError::Platform(format!("keep-awake worker failed: {e}")))?;
            self.tx = Some(tx);
            self.worker = Some(worker);
        }
        Ok(self.tx.as_ref().expect("worker tx initialized"))
    }
}

#[cfg(target_os = "linux")]
impl KeepAwakeBackend for LinuxKeepAwakeBackend {
    fn acquire(&mut self) -> Result<(), AppError> {
        if self.active {
            return Ok(());
        }
        let tx = self.ensure_worker()?;
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        tx.send(LinuxCmd::Acquire(reply_tx))
            .map_err(|_| AppError::Platform("keep-awake worker exited".to_owned()))?;
        reply_rx
            .recv()
            .map_err(|_| AppError::Platform("keep-awake worker dropped reply".to_owned()))??;
        self.active = true;
        Ok(())
    }

    fn release(&mut self) -> Result<(), AppError> {
        if !self.active {
            return Ok(());
        }
        if let Some(tx) = self.tx.as_ref() {
            let _ = tx.send(LinuxCmd::Release);
        }
        self.active = false;
        Ok(())
    }
}

#[cfg(target_os = "linux")]
impl Drop for LinuxKeepAwakeBackend {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(LinuxCmd::Shutdown);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
struct NoopKeepAwakeBackend;

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
impl KeepAwakeBackend for NoopKeepAwakeBackend {
    fn acquire(&mut self) -> Result<(), AppError> {
        Ok(())
    }
    fn release(&mut self) -> Result<(), AppError> {
        Ok(())
    }
}
