#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nuvio_daemon::ipc::{
    DaemonEvent, HANDOFF_EXIT_TIMEOUT, IpcEndpoint, IpcError, SingleInstanceGuard,
    bind_and_run_server, wait_for_pid_exit, wake_server,
};
use nuvio_daemon::state::{resolve_app_data_dir, resume_state_path};
use nuvio_daemon::tray::{TrayAction, run_tray_loop};

struct CliArgs {
    pipe_name: Option<String>,
    main_pid: Option<u32>,
}

impl CliArgs {
    fn parse() -> Self {
        let mut iter = std::env::args().skip(1);
        let mut pipe_name = None;
        let mut main_pid = None;
        while let Some(arg) = iter.next() {
            match arg.as_str() {
                "--pipe" => pipe_name = iter.next(),
                "--main-pid" => main_pid = iter.next().and_then(|v| v.parse::<u32>().ok()),
                _ => {}
            }
        }
        Self {
            pipe_name,
            main_pid,
        }
    }
}

fn make_main_thread_waker() -> Arc<dyn Fn() + Send + Sync> {
    #[cfg(target_os = "windows")]
    {
        let main_tid = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
        Arc::new(move || unsafe {
            let _ = windows_sys::Win32::UI::WindowsAndMessaging::PostThreadMessageW(
                main_tid,
                windows_sys::Win32::UI::WindowsAndMessaging::WM_NULL,
                0,
                0,
            );
        })
    }
    #[cfg(not(target_os = "windows"))]
    {
        Arc::new(|| {})
    }
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let args = CliArgs::parse();
    let endpoint = match args.pipe_name.as_deref() {
        Some(name) if !name.trim().is_empty() => IpcEndpoint::with_custom_name(name),
        _ => IpcEndpoint::default_for_user(),
    };

    let _guard = match SingleInstanceGuard::acquire(&endpoint) {
        Ok(g) => g,
        Err(IpcError::AlreadyRunning) => {
            tracing::debug!("nuvio-daemon already running; exiting duplicate instance");
            return;
        }
        Err(err) => {
            tracing::error!(%err, "failed to acquire nuvio-daemon single-instance lock");
            std::process::exit(1);
        }
    };

    let Some(data_dir) = resolve_app_data_dir() else {
        tracing::error!("cannot resolve NuvioAir application data directory");
        std::process::exit(1);
    };
    let state_path = resume_state_path(&data_dir);
    let stop_flag = Arc::new(AtomicBool::new(false));
    let pending_main_pid = Arc::new(Mutex::new(args.main_pid));
    let (action_tx, action_rx) = mpsc::channel::<TrayAction>();
    let wake_main = make_main_thread_waker();

    let ipc_endpoint = endpoint.clone();
    let ipc_stop = Arc::clone(&stop_flag);
    let ipc_tx = action_tx.clone();
    let ipc_pending = Arc::clone(&pending_main_pid);
    let ipc_wake = Arc::clone(&wake_main);

    let ipc_handle = std::thread::spawn(move || {
        let res = bind_and_run_server(&ipc_endpoint, &state_path, ipc_stop, None, move |ev| {
            match ev {
                DaemonEvent::Handoff { main_pid } => {
                    *ipc_pending.lock().unwrap_or_else(|e| e.into_inner()) = Some(main_pid);
                    // Wait on a detached waiter thread so the IPC loop stays responsive
                    // while ensuring relaunch still blocks on `pending_main_pid` exit.
                    let pending_wait = Arc::clone(&ipc_pending);
                    std::thread::spawn(move || {
                        let exited = wait_for_pid_exit(main_pid, HANDOFF_EXIT_TIMEOUT);
                        if exited {
                            let mut guard = pending_wait.lock().unwrap_or_else(|e| e.into_inner());
                            if *guard == Some(main_pid) {
                                *guard = None;
                            }
                        } else {
                            tracing::warn!(main_pid, "handoff main PID did not exit within timeout");
                        }
                    });
                }
                DaemonEvent::Open => {
                    let _ = ipc_tx.send(TrayAction::Open);
                    ipc_wake();
                }
                DaemonEvent::DeepLink(url) => {
                    let _ = ipc_tx.send(TrayAction::DeepLink(url));
                    ipc_wake();
                }
                DaemonEvent::Quit => {
                    let _ = ipc_tx.send(TrayAction::Quit);
                    ipc_wake();
                }
            }
        });
        if let Err(err) = res {
            tracing::error!(%err, "nuvio-daemon IPC server exited with error");
        }
    });

    let cleanup_stop = Arc::clone(&stop_flag);
    let cleanup_endpoint = endpoint.clone();
    let on_exit: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        cleanup_stop.store(true, Ordering::SeqCst);
        wake_server(&cleanup_endpoint);
        #[cfg(unix)]
        let _ = std::fs::remove_file(cleanup_endpoint.socket_path());
    });

    if let Err(err) = run_tray_loop(
        action_tx,
        action_rx,
        pending_main_pid,
        wake_main,
        Arc::clone(&on_exit),
    ) {
        tracing::error!(%err, "nuvio-daemon tray loop failed");
    }

    on_exit();
    let _ = ipc_handle.join();
    std::thread::sleep(Duration::from_millis(10));
}
