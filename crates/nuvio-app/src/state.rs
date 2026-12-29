use nuvio_core::{DemuxerBudget, RamTier, detect_total_ram_bytes};
use nuvio_mpv::surface::LinuxBootPlan;
use nuvio_mpv::{LibMpvProbe, probe_libmpv_fast};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeInfo {
    pub os: String,
    pub arch: String,
    pub gpu_summary: String,
    pub libmpv: LibMpvProbe,
    pub ram_total_gib: Option<f64>,
    pub ram_tier: RamTier,
    pub demuxer_budget: DemuxerBudget,
    pub video_host_mode: String,
    pub linux_plan: Option<LinuxBootPlan>,
    pub startup_ms: Option<f64>,
    pub auto_play_path: Option<String>,
}

impl RuntimeInfo {
    pub fn collect(
        video_host_mode: String,
        startup_ms: Option<f64>,
        auto_play_path: Option<String>,
    ) -> Self {
        let total_bytes = detect_total_ram_bytes();
        let ram_tier = RamTier::from_total_bytes(total_bytes);
        let ram_total_gib = total_bytes.map(|b| (b as f64) / (1024.0 * 1024.0 * 1024.0));

        #[cfg(target_os = "linux")]
        let linux_plan = {
            let probe = nuvio_mpv::surface::linux::collect_system_probe();
            Some(nuvio_mpv::surface::linux::probe_linux_plan(&probe))
        };
        #[cfg(not(target_os = "linux"))]
        let linux_plan = None;

        #[cfg(target_os = "windows")]
        let gpu_summary = "Direct3D 11 (d3d11vpp RTX optional)".to_owned();
        #[cfg(target_os = "macos")]
        let gpu_summary = "MoltenVK / Metal (fallback: Cocoa GL)".to_owned();
        #[cfg(target_os = "linux")]
        let gpu_summary = linux_plan
            .as_ref()
            .map(|p| {
                if p.set_nv_disable_explicit_sync {
                    "NVIDIA Wayland (explicit-sync guard)"
                } else {
                    "Wayland/X11 GPU"
                }
            })
            .unwrap_or("Linux GPU")
            .to_owned();
        #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
        let gpu_summary = "Unknown".to_owned();

        Self {
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            gpu_summary,
            libmpv: probe_libmpv_fast(),
            ram_total_gib,
            ram_tier,
            demuxer_budget: ram_tier.demuxer_budget(),
            video_host_mode,
            linux_plan,
            startup_ms,
            auto_play_path,
        }
    }
}
