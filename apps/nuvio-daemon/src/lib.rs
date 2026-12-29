pub mod ipc;
pub mod state;
pub mod tray;

pub use ipc::{
    DaemonEvent, DaemonRequest, DaemonResponse, IpcEndpoint, IpcError, SingleInstanceGuard,
    send_request, wait_for_pid_exit,
};
pub use state::{
    DEFAULT_RESUME_ROUTE, RESUME_STATE_FILENAME, RESUME_STATE_MAX_AGE_MS, UiResumeState,
    load_resume_state, now_epoch_ms, resolve_app_data_dir, resume_state_path, sanitize_resume_route,
    sanitize_resume_state, save_resume_state_atomic, should_handoff_to_daemon, take_resume_state,
    validate_deep_link_url,
};
