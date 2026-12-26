use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MacVideoBackend {
    VulkanGpuNext,
    CocoaGlFallback,
}

impl MacVideoBackend {
    pub fn from_env() -> Self {
        match std::env::var("NUVIO_MPV_MAC_FALLBACK")
            .ok()
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("gl") | Some("cocoa") => Self::CocoaGlFallback,
            _ => Self::VulkanGpuNext,
        }
    }
}

pub fn macos_video_options(backend: MacVideoBackend) -> Vec<(&'static str, &'static str)> {
    let mut opts = match backend {
        MacVideoBackend::VulkanGpuNext => vec![
            ("vo", "gpu-next"),
            ("gpu-api", "vulkan"),
            ("gpu-context", "macvk"),
            ("hwdec", "videotoolbox"),
        ],
        MacVideoBackend::CocoaGlFallback => vec![
            ("vo", "gpu"),
            ("gpu-context", "cocoa"),
            ("hwdec", "auto"),
        ],
    };
    opts.push(("ao", "avfoundation,coreaudio,"));
    opts
}

/// Splits macOS `avfoundation` volume into hardware `ao-volume` (`0..=100`) and softvol `volume` (`100..=200`).
pub fn split_avfoundation_volume(volume_pct: f64) -> (f64, f64) {
    let clamped = if volume_pct.is_finite() {
        volume_pct.clamp(0.0, 200.0)
    } else {
        100.0
    };
    (clamped.min(100.0), clamped.max(100.0))
}

pub fn clamp_edr_peak_nits(edr_max: f64) -> f64 {
    if !edr_max.is_finite() || edr_max <= 0.0 {
        return 100.0;
    }
    (edr_max * 100.0).clamp(100.0, 10_000.0)
}

pub fn should_flush_avfoundation_on_speed(
    prev_speed: f64,
    next_speed: f64,
    playing: bool,
    seekable: bool,
) -> bool {
    playing && seekable && (next_speed - prev_speed).abs() >= 0.25
}

#[cfg(target_os = "macos")]
pub fn current_backend() -> MacVideoBackend {
    MacVideoBackend::from_env()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_volume_split_and_backend_options() {
        assert_eq!(split_avfoundation_volume(0.0), (0.0, 100.0));
        assert_eq!(split_avfoundation_volume(65.0), (65.0, 100.0));
        assert_eq!(split_avfoundation_volume(100.0), (100.0, 100.0));
        assert_eq!(split_avfoundation_volume(160.0), (100.0, 160.0));
        assert_eq!(split_avfoundation_volume(250.0), (100.0, 200.0));
        assert_eq!(clamp_edr_peak_nits(16.0), 1600.0);
        assert_eq!(clamp_edr_peak_nits(0.5), 100.0);
        assert_eq!(clamp_edr_peak_nits(200.0), 10_000.0);
        assert!(should_flush_avfoundation_on_speed(1.0, 1.5, true, true));
        assert!(!should_flush_avfoundation_on_speed(1.0, 1.1, true, true));
        assert!(!should_flush_avfoundation_on_speed(1.0, 2.0, false, true));

        let vk = macos_video_options(MacVideoBackend::VulkanGpuNext);
        assert!(vk.contains(&("vo", "gpu-next")));
        assert!(vk.contains(&("gpu-api", "vulkan")));
        assert!(vk.contains(&("gpu-context", "macvk")));
        assert!(vk.contains(&("ao", "avfoundation,coreaudio,")));

        let gl = macos_video_options(MacVideoBackend::CocoaGlFallback);
        assert!(gl.contains(&("vo", "gpu")));
        assert!(gl.contains(&("gpu-context", "cocoa")));
    }
}
