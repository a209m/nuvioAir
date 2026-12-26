use serde::{Deserialize, Serialize};

pub const AUTOSCROLL_DEAD_ZONE: f64 = 15.0;
pub const AUTOSCROLL_GAIN: f64 = 0.04;
pub const AUTOSCROLL_EXPONENT: f64 = 2.2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum X11MouseAction {
    Back,
    HorizWheel(i8),
    PlayerSeekSeconds(i32),
    PassThrough,
}

/// Normalizes Linux X11 extended mouse buttons (matching `a1` §4.2 & `c1` §2.2):
/// - `6` -> `Back`
/// - `4` / `5` -> `HorizWheel(-1 / +1)` (never Back/Forward)
/// - `8` / `9` inside player -> `PlayerSeekSeconds(-10 / +10)`
pub const fn remap_x11_button(button: u32, in_player: bool) -> X11MouseAction {
    match button {
        6 => X11MouseAction::Back,
        4 => X11MouseAction::HorizWheel(-1),
        5 => X11MouseAction::HorizWheel(1),
        8 if in_player => X11MouseAction::PlayerSeekSeconds(-10),
        9 if in_player => X11MouseAction::PlayerSeekSeconds(10),
        _ => X11MouseAction::PassThrough,
    }
}

/// Chromium/Blink middle-click autoscroll velocity curve (DIP/s):
/// `sign(d) * 0.04 * (|d| - dead_zone)^2.2 / display_scale`, zero inside `dead_zone`.
pub fn autoscroll_velocity(delta: f64, display_scale: f64) -> f64 {
    let abs = delta.abs();
    if abs <= AUTOSCROLL_DEAD_ZONE || !delta.is_finite() {
        return 0.0;
    }
    let raw = delta.signum() * AUTOSCROLL_GAIN * (abs - AUTOSCROLL_DEAD_ZONE).powf(AUTOSCROLL_EXPONENT);
    if display_scale.is_finite() && display_scale > 0.0 {
        raw / display_scale
    } else {
        raw
    }
}

pub fn autoscroll_velocity_2d(dx: f64, dy: f64, display_scale: f64) -> (f64, f64) {
    (
        autoscroll_velocity(dx, display_scale),
        autoscroll_velocity(dy, display_scale),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x11_button_remap_covers_wheel_back_and_player_seek() {
        assert_eq!(remap_x11_button(6, false), X11MouseAction::Back);
        assert_eq!(remap_x11_button(4, false), X11MouseAction::HorizWheel(-1));
        assert_eq!(remap_x11_button(5, false), X11MouseAction::HorizWheel(1));
        assert_eq!(remap_x11_button(8, true), X11MouseAction::PlayerSeekSeconds(-10));
        assert_eq!(remap_x11_button(9, true), X11MouseAction::PlayerSeekSeconds(10));
        assert_eq!(remap_x11_button(8, false), X11MouseAction::PassThrough);
        assert_eq!(remap_x11_button(9, false), X11MouseAction::PassThrough);
        assert_eq!(remap_x11_button(1, true), X11MouseAction::PassThrough);
    }

    #[test]
    fn blink_autoscroll_curve_respects_dead_zone_symmetry_and_scale() {
        assert_eq!(autoscroll_velocity(0.0, 1.0), 0.0);
        assert_eq!(autoscroll_velocity(15.0, 1.0), 0.0);
        assert_eq!(autoscroll_velocity(-15.0, 1.0), 0.0);

        let pos = autoscroll_velocity(65.0, 1.0);
        let neg = autoscroll_velocity(-65.0, 1.0);
        let expected = 0.04 * 50.0f64.powf(2.2);
        assert!((pos - expected).abs() < 1e-6);
        assert!((neg + expected).abs() < 1e-6);

        let scaled = autoscroll_velocity(65.0, 2.0);
        assert!((scaled - expected / 2.0).abs() < 1e-6);
        assert_eq!(autoscroll_velocity_2d(10.0, 65.0, 1.0), (0.0, expected));
    }
}
