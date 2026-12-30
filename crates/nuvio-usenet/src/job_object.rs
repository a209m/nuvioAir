//! Platform child-process crash tether: Win32 Job Object with `KILL_ON_JOB_CLOSE`.

use std::io;
use std::process::Child;

#[cfg(target_os = "windows")]
mod imp {
    use std::ffi::c_void;
    use std::io;
    use std::mem::size_of;
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };

    /// Owns a Win32 Job Object configured so terminating the parent reaps the sidecar immediately.
    pub struct KillOnCloseJob(HANDLE);

    // SAFETY: Win32 Job Object HANDLEs are kernel objects safe to transfer/close across threads.
    unsafe impl Send for KillOnCloseJob {}
    unsafe impl Sync for KillOnCloseJob {}

    impl KillOnCloseJob {
        pub fn assign_child(child: &Child) -> io::Result<Self> {
            // SAFETY: null security attributes and null name create an anonymous Job Object.
            let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Self(handle);

            // SAFETY: `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` is a plain-old-data Win32 struct.
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

            // SAFETY: `info` matches `JobObjectExtendedLimitInformation` size and stays live for call.
            let ok = unsafe {
                SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast::<c_void>(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }

            let proc_handle = child.as_raw_handle() as HANDLE;
            // SAFETY: `job.0` and `proc_handle` are valid open handles for the duration of the call.
            let assigned = unsafe { AssignProcessToJobObject(job.0, proc_handle) };
            if assigned == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(job)
        }

        pub fn assign_tokio_child(child: &tokio::process::Child) -> io::Result<Self> {
            let proc_handle = child
                .raw_handle()
                .ok_or_else(|| io::Error::other("child process handle already closed"))?
                as HANDLE;

            // SAFETY: null security attributes and null name create an anonymous Job Object.
            let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Self(handle);

            // SAFETY: `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` is a plain-old-data Win32 struct.
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

            // SAFETY: `info` matches `JobObjectExtendedLimitInformation` size and stays live for call.
            let ok = unsafe {
                SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast::<c_void>(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }

            // SAFETY: `job.0` and `proc_handle` are valid open handles for the duration of the call.
            let assigned = unsafe { AssignProcessToJobObject(job.0, proc_handle) };
            if assigned == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(job)
        }
    }

    impl Drop for KillOnCloseJob {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` is owned exclusively by `KillOnCloseJob`.
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use std::io;
    use std::process::Child;

    pub struct KillOnCloseJob;

    impl KillOnCloseJob {
        pub fn assign_child(_child: &Child) -> io::Result<Self> {
            Ok(Self)
        }

        pub fn assign_tokio_child(_child: &tokio::process::Child) -> io::Result<Self> {
            Ok(Self)
        }
    }
}

pub use imp::KillOnCloseJob;

/// Configures parent-death termination on the child command before spawning.
///
/// - Linux: installs `PR_SET_PDEATHSIG(SIGTERM)` inside `pre_exec` with a `getppid()` race check.
/// - macOS: relies on the open `stdin` pipe EOF watchdog held by `RunningSidecar` (plus `kill_on_drop`).
/// - Windows: handled by [`attach_kill_on_close_tokio`] after spawn via Job Object.
#[cfg(target_os = "linux")]
pub fn configure_parent_death_signal(cmd: &mut tokio::process::Command) {
    const PR_SET_PDEATHSIG: std::ffi::c_int = 1;
    const SIGTERM: std::ffi::c_int = 15;
    unsafe extern "C" {
        fn prctl(
            option: std::ffi::c_int,
            arg2: std::ffi::c_ulong,
            arg3: std::ffi::c_ulong,
            arg4: std::ffi::c_ulong,
            arg5: std::ffi::c_ulong,
        ) -> std::ffi::c_int;
        fn getppid() -> i32;
        fn raise(sig: std::ffi::c_int) -> std::ffi::c_int;
    }

    let expected_parent = std::process::id() as i32;
    // SAFETY: `pre_exec` executes only async-signal-safe libc calls (`prctl`, `getppid`, `raise`)
    // between `fork` and `exec` without allocating or taking Rust locks.
    unsafe {
        cmd.pre_exec(move || {
            if prctl(PR_SET_PDEATHSIG, SIGTERM as std::ffi::c_ulong, 0, 0, 0) == -1 {
                return Err(io::Error::last_os_error());
            }
            if getppid() != expected_parent {
                let _ = raise(SIGTERM);
            }
            Ok(())
        });
    }
}

#[cfg(target_os = "macos")]
pub fn configure_parent_death_signal(_cmd: &mut tokio::process::Command) {
    // macOS lacks PR_SET_PDEATHSIG; `RunningSidecar` keeps the child's stdin pipe open as a
    // crash-tethered EOF watchdog (kernel closes write end immediately on parent exit/crash).
    tracing::debug!(
        target: "nuvio_usenet::job_object",
        "macOS sidecar relies on stdin-EOF watchdog and kill_on_drop for parent-death cleanup"
    );
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn configure_parent_death_signal(_cmd: &mut tokio::process::Command) {}

/// Assigns a `std::process::Child` to a kill-on-close Job Object on Windows (no-op elsewhere).
pub fn attach_kill_on_close(child: &Child) -> io::Result<KillOnCloseJob> {
    KillOnCloseJob::assign_child(child)
}

/// Assigns a `tokio::process::Child` to a kill-on-close Job Object on Windows (no-op elsewhere).
pub fn attach_kill_on_close_tokio(child: &tokio::process::Child) -> io::Result<KillOnCloseJob> {
    KillOnCloseJob::assign_tokio_child(child)
}
