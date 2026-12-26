use serde::{Deserialize, Serialize};

const GIB: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RamTier {
    /// <= 8 GiB system RAM (64 MiB forward / 32 MiB back).
    Low,
    /// Between 8 GiB and 16 GiB system RAM (64 MiB forward / 32 MiB back).
    Standard,
    /// >= 16 GiB system RAM (150 MiB forward / 50 MiB back).
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DemuxerBudget {
    pub max_bytes_mib: u32,
    pub max_back_bytes_mib: u32,
}

impl RamTier {
    pub fn from_total_bytes(total_bytes: Option<u64>) -> Self {
        match total_bytes {
            Some(bytes) if bytes >= 16 * GIB => Self::High,
            Some(bytes) if bytes <= 8 * GIB => Self::Low,
            Some(_) => Self::Standard,
            // Unknown host memory -> conservative low tier.
            None => Self::Low,
        }
    }

    pub fn demuxer_budget(self) -> DemuxerBudget {
        match self {
            Self::High => DemuxerBudget {
                max_bytes_mib: 150,
                max_back_bytes_mib: 50,
            },
            Self::Low | Self::Standard => DemuxerBudget {
                max_bytes_mib: 64,
                max_back_bytes_mib: 32,
            },
        }
    }
}

pub fn detect_total_ram_bytes() -> Option<u64> {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut status = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..unsafe { std::mem::zeroed() }
        };
        let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
        if ok != 0 && status.ullTotalPhys > 0 {
            return Some(status.ullTotalPhys);
        }
        None
    }

    #[cfg(target_os = "linux")]
    {
        let content = std::fs::read_to_string("/proc/meminfo").ok()?;
        let line = content.lines().find(|l| l.starts_with("MemTotal:"))?;
        let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
        Some(kb.saturating_mul(1024))
    }

    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn sysctlbyname(
                name: *const std::ffi::c_char,
                oldp: *mut std::ffi::c_void,
                oldlenp: *mut usize,
                newp: *const std::ffi::c_void,
                newlen: usize,
            ) -> std::ffi::c_int;
        }
        let mut mem_bytes: u64 = 0;
        let mut size = std::mem::size_of::<u64>();
        let name = c"hw.memsize";
        let rc = unsafe {
            sysctlbyname(
                name.as_ptr(),
                (&mut mem_bytes as *mut u64).cast(),
                &mut size,
                std::ptr::null(),
                0,
            )
        };
        if rc == 0 && mem_bytes > 0 {
            return Some(mem_bytes);
        }
        None
    }

    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ram_tier_boundaries() {
        assert_eq!(RamTier::from_total_bytes(None), RamTier::Low);
        assert_eq!(RamTier::from_total_bytes(Some(4 * GIB)), RamTier::Low);
        assert_eq!(RamTier::from_total_bytes(Some(8 * GIB)), RamTier::Low);
        assert_eq!(RamTier::from_total_bytes(Some(12 * GIB)), RamTier::Standard);
        assert_eq!(RamTier::from_total_bytes(Some(16 * GIB)), RamTier::High);
        assert_eq!(RamTier::from_total_bytes(Some(32 * GIB)), RamTier::High);

        assert_eq!(
            RamTier::Low.demuxer_budget(),
            DemuxerBudget {
                max_bytes_mib: 64,
                max_back_bytes_mib: 32,
            }
        );
        assert_eq!(
            RamTier::High.demuxer_budget(),
            DemuxerBudget {
                max_bytes_mib: 150,
                max_back_bytes_mib: 50,
            }
        );
    }
}
