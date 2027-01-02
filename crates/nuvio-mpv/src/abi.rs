use std::ffi::{CStr, CString, c_char, c_double, c_int, c_ulong, c_void};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Once, OnceLock};

use libloading::Library;
use nuvio_core::AppError;
use serde::{Deserialize, Serialize};

#[cfg(target_os = "linux")]
const LC_NUMERIC: c_int = 1;
#[cfg(any(target_os = "windows", target_os = "macos"))]
const LC_NUMERIC: c_int = 4;
#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
const LC_NUMERIC: c_int = 1;

unsafe extern "C" {
    fn setlocale(category: c_int, locale: *const c_char) -> *mut c_char;
}

static LOCALE_INIT: Once = Once::new();

/// Enforces C numeric locale once at process startup (before spawning threads) so comma-decimal locales do not fail `mpv_create()`.
pub fn init_process_locale_early() {
    LOCALE_INIT.call_once(|| {
        let locale = c"C";
        unsafe {
            let _ = setlocale(LC_NUMERIC, locale.as_ptr());
        }
    });
}

/// Returns whether [`init_process_locale_early`] has completed in this process.
pub(crate) fn is_process_locale_initialized() -> bool {
    LOCALE_INIT.is_completed()
}

/// Backward-compatible alias for [`init_process_locale_early`].
pub fn init_process_locale() {
    init_process_locale_early();
}

/// Legacy alias for [`init_process_locale_early`]; do not call lazily after spawning threads.
pub fn set_c_numeric_locale() {
    init_process_locale_early();
}

#[repr(C)]
pub struct MpvHandleRaw {
    _private: [u8; 0],
}

pub const MPV_FORMAT_NONE: c_int = 0;
pub const MPV_FORMAT_STRING: c_int = 1;
pub const MPV_FORMAT_FLAG: c_int = 3;
pub const MPV_FORMAT_INT64: c_int = 4;
pub const MPV_FORMAT_DOUBLE: c_int = 5;

pub const MPV_EVENT_NONE: c_int = 0;
pub const MPV_EVENT_SHUTDOWN: c_int = 1;
pub const MPV_EVENT_LOG_MESSAGE: c_int = 2;
pub const MPV_EVENT_START_FILE: c_int = 6;
pub const MPV_EVENT_END_FILE: c_int = 7;
pub const MPV_EVENT_FILE_LOADED: c_int = 8;
pub const MPV_EVENT_VIDEO_RECONFIG: c_int = 17;
pub const MPV_EVENT_AUDIO_RECONFIG: c_int = 18;
pub const MPV_EVENT_SEEK: c_int = 20;
pub const MPV_EVENT_PLAYBACK_RESTART: c_int = 21;
pub const MPV_EVENT_PROPERTY_CHANGE: c_int = 22;

pub const MPV_END_FILE_REASON_EOF: c_int = 0;
pub const MPV_END_FILE_REASON_STOP: c_int = 2;
pub const MPV_END_FILE_REASON_QUIT: c_int = 3;
pub const MPV_END_FILE_REASON_ERROR: c_int = 4;
pub const MPV_END_FILE_REASON_REDIRECT: c_int = 5;

#[repr(C)]
pub struct MpvEvent {
    pub event_id: c_int,
    pub error: c_int,
    pub reply_userdata: u64,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct MpvEventProperty {
    pub name: *const c_char,
    pub format: c_int,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct MpvEventLogMessage {
    pub prefix: *const c_char,
    pub level: *const c_char,
    pub text: *const c_char,
    pub log_level: c_int,
}

#[repr(C)]
pub struct MpvEventEndFile {
    pub reason: c_int,
    pub error: c_int,
    pub playlist_entry_id: i64,
    pub playlist_insert_id: i64,
    pub playlist_insert_num_entries: c_int,
}

type FnClientApiVersion = unsafe extern "C" fn() -> c_ulong;
type FnErrorString = unsafe extern "C" fn(error: c_int) -> *const c_char;
type FnFree = unsafe extern "C" fn(data: *mut c_void);
type FnCreate = unsafe extern "C" fn() -> *mut MpvHandleRaw;
type FnInitialize = unsafe extern "C" fn(ctx: *mut MpvHandleRaw) -> c_int;
type FnTerminateDestroy = unsafe extern "C" fn(ctx: *mut MpvHandleRaw);
type FnSetOptionString =
    unsafe extern "C" fn(ctx: *mut MpvHandleRaw, name: *const c_char, data: *const c_char) -> c_int;
type FnSetPropertyString =
    unsafe extern "C" fn(ctx: *mut MpvHandleRaw, name: *const c_char, data: *const c_char) -> c_int;
type FnSetProperty = unsafe extern "C" fn(
    ctx: *mut MpvHandleRaw,
    name: *const c_char,
    format: c_int,
    data: *mut c_void,
) -> c_int;
type FnSetPropertyAsync = unsafe extern "C" fn(
    ctx: *mut MpvHandleRaw,
    reply_userdata: u64,
    name: *const c_char,
    format: c_int,
    data: *mut c_void,
) -> c_int;
type FnGetProperty = unsafe extern "C" fn(
    ctx: *mut MpvHandleRaw,
    name: *const c_char,
    format: c_int,
    data: *mut c_void,
) -> c_int;
type FnGetPropertyString =
    unsafe extern "C" fn(ctx: *mut MpvHandleRaw, name: *const c_char) -> *mut c_char;
type FnCommand =
    unsafe extern "C" fn(ctx: *mut MpvHandleRaw, args: *const *const c_char) -> c_int;
type FnObserveProperty = unsafe extern "C" fn(
    ctx: *mut MpvHandleRaw,
    reply_userdata: u64,
    name: *const c_char,
    format: c_int,
) -> c_int;
type FnWaitEvent = unsafe extern "C" fn(ctx: *mut MpvHandleRaw, timeout: c_double) -> *mut MpvEvent;
type FnWakeup = unsafe extern "C" fn(ctx: *mut MpvHandleRaw);
type FnRequestLogMessages =
    unsafe extern "C" fn(ctx: *mut MpvHandleRaw, min_level: *const c_char) -> c_int;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibMpvProbe {
    pub loaded: bool,
    pub path: Option<String>,
    pub api_version: Option<String>,
    pub error: Option<String>,
}

pub struct LibMpvApi {
    _lib: Library,
    pub loaded_path: String,
    pub api_version: u64,
    pub client_api_version: FnClientApiVersion,
    pub error_string: FnErrorString,
    pub free: FnFree,
    pub create: FnCreate,
    pub initialize: FnInitialize,
    pub terminate_destroy: FnTerminateDestroy,
    pub set_option_string: FnSetOptionString,
    pub set_property_string: FnSetPropertyString,
    pub set_property: FnSetProperty,
    pub set_property_async: FnSetPropertyAsync,
    pub get_property: FnGetProperty,
    pub get_property_string: FnGetPropertyString,
    pub command: FnCommand,
    pub observe_property: FnObserveProperty,
    pub wait_event: FnWaitEvent,
    pub wakeup: FnWakeup,
    pub request_log_messages: FnRequestLogMessages,
}

// libmpv C symbols are process-global function pointers kept alive by `_lib`.
unsafe impl Send for LibMpvApi {}
unsafe impl Sync for LibMpvApi {}

static LOADED_MPV_INFO: OnceLock<(String, String)> = OnceLock::new();

impl LibMpvApi {
    pub fn load_default() -> Result<Arc<Self>, AppError> {
        let mut errors = Vec::new();
        for candidate in candidate_library_paths() {
            match Self::load_from_candidate(&candidate) {
                Ok(api) => {
                    let _ = LOADED_MPV_INFO
                        .set((api.loaded_path.clone(), api.api_version_string()));
                    return Ok(Arc::new(api));
                }
                Err(e) => errors.push(format!("{}: {e}", candidate.display())),
            }
        }
        Err(AppError::MpvUnavailable(errors.join(" | ")))
    }

    fn load_from_candidate(path: &Path) -> Result<Self, String> {
        // Skip nonexistent explicit file paths before hitting the OS loader.
        if path.is_absolute() && !path.exists() {
            return Err("not found".to_owned());
        }
        let lib = unsafe { open_library(path) }.map_err(|e| e.to_string())?;
        let api = unsafe {
            let client_api_version = *lib
                .get::<FnClientApiVersion>(b"mpv_client_api_version\0")
                .map_err(|e| e.to_string())?;
            let error_string = *lib
                .get::<FnErrorString>(b"mpv_error_string\0")
                .map_err(|e| e.to_string())?;
            let free = *lib.get::<FnFree>(b"mpv_free\0").map_err(|e| e.to_string())?;
            let create = *lib
                .get::<FnCreate>(b"mpv_create\0")
                .map_err(|e| e.to_string())?;
            let initialize = *lib
                .get::<FnInitialize>(b"mpv_initialize\0")
                .map_err(|e| e.to_string())?;
            let terminate_destroy = *lib
                .get::<FnTerminateDestroy>(b"mpv_terminate_destroy\0")
                .map_err(|e| e.to_string())?;
            let set_option_string = *lib
                .get::<FnSetOptionString>(b"mpv_set_option_string\0")
                .map_err(|e| e.to_string())?;
            let set_property_string = *lib
                .get::<FnSetPropertyString>(b"mpv_set_property_string\0")
                .map_err(|e| e.to_string())?;
            let set_property = *lib
                .get::<FnSetProperty>(b"mpv_set_property\0")
                .map_err(|e| e.to_string())?;
            let set_property_async = *lib
                .get::<FnSetPropertyAsync>(b"mpv_set_property_async\0")
                .map_err(|e| e.to_string())?;
            let get_property = *lib
                .get::<FnGetProperty>(b"mpv_get_property\0")
                .map_err(|e| e.to_string())?;
            let get_property_string = *lib
                .get::<FnGetPropertyString>(b"mpv_get_property_string\0")
                .map_err(|e| e.to_string())?;
            let command = *lib
                .get::<FnCommand>(b"mpv_command\0")
                .map_err(|e| e.to_string())?;
            let observe_property = *lib
                .get::<FnObserveProperty>(b"mpv_observe_property\0")
                .map_err(|e| e.to_string())?;
            let wait_event = *lib
                .get::<FnWaitEvent>(b"mpv_wait_event\0")
                .map_err(|e| e.to_string())?;
            let wakeup = *lib
                .get::<FnWakeup>(b"mpv_wakeup\0")
                .map_err(|e| e.to_string())?;
            let request_log_messages = *lib
                .get::<FnRequestLogMessages>(b"mpv_request_log_messages\0")
                .map_err(|e| e.to_string())?;
            let api_version = client_api_version() as u64;
            let major = api_version >> 16;
            if major != 2 {
                return Err(format!(
                    "unsupported libmpv client API major version {major} (expected 2.x)"
                ));
            }
            Self {
                _lib: lib,
                loaded_path: path.display().to_string(),
                api_version,
                client_api_version,
                error_string,
                free,
                create,
                initialize,
                terminate_destroy,
                set_option_string,
                set_property_string,
                set_property,
                set_property_async,
                get_property,
                get_property_string,
                command,
                observe_property,
                wait_event,
                wakeup,
                request_log_messages,
            }
        };
        Ok(api)
    }

    pub fn api_version_string(&self) -> String {
        let major = self.api_version >> 16;
        let minor = self.api_version & 0xffff;
        format!("{major}.{minor}")
    }

    pub fn err_str(&self, code: c_int) -> String {
        let ptr = unsafe { (self.error_string)(code) };
        if ptr.is_null() {
            return format!("mpv error {code}");
        }
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }

    pub fn check(&self, code: c_int) -> Result<(), AppError> {
        if code >= 0 {
            Ok(())
        } else {
            Err(AppError::Mpv {
                code,
                message: self.err_str(code),
            })
        }
    }

    pub fn set_opt(&self, ctx: *mut MpvHandleRaw, name: &str, value: &str) -> Result<(), AppError> {
        let c_name = CString::new(name)
            .map_err(|_| AppError::InvalidArgument(format!("nul byte in option {name}")))?;
        let c_val = CString::new(value)
            .map_err(|_| AppError::InvalidArgument(format!("nul byte in value for {name}")))?;
        self.check(unsafe { (self.set_option_string)(ctx, c_name.as_ptr(), c_val.as_ptr()) })
    }

    pub fn set_prop_str(
        &self,
        ctx: *mut MpvHandleRaw,
        name: &str,
        value: &str,
    ) -> Result<(), AppError> {
        let c_name = CString::new(name)
            .map_err(|_| AppError::InvalidArgument(format!("nul byte in property {name}")))?;
        let c_val = CString::new(value)
            .map_err(|_| AppError::InvalidArgument(format!("nul byte in value for {name}")))?;
        self.check(unsafe { (self.set_property_string)(ctx, c_name.as_ptr(), c_val.as_ptr()) })
    }

    pub fn get_prop_str(&self, ctx: *mut MpvHandleRaw, name: &str) -> Option<String> {
        let c_name = CString::new(name).ok()?;
        let raw = unsafe { (self.get_property_string)(ctx, c_name.as_ptr()) };
        if raw.is_null() {
            return None;
        }
        let s = unsafe { CStr::from_ptr(raw) }.to_string_lossy().into_owned();
        unsafe { (self.free)(raw.cast()) };
        Some(s)
    }

    pub fn get_prop_f64(&self, ctx: *mut MpvHandleRaw, name: &str) -> Option<f64> {
        let c_name = CString::new(name).ok()?;
        let mut out: f64 = 0.0;
        let rc = unsafe {
            (self.get_property)(
                ctx,
                c_name.as_ptr(),
                MPV_FORMAT_DOUBLE,
                (&mut out as *mut f64).cast(),
            )
        };
        (rc >= 0).then_some(out)
    }

    pub fn get_prop_i64(&self, ctx: *mut MpvHandleRaw, name: &str) -> Option<i64> {
        let c_name = CString::new(name).ok()?;
        let mut out: i64 = 0;
        let rc = unsafe {
            (self.get_property)(
                ctx,
                c_name.as_ptr(),
                MPV_FORMAT_INT64,
                (&mut out as *mut i64).cast(),
            )
        };
        (rc >= 0).then_some(out)
    }

    pub fn get_prop_flag(&self, ctx: *mut MpvHandleRaw, name: &str) -> Option<bool> {
        let c_name = CString::new(name).ok()?;
        let mut out: c_int = 0;
        let rc = unsafe {
            (self.get_property)(
                ctx,
                c_name.as_ptr(),
                MPV_FORMAT_FLAG,
                (&mut out as *mut c_int).cast(),
            )
        };
        (rc >= 0).then_some(out != 0)
    }

    pub fn set_prop_flag(
        &self,
        ctx: *mut MpvHandleRaw,
        name: &str,
        value: bool,
    ) -> Result<(), AppError> {
        let c_name = CString::new(name)
            .map_err(|_| AppError::InvalidArgument(format!("nul byte in property {name}")))?;
        let mut flag: c_int = if value { 1 } else { 0 };
        self.check(unsafe {
            (self.set_property)(
                ctx,
                c_name.as_ptr(),
                MPV_FORMAT_FLAG,
                (&mut flag as *mut c_int).cast(),
            )
        })
    }

    pub fn set_prop_f64(
        &self,
        ctx: *mut MpvHandleRaw,
        name: &str,
        value: f64,
    ) -> Result<(), AppError> {
        let c_name = CString::new(name)
            .map_err(|_| AppError::InvalidArgument(format!("nul byte in property {name}")))?;
        let mut v = value;
        self.check(unsafe {
            (self.set_property)(
                ctx,
                c_name.as_ptr(),
                MPV_FORMAT_DOUBLE,
                (&mut v as *mut f64).cast(),
            )
        })
    }

    pub fn set_prop_f64_async(
        &self,
        ctx: *mut MpvHandleRaw,
        userdata: u64,
        name: &str,
        value: f64,
    ) -> Result<(), AppError> {
        let c_name = CString::new(name)
            .map_err(|_| AppError::InvalidArgument(format!("nul byte in property {name}")))?;
        let mut v = value;
        self.check(unsafe {
            (self.set_property_async)(
                ctx,
                userdata,
                c_name.as_ptr(),
                MPV_FORMAT_DOUBLE,
                (&mut v as *mut f64).cast(),
            )
        })
    }

    pub fn run_command(&self, ctx: *mut MpvHandleRaw, args: &[&str]) -> Result<(), AppError> {
        let c_args: Vec<CString> = args
            .iter()
            .map(|a| CString::new(*a))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| AppError::InvalidArgument("nul byte in mpv command arg".to_owned()))?;
        let mut ptrs: Vec<*const c_char> = c_args.iter().map(|s| s.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        self.check(unsafe { (self.command)(ctx, ptrs.as_ptr()) })
    }
}

pub fn probe_libmpv() -> LibMpvProbe {
    match LibMpvApi::load_default() {
        Ok(api) => LibMpvProbe {
            loaded: true,
            path: Some(api.loaded_path.clone()),
            api_version: Some(api.api_version_string()),
            error: None,
        },
        Err(err) => LibMpvProbe {
            loaded: false,
            path: None,
            api_version: None,
            error: Some(err.to_string()),
        },
    }
}

/// Checks for `libmpv` without calling `LoadLibrary`/`dlopen` at app startup.
pub fn probe_libmpv_fast() -> LibMpvProbe {
    if let Some((path, ver)) = LOADED_MPV_INFO.get() {
        return LibMpvProbe {
            loaded: true,
            path: Some(path.clone()),
            api_version: Some(ver.clone()),
            error: None,
        };
    }
    for candidate in candidate_library_paths() {
        if candidate.is_absolute() {
            if candidate.is_file() {
                return LibMpvProbe {
                    loaded: true,
                    path: Some(candidate.display().to_string()),
                    api_version: Some("lazy".to_owned()),
                    error: None,
                };
            }
        } else if let Some(paths) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&paths) {
                let probed = dir.join(&candidate);
                if probed.is_file() {
                    return LibMpvProbe {
                        loaded: true,
                        path: Some(probed.display().to_string()),
                        api_version: Some("lazy".to_owned()),
                        error: None,
                    };
                }
            }
        }
    }
    LibMpvProbe {
        loaded: false,
        path: None,
        api_version: None,
        error: Some("libmpv library not found in candidate paths".to_owned()),
    }
}

pub fn default_lib_filename() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "libmpv-2.dll"
    }
    #[cfg(target_os = "macos")]
    {
        "libmpv.2.dylib"
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        "libmpv.so.2"
    }
}

pub fn candidate_library_paths() -> Vec<PathBuf> {
    candidate_library_paths_inner(cfg!(any(test, debug_assertions)))
}

pub(crate) fn candidate_library_paths_inner(allow_dev_overrides: bool) -> Vec<PathBuf> {
    let lib_name = default_lib_filename();
    let mut list = Vec::new();
    if allow_dev_overrides
        && let Ok(explicit) = std::env::var("NUVIO_LIBMPV_PATH")
    {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            list.push(PathBuf::from(trimmed));
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        list.push(dir.join(lib_name));
        #[cfg(target_os = "macos")]
        if let Some(contents_dir) = dir.parent() {
            list.push(contents_dir.join("Resources").join(lib_name));
            list.push(contents_dir.join("Frameworks").join(lib_name));
        }
        #[cfg(target_os = "linux")]
        if let Some(usr_dir) = dir.parent() {
            list.push(usr_dir.join("lib").join(lib_name));
        }
        if allow_dev_overrides {
            // Allow running debug/test binaries straight from target/{debug,release} during dev.
            let mut ancestor = dir;
            for _ in 0..3 {
                let probe = ancestor.join(".tmp").join("runtime").join("mpv-dev").join(lib_name);
                if !list.contains(&probe) {
                    list.push(probe);
                }
                match ancestor.parent() {
                    Some(p) => ancestor = p,
                    None => break,
                }
            }
        }
    }
    if allow_dev_overrides
        && let Ok(cwd) = std::env::current_dir()
    {
        let probe = cwd.join(".tmp").join("runtime").join("mpv-dev").join(lib_name);
        if !list.contains(&probe) {
            list.push(probe);
        }
    }
    list.push(PathBuf::from(lib_name));
    list
}

#[cfg(target_os = "windows")]
unsafe fn open_library(path: &Path) -> Result<Library, libloading::Error> {
    const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x0000_0008;
    if path.is_absolute() {
        let win_lib = unsafe {
            libloading::os::windows::Library::load_with_flags(path, LOAD_WITH_ALTERED_SEARCH_PATH)
        }?;
        Ok(Library::from(win_lib))
    } else {
        unsafe { Library::new(path) }
    }
}

#[cfg(not(target_os = "windows"))]
unsafe fn open_library(path: &Path) -> Result<Library, libloading::Error> {
    unsafe { Library::new(path) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_libmpv_fast_reports_lazy_without_loading_dll() {
        assert!(
            LOADED_MPV_INFO.get().is_none(),
            "probe_libmpv_fast must run before libmpv is loaded"
        );
        let probe = probe_libmpv_fast();
        assert!(
            LOADED_MPV_INFO.get().is_none(),
            "probe_libmpv_fast must not load libmpv"
        );
        if probe.loaded {
            assert!(probe.path.is_some());
            assert_eq!(probe.api_version.as_deref(), Some("lazy"));
            assert!(probe.error.is_none());
        } else {
            assert!(probe.path.is_none());
            assert!(probe.api_version.is_none());
            assert!(probe.error.is_some());
        }
    }

    #[test]
    fn candidate_library_paths_inner_ignores_env_and_dev_tmp_in_release_mode() {
        static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var_os("NUVIO_LIBMPV_PATH");
        let injected = PathBuf::from("/custom/override/libmpv.so");
        unsafe {
            std::env::set_var("NUVIO_LIBMPV_PATH", &injected);
        }

        let release = candidate_library_paths_inner(false);
        let dev = candidate_library_paths_inner(true);

        match prev {
            Some(v) => unsafe { std::env::set_var("NUVIO_LIBMPV_PATH", v) },
            None => unsafe { std::env::remove_var("NUVIO_LIBMPV_PATH") },
        }

        assert!(
            !release.contains(&injected),
            "release candidate paths must ignore NUVIO_LIBMPV_PATH"
        );
        assert!(
            !release
                .iter()
                .any(|p| p.to_string_lossy().contains("mpv-dev")),
            "release candidate paths must ignore .tmp/runtime/mpv-dev: {release:?}"
        );
        assert_eq!(dev.first(), Some(&injected));
        assert!(dev.iter().any(|p| p.to_string_lossy().contains("mpv-dev")));
    }
}
