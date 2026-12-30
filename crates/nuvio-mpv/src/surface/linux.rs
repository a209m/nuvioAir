use nuvio_core::RamTier;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinuxSessionProbe {
    pub wayland_display: Option<String>,
    pub xdg_session_type: Option<String>,
    pub tier_override_env: Option<String>,
    pub has_nvidia_drm: bool,
    pub nvidia_driver_version: Option<String>,
    pub persisted_tier2_reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinuxRenderTier {
    Tier1Transparent,
    Tier2XComposite,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinuxBootPlan {
    pub tier: LinuxRenderTier,
    pub set_nv_disable_explicit_sync: bool,
    pub force_x11_backend: bool,
    pub allow_disable_compositing: bool,
    pub gpu_context: String,
    pub hwdec: String,
    pub reason: String,
}

pub fn probe_linux_plan(probe: &LinuxSessionProbe) -> LinuxBootPlan {
    let is_wayland = probe
        .wayland_display
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        || probe
            .xdg_session_type
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("wayland"));

    let explicit = probe
        .tier_override_env
        .as_deref()
        .map(str::trim)
        .unwrap_or("");

    let tier = if explicit == "2" {
        LinuxRenderTier::Tier2XComposite
    } else if explicit == "1" {
        LinuxRenderTier::Tier1Transparent
    } else if probe.persisted_tier2_reason.is_some() {
        LinuxRenderTier::Tier2XComposite
    } else {
        LinuxRenderTier::Tier1Transparent
    };

    let reason = if explicit == "2" {
        "forced via NUVIO_LINUX_TIER=2".to_owned()
    } else if explicit == "1" {
        "forced via NUVIO_LINUX_TIER=1".to_owned()
    } else if let Some(saved) = probe.persisted_tier2_reason.as_deref() {
        format!("persisted fallback: {saved}")
    } else if is_wayland && probe.has_nvidia_drm {
        "tier1 wayland+nvidia with explicit-sync guard".to_owned()
    } else if is_wayland {
        "tier1 wayland transparent webkitgtk".to_owned()
    } else {
        "tier1 x11 transparent webkitgtk".to_owned()
    };

    match tier {
        LinuxRenderTier::Tier1Transparent => LinuxBootPlan {
            tier,
            set_nv_disable_explicit_sync: is_wayland && probe.has_nvidia_drm,
            force_x11_backend: false,
            allow_disable_compositing: false,
            gpu_context: "waylandvk,wayland,x11egl,x11vk".to_owned(),
            hwdec: "auto".to_owned(),
            reason,
        },
        LinuxRenderTier::Tier2XComposite => LinuxBootPlan {
            tier,
            set_nv_disable_explicit_sync: false,
            force_x11_backend: true,
            allow_disable_compositing: true,
            gpu_context: "x11egl".to_owned(),
            hwdec: if probe.has_nvidia_drm {
                "nvdec-copy".to_owned()
            } else {
                "auto-copy".to_owned()
            },
            reason,
        },
    }
}

pub fn is_nvidia_pci_vendor(vendor_text: &str) -> bool {
    vendor_text.trim().eq_ignore_ascii_case("0x10de")
}

/// WebKitGTK `MemoryPressureSettings` policy scaled by host RAM tier.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LinuxWebKitMemoryPolicy {
    pub memory_limit_mb: u32,
    pub conservative_threshold: f64,
    pub strict_threshold: f64,
    pub poll_interval_secs: f64,
    pub kill_threshold: f64,
}

/// Resolves WebKitGTK memory pressure limits and thresholds for the detected `RamTier`.
pub fn resolve_webkit_memory_policy(tier: RamTier) -> LinuxWebKitMemoryPolicy {
    match tier {
        RamTier::Low => LinuxWebKitMemoryPolicy {
            memory_limit_mb: 256,
            conservative_threshold: 0.45,
            strict_threshold: 0.70,
            poll_interval_secs: 10.0,
            kill_threshold: 0.0,
        },
        RamTier::Standard => LinuxWebKitMemoryPolicy {
            memory_limit_mb: 384,
            conservative_threshold: 0.50,
            strict_threshold: 0.75,
            poll_interval_secs: 15.0,
            kill_threshold: 0.0,
        },
        RamTier::High => LinuxWebKitMemoryPolicy {
            memory_limit_mb: 512,
            conservative_threshold: 0.55,
            strict_threshold: 0.80,
            poll_interval_secs: 30.0,
            kill_threshold: 0.0,
        },
    }
}

/// Pure state machine for Tier-2 XComposite `overlay-add` cadence, 90-tick backoff, and 30-tick watchdog.
#[derive(Debug, Clone)]
pub struct XCompositeOverlayState {
    pub dirty: bool,
    pub idle_ticks: u32,
    pub in_flight_seq: Option<u64>,
    pub next_seq: u64,
    pub stuck_ticks: u32,
    pub consecutive_resets: u32,
    pub overlay_visible: bool,
}

impl Default for XCompositeOverlayState {
    fn default() -> Self {
        Self {
            dirty: true,
            idle_ticks: 0,
            in_flight_seq: None,
            next_seq: 1,
            stuck_ticks: 0,
            consecutive_resets: 0,
            overlay_visible: false,
        }
    }
}

impl XCompositeOverlayState {
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
        self.idle_ticks = 0;
    }

    pub fn should_snapshot(&mut self, active_ui: bool) -> Option<u64> {
        if self.in_flight_seq.is_some() {
            self.stuck_ticks += 1;
            if self.stuck_ticks >= 30 {
                self.in_flight_seq = None;
                self.stuck_ticks = 0;
                self.consecutive_resets += 1;
                if self.consecutive_resets >= 2 {
                    self.overlay_visible = false;
                }
            }
            return None;
        }
        if !active_ui && !self.dirty {
            self.idle_ticks = self.idle_ticks.saturating_add(1);
            if self.idle_ticks < 90 {
                return None;
            }
            self.idle_ticks = 0;
        }
        self.dirty = false;
        self.idle_ticks = 0;
        let seq = self.next_seq;
        self.next_seq += 1;
        self.in_flight_seq = Some(seq);
        self.stuck_ticks = 0;
        Some(seq)
    }

    pub fn on_command_reply(&mut self, seq: u64) {
        if self.in_flight_seq == Some(seq) {
            self.in_flight_seq = None;
            self.stuck_ticks = 0;
            self.consecutive_resets = 0;
            self.overlay_visible = true;
        }
    }
}

#[cfg(target_os = "linux")]
pub fn collect_system_probe() -> LinuxSessionProbe {
    let mut has_nvidia_drm = false;
    if let Ok(entries) = std::fs::read_dir("/sys/class/drm") {
        for entry in entries.flatten() {
            let vendor_path = entry.path().join("device").join("vendor");
            if let Ok(vendor) = std::fs::read_to_string(vendor_path) {
                if is_nvidia_pci_vendor(&vendor) {
                    has_nvidia_drm = true;
                    break;
                }
            }
        }
    }
    let nvidia_driver_version = std::fs::read_to_string("/proc/driver/nvidia/version")
        .ok()
        .map(|s| s.lines().next().unwrap_or("").trim().to_owned())
        .filter(|s| !s.is_empty());
    LinuxSessionProbe {
        wayland_display: std::env::var("WAYLAND_DISPLAY").ok(),
        xdg_session_type: std::env::var("XDG_SESSION_TYPE").ok(),
        tier_override_env: std::env::var("NUVIO_LINUX_TIER").ok(),
        has_nvidia_drm,
        nvidia_driver_version,
        persisted_tier2_reason: None,
    }
}

/// Returns the recommended environment variables for `plan` so callers can pass them
/// when spawning child processes instead of mutating process-wide env at runtime.
pub fn required_boot_env(plan: &LinuxBootPlan) -> Vec<(&'static str, &'static str)> {
    let mut vars = Vec::new();
    if plan.set_nv_disable_explicit_sync && std::env::var_os("__NV_DISABLE_EXPLICIT_SYNC").is_none()
    {
        vars.push(("__NV_DISABLE_EXPLICIT_SYNC", "1"));
    }
    if plan.force_x11_backend && std::env::var_os("GDK_BACKEND").is_none() {
        vars.push(("GDK_BACKEND", "x11"));
    }
    if plan.allow_disable_compositing
        && std::env::var_os("WEBKIT_DISABLE_COMPOSITING_MODE").is_none()
    {
        vars.push(("WEBKIT_DISABLE_COMPOSITING_MODE", "1"));
    }
    vars
}

#[cfg(target_os = "linux")]
pub fn apply_boot_env(plan: &LinuxBootPlan) {
    // Never mutate process environment via `std::env::set_var` at runtime (UB in multi-threaded
    // Rust 2024). Callers should supply `required_boot_env(plan)` via launcher env / Command::env.
    let missing = required_boot_env(plan);
    if !missing.is_empty() {
        tracing::warn!(
            target: "nuvio_mpv",
            missing = ?missing,
            "Linux boot environment overrides not set prior to launch; skipping runtime set_var"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_probe_matrix_covers_tier1_and_tier2() {
        assert!(is_nvidia_pci_vendor("0x10de\n"));
        assert!(!is_nvidia_pci_vendor("0x1002\n"));

        let wayland_nv = probe_linux_plan(&LinuxSessionProbe {
            wayland_display: Some("wayland-0".into()),
            has_nvidia_drm: true,
            ..Default::default()
        });
        assert_eq!(wayland_nv.tier, LinuxRenderTier::Tier1Transparent);
        assert!(wayland_nv.set_nv_disable_explicit_sync);
        assert!(!wayland_nv.allow_disable_compositing);

        let wayland_amd = probe_linux_plan(&LinuxSessionProbe {
            xdg_session_type: Some("wayland".into()),
            has_nvidia_drm: false,
            ..Default::default()
        });
        assert_eq!(wayland_amd.tier, LinuxRenderTier::Tier1Transparent);
        assert!(!wayland_amd.set_nv_disable_explicit_sync);

        let x11_forced_tier2 = probe_linux_plan(&LinuxSessionProbe {
            xdg_session_type: Some("wayland".into()),
            tier_override_env: Some("2".into()),
            has_nvidia_drm: true,
            ..Default::default()
        });
        assert_eq!(x11_forced_tier2.tier, LinuxRenderTier::Tier2XComposite);
        assert!(x11_forced_tier2.force_x11_backend);
        assert!(x11_forced_tier2.allow_disable_compositing);
        assert_eq!(x11_forced_tier2.hwdec, "nvdec-copy");

        let persisted_tier2 = probe_linux_plan(&LinuxSessionProbe {
            persisted_tier2_reason: Some("EGL Error 71".into()),
            ..Default::default()
        });
        assert_eq!(persisted_tier2.tier, LinuxRenderTier::Tier2XComposite);
        assert_eq!(persisted_tier2.hwdec, "auto-copy");
    }

    #[test]
    fn xcomposite_watchdog_and_backoff() {
        let mut s = XCompositeOverlayState::default();
        let seq1 = s.should_snapshot(false).expect("initial dirty frame");
        assert!(s.should_snapshot(true).is_none());
        s.on_command_reply(seq1);
        assert!(s.overlay_visible);

        // Idle backoff skips 89 ticks then snapshots on tick 90.
        for _ in 0..89 {
            assert!(s.should_snapshot(false).is_none());
        }
        let seq2 = s.should_snapshot(false).expect("90th idle tick");

        // 30 stuck ticks reset in-flight command; two resets hide overlay.
        for _ in 0..30 {
            assert!(s.should_snapshot(true).is_none());
        }
        assert_eq!(s.consecutive_resets, 1);
        assert!(s.overlay_visible);
        let seq3 = s.should_snapshot(true).unwrap();
        assert_ne!(seq2, seq3);
        for _ in 0..30 {
            assert!(s.should_snapshot(true).is_none());
        }
        assert_eq!(s.consecutive_resets, 2);
        assert!(!s.overlay_visible);
    }

    #[test]
    fn webkit_memory_policy_scales_monotonically_with_ram_tier() {
        let low = resolve_webkit_memory_policy(RamTier::Low);
        let standard = resolve_webkit_memory_policy(RamTier::Standard);
        let high = resolve_webkit_memory_policy(RamTier::High);

        assert!(low.memory_limit_mb <= standard.memory_limit_mb);
        assert!(standard.memory_limit_mb <= high.memory_limit_mb);

        for policy in [low, standard, high] {
            assert!(policy.memory_limit_mb > 0);
            assert!(policy.conservative_threshold > 0.0);
            assert!(policy.conservative_threshold < policy.strict_threshold);
            assert!(policy.strict_threshold < 1.0);
            assert!(policy.poll_interval_secs > 0.0);
            assert!(policy.kill_threshold == 0.0 || policy.kill_threshold > policy.strict_threshold);
        }
    }
}
