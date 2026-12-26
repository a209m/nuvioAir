use serde::{Deserialize, Serialize};

pub const DEFAULT_WIDTH: i32 = 1280;
pub const DEFAULT_HEIGHT: i32 = 820;
pub const MIN_WIDTH: i32 = 800;
pub const MIN_HEIGHT: i32 = 520;
pub const MIN_USABLE_SIZE: i32 = 200;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MonitorWorkArea {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub scale_factor: f64,
}

impl MonitorWorkArea {
    fn contains_center(&self, cx: i64, cy: i64) -> bool {
        if self.width <= 0 || self.height <= 0 {
            return false;
        }
        let left = i64::from(self.x);
        let top = i64::from(self.y);
        let right = left + i64::from(self.width);
        let bottom = top + i64::from(self.height);
        cx >= left && cx < right && cy >= top && cy < bottom
    }
}

fn effective_scale(scale_factor: f64) -> f64 {
    if scale_factor.is_finite() {
        scale_factor.max(1.0)
    } else {
        1.0
    }
}

fn scale_px(logical: i32, scale_factor: f64) -> i32 {
    (f64::from(logical) * effective_scale(scale_factor)).round() as i32
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowBounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
}

fn centered_default(primary: &MonitorWorkArea) -> WindowBounds {
    let area_w = primary.width.max(1);
    let area_h = primary.height.max(1);
    let default_w = scale_px(DEFAULT_WIDTH, primary.scale_factor);
    let default_h = scale_px(DEFAULT_HEIGHT, primary.scale_factor);
    let min_w = scale_px(MIN_WIDTH, primary.scale_factor);
    let min_h = scale_px(MIN_HEIGHT, primary.scale_factor);
    let width = default_w.min(area_w).max(min_w.min(area_w));
    let height = default_h.min(area_h).max(min_h.min(area_h));
    let x = primary.x.saturating_add((primary.width - width) / 2);
    let y = primary.y.saturating_add((primary.height - height) / 2);
    WindowBounds {
        x,
        y,
        width,
        height,
        maximized: false,
    }
}

/// Validates saved floating window bounds against connected monitor work areas (physical px).
/// Scales logical defaults/minimums by the target monitor's `scale_factor.max(1.0)`.
/// Rejects slivers (`< MIN_USABLE_SIZE * scale`) and offscreen rects, falling back to
/// `1280×820` logical centered (and clamped) on `monitors[0]`.
pub fn validate_restore_bounds(
    saved: Option<&WindowBounds>,
    monitors: &[MonitorWorkArea],
) -> WindowBounds {
    let Some(primary) = monitors.first() else {
        return WindowBounds {
            x: 0,
            y: 0,
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            maximized: false,
        };
    };

    let Some(saved) = saved else {
        return centered_default(primary);
    };

    if saved.width <= 0 || saved.height <= 0 {
        return centered_default(primary);
    }

    let cx = i64::from(saved.x) + i64::from(saved.width) / 2;
    let cy = i64::from(saved.y) + i64::from(saved.height) / 2;
    let Some(target) = monitors.iter().find(|m| m.contains_center(cx, cy)) else {
        return centered_default(primary);
    };

    let min_usable = scale_px(MIN_USABLE_SIZE, target.scale_factor);
    if saved.width < min_usable || saved.height < min_usable {
        return centered_default(primary);
    }

    let min_w = scale_px(MIN_WIDTH, target.scale_factor).min(target.width.max(1));
    let min_h = scale_px(MIN_HEIGHT, target.scale_factor).min(target.height.max(1));
    WindowBounds {
        x: saved.x,
        y: saved.y,
        width: saved.width.max(min_w),
        height: saved.height.max(min_h),
        maximized: saved.maximized,
    }
}

/// Returns `true` only when the window is floating and large enough to be usable.
pub fn should_persist_bounds(
    is_minimized: bool,
    is_fullscreen: bool,
    is_maximized: bool,
    width: i32,
    height: i32,
) -> bool {
    !is_minimized
        && !is_fullscreen
        && !is_maximized
        && width >= MIN_USABLE_SIZE
        && height >= MIN_USABLE_SIZE
}

/// Computes maximized bounds strictly inside the monitor's work area (`rcWork`),
/// preventing taskbar overlap on secondary monitors.
pub fn maximized_bounds_for_monitor(monitor: &MonitorWorkArea) -> WindowBounds {
    WindowBounds {
        x: monitor.x,
        y: monitor.y,
        width: monitor.width.max(0),
        height: monitor.height.max(0),
        maximized: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn primary_1080p() -> MonitorWorkArea {
        MonitorWorkArea {
            x: 0,
            y: 0,
            width: 1920,
            height: 1040, // 40px taskbar
            scale_factor: 1.0,
        }
    }

    #[test]
    fn none_saved_centers_default_on_primary() {
        let out = validate_restore_bounds(None, &[primary_1080p()]);
        assert_eq!(
            out,
            WindowBounds {
                x: 320,
                y: 110,
                width: DEFAULT_WIDTH,
                height: DEFAULT_HEIGHT,
                maximized: false,
            }
        );
    }

    #[test]
    fn rejects_sliver_dimensions() {
        let sliver = WindowBounds {
            x: 100,
            y: 100,
            width: 1,
            height: 38,
            maximized: false,
        };
        let out = validate_restore_bounds(Some(&sliver), &[primary_1080p()]);
        assert_eq!(out.width, DEFAULT_WIDTH);
        assert_eq!(out.height, DEFAULT_HEIGHT);
        assert_eq!(out.x, 320);
    }

    #[test]
    fn clamps_valid_small_window_to_minimum() {
        let small = WindowBounds {
            x: 200,
            y: 150,
            width: 300,
            height: 250,
            maximized: false,
        };
        let out = validate_restore_bounds(Some(&small), &[primary_1080p()]);
        assert_eq!(out.width, MIN_WIDTH);
        assert_eq!(out.height, MIN_HEIGHT);
        assert_eq!(out.x, 200);
        assert_eq!(out.y, 150);
    }

    #[test]
    fn rejects_offscreen_disconnected_monitor_center() {
        let offscreen = WindowBounds {
            x: 2200,
            y: 100,
            width: 1280,
            height: 820,
            maximized: true,
        };
        let out = validate_restore_bounds(Some(&offscreen), &[primary_1080p()]);
        assert_eq!(out, centered_default(&primary_1080p()));
    }

    #[test]
    fn accepts_secondary_monitor_and_clamps_small_primary_default() {
        let secondary = MonitorWorkArea {
            x: -1920,
            y: 0,
            width: 1920,
            height: 1080,
            scale_factor: 1.25,
        };
        let saved = WindowBounds {
            x: -1600,
            y: 120,
            width: 1280,
            height: 820,
            maximized: false,
        };
        assert_eq!(
            validate_restore_bounds(Some(&saved), &[primary_1080p(), secondary]),
            WindowBounds {
                x: -1600,
                y: 120,
                width: 1280,
                height: 820,
                maximized: false,
            }
        );

        let tiny = MonitorWorkArea {
            x: 0,
            y: 0,
            width: 1024,
            height: 700,
            scale_factor: 1.0,
        };
        let fallback = validate_restore_bounds(None, &[tiny]);
        assert_eq!(fallback.width, 1024);
        assert_eq!(fallback.height, 700);
        assert_eq!(fallback.x, 0);
        assert_eq!(fallback.y, 0);
    }

    #[test]
    fn persist_guard_blocks_non_floating_and_slivers() {
        assert!(should_persist_bounds(false, false, false, 1280, 820));
        assert!(should_persist_bounds(false, false, false, 200, 200));
        assert!(!should_persist_bounds(true, false, false, 1280, 820));
        assert!(!should_persist_bounds(false, true, false, 1280, 820));
        assert!(!should_persist_bounds(false, false, true, 1280, 820));
        assert!(!should_persist_bounds(false, false, false, 199, 820));
        assert!(!should_persist_bounds(false, false, false, 800, 199));
    }

    #[test]
    fn maximized_bounds_respect_monitor_work_area() {
        let secondary = MonitorWorkArea {
            x: 1920,
            y: 48,
            width: 2560,
            height: 1392,
            scale_factor: 1.5,
        };
        assert_eq!(
            maximized_bounds_for_monitor(&secondary),
            WindowBounds {
                x: 1920,
                y: 48,
                width: 2560,
                height: 1392,
                maximized: true,
            }
        );
    }

    #[test]
    fn empty_monitor_list_and_extreme_coords_do_not_panic() {
        let out = validate_restore_bounds(None, &[]);
        assert_eq!(out.width, DEFAULT_WIDTH);
        let extreme = WindowBounds {
            x: i32::MAX,
            y: i32::MAX,
            width: 1280,
            height: 820,
            maximized: false,
        };
        let recovered = validate_restore_bounds(Some(&extreme), &[primary_1080p()]);
        assert_eq!(recovered, centered_default(&primary_1080p()));
    }

    #[test]
    fn hidpi_2x_centers_default_as_2560x1640_physical() {
        let uhd_2x = MonitorWorkArea {
            x: 0,
            y: 0,
            width: 3840,
            height: 2160,
            scale_factor: 2.0,
        };
        let out = validate_restore_bounds(None, &[uhd_2x]);
        assert_eq!(
            out,
            WindowBounds {
                x: 640,
                y: 260,
                width: 2560,
                height: 1640,
                maximized: false,
            }
        );

        // Sliver under scaled MIN_USABLE_SIZE (400px) resets to centered 2560x1640.
        let scaled_sliver = WindowBounds {
            x: 100,
            y: 100,
            width: 350,
            height: 350,
            maximized: false,
        };
        assert_eq!(validate_restore_bounds(Some(&scaled_sliver), &[uhd_2x]), out);

        // Valid small window on 2.0x clamps to 1600x1040 physical (800x520 logical).
        let small_2x = WindowBounds {
            x: 200,
            y: 200,
            width: 1000,
            height: 600,
            maximized: false,
        };
        let clamped_2x = validate_restore_bounds(Some(&small_2x), &[uhd_2x]);
        assert_eq!(clamped_2x.width, 1600);
        assert_eq!(clamped_2x.height, 1040);
    }

    #[test]
    fn mixed_2x_and_1x_monitors_apply_target_monitor_scale() {
        let primary_2x = MonitorWorkArea {
            x: 0,
            y: 0,
            width: 3840,
            height: 2160,
            scale_factor: 2.0,
        };
        let secondary_1x = MonitorWorkArea {
            x: 3840,
            y: 0,
            width: 1920,
            height: 1080,
            scale_factor: 1.0,
        };
        // Window on 1.0x secondary uses 1.0x minimums (800x520), NOT primary's 2.0x (1600x1040).
        let on_1x = WindowBounds {
            x: 4000,
            y: 100,
            width: 700,
            height: 450,
            maximized: false,
        };
        assert_eq!(
            validate_restore_bounds(Some(&on_1x), &[primary_2x, secondary_1x]),
            WindowBounds {
                x: 4000,
                y: 100,
                width: 800,
                height: 520,
                maximized: false,
            }
        );

        // Window straddling border with majority overlap on 2.0x uses 2.0x minimums.
        let mostly_2x = WindowBounds {
            x: 3100,
            y: 100,
            width: 900,
            height: 600,
            maximized: false,
        };
        let res = validate_restore_bounds(Some(&mostly_2x), &[primary_2x, secondary_1x]);
        assert_eq!(res.width, 1600);
        assert_eq!(res.height, 1040);
    }

    #[test]
    fn disconnected_monitor_border_overhang_falls_back_to_primary() {
        let primary = MonitorWorkArea {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale_factor: 1.0,
        };
        let expected = centered_default(&primary);

        // Window from unplugged right-hand monitor with 8px DWM invisible border overhang on primary.
        let right_overhang = WindowBounds {
            x: 1912,
            y: -8,
            width: 1936,
            height: 1096,
            maximized: false,
        };
        assert_eq!(validate_restore_bounds(Some(&right_overhang), &[primary]), expected);

        // 1px corner overlap at bottom-right.
        let corner_1px = WindowBounds {
            x: 1919,
            y: 1039,
            width: 1280,
            height: 820,
            maximized: false,
        };
        assert_eq!(validate_restore_bounds(Some(&corner_1px), &[primary]), expected);

        // Titlebar 819px above top edge with 1px bottom sliver visible.
        let top_offscreen = WindowBounds {
            x: 0,
            y: -819,
            width: 1280,
            height: 820,
            maximized: false,
        };
        assert_eq!(validate_restore_bounds(Some(&top_offscreen), &[primary]), expected);
    }
}
