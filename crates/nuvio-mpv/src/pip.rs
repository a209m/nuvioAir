use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use serde::{Deserialize, Serialize};

pub const MIN_PIP_WIDTH: i32 = 320;
pub const MIN_PIP_HEIGHT: i32 = 180;
pub const DEFAULT_PIP_WIDTH: i32 = 480;
pub const DEFAULT_INSET_PX: i32 = 24;
pub const DEFAULT_PIP_ASPECT: f32 = 16.0 / 9.0;
pub const PIP_RESIZE_BORDER_PX: i32 = 8;

/// Lock-free aspect-ratio cell using `AtomicU32` (`f32::to_bits`) so Win32 `WM_SIZING`
/// never blocks on `libmpv` or takes a mutex.
#[derive(Debug)]
pub struct PipAspectLock {
    bits: AtomicU32,
}

impl Default for PipAspectLock {
    fn default() -> Self {
        Self::new(DEFAULT_PIP_ASPECT)
    }
}

impl PipAspectLock {
    pub fn new(aspect: f32) -> Self {
        Self {
            bits: AtomicU32::new(sanitize_aspect(aspect).to_bits()),
        }
    }

    pub fn store(&self, aspect: f32) {
        if let Some(valid) = valid_aspect(aspect) {
            self.bits.store(valid.to_bits(), Ordering::Release);
        }
    }

    pub fn load(&self) -> f32 {
        sanitize_aspect(f32::from_bits(self.bits.load(Ordering::Acquire)))
    }
}

fn valid_aspect(aspect: f32) -> Option<f32> {
    (aspect.is_finite() && (0.2..=8.0).contains(&aspect)).then_some(aspect)
}

fn sanitize_aspect(aspect: f32) -> f32 {
    valid_aspect(aspect).unwrap_or(DEFAULT_PIP_ASPECT)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PipBounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkArea {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl WorkArea {
    pub fn right(self) -> i32 {
        self.x.saturating_add(self.width)
    }

    pub fn bottom(self) -> i32 {
        self.y.saturating_add(self.height)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MinPipSize {
    pub width: i32,
    pub height: i32,
}

impl Default for MinPipSize {
    fn default() -> Self {
        Self {
            width: MIN_PIP_WIDTH,
            height: MIN_PIP_HEIGHT,
        }
    }
}

/// All 8 PiP resize edges matching Win32 `WMSZ_*` (`1..=8`) and `WM_NCHITTEST` (`10..=17`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PipResizeEdge {
    Left,
    Right,
    Top,
    TopLeft,
    TopRight,
    Bottom,
    BottomLeft,
    BottomRight,
}

impl PipResizeEdge {
    pub fn from_wmsz(wmsz: u32) -> Option<Self> {
        match wmsz {
            1 => Some(Self::Left),
            2 => Some(Self::Right),
            3 => Some(Self::Top),
            4 => Some(Self::TopLeft),
            5 => Some(Self::TopRight),
            6 => Some(Self::Bottom),
            7 => Some(Self::BottomLeft),
            8 => Some(Self::BottomRight),
            _ => None,
        }
    }

    pub fn from_hit_test(ht: i32) -> Option<Self> {
        match ht {
            10 => Some(Self::Left),
            11 => Some(Self::Right),
            12 => Some(Self::Top),
            13 => Some(Self::TopLeft),
            14 => Some(Self::TopRight),
            15 => Some(Self::Bottom),
            16 => Some(Self::BottomLeft),
            17 => Some(Self::BottomRight),
            _ => None,
        }
    }

    pub fn to_hit_test(self) -> i32 {
        match self {
            Self::Left => 10,
            Self::Right => 11,
            Self::Top => 12,
            Self::TopLeft => 13,
            Self::TopRight => 14,
            Self::Bottom => 15,
            Self::BottomLeft => 16,
            Self::BottomRight => 17,
        }
    }
}

/// Computes minimum aspect-locked dimensions ensuring both `width >= min.width` and `height >= min.height`.
pub fn effective_min_size(aspect: f32, min: MinPipSize) -> (i32, i32) {
    let ratio = sanitize_aspect(aspect) as f64;
    let min_w = min.width.max(1);
    let min_h = min.height.max(1);
    let eff_w = min_w.max((min_h as f64 * ratio).ceil() as i32);
    let eff_h = min_h.max((eff_w as f64 / ratio).round() as i32);
    (eff_w, eff_h)
}

/// Computes default bottom-right anchored PiP bounds inside `work_area` with `DEFAULT_INSET_PX`,
/// scaling uniformly by `aspect` when the work area is smaller than the default footprint.
pub fn default_pip_bounds(work_area: WorkArea, aspect: f32) -> PipBounds {
    let ratio = sanitize_aspect(aspect) as f64;
    let (eff_w, eff_h) = effective_min_size(aspect, MinPipSize::default());
    let mut width = DEFAULT_PIP_WIDTH.max(eff_w);
    let mut height = ((width as f64 / ratio).round() as i32).max(eff_h);
    let avail_w = (work_area.width - DEFAULT_INSET_PX * 2)
        .max(1)
        .min(work_area.width.max(1));
    let avail_h = (work_area.height - DEFAULT_INSET_PX * 2)
        .max(1)
        .min(work_area.height.max(1));
    if width > avail_w || height > avail_h {
        let scale = (avail_w as f64 / width as f64).min(avail_h as f64 / height as f64);
        width = ((width as f64 * scale).floor() as i32).max(1);
        height = ((width as f64 / ratio).round() as i32).max(1);
        if height > avail_h {
            height = avail_h;
            width = ((height as f64 * ratio).round() as i32).clamp(1, avail_w);
        }
    }
    let raw = PipBounds {
        x: work_area.right() - width - DEFAULT_INSET_PX,
        y: work_area.bottom() - height - DEFAULT_INSET_PX,
        width,
        height,
    };
    clamp_pip_bounds(raw, work_area, MinPipSize { width: 1, height: 1 })
}

/// Clamps PiP size and position strictly inside the monitor `work_area`.
pub fn clamp_pip_bounds(bounds: PipBounds, work_area: WorkArea, min: MinPipSize) -> PipBounds {
    let max_w = work_area.width.max(1);
    let max_h = work_area.height.max(1);
    let width = bounds.width.clamp(min.width.min(max_w), max_w);
    let height = bounds.height.clamp(min.height.min(max_h), max_h);
    let max_x = work_area.right() - width;
    let max_y = work_area.bottom() - height;
    let x = bounds.x.clamp(work_area.x, max_x.max(work_area.x));
    let y = bounds.y.clamp(work_area.y, max_y.max(work_area.y));
    PipBounds {
        x,
        y,
        width,
        height,
    }
}

/// Pure aspect-locked resize calculator for all 8 window edges, pinning the opposite anchor edge/corner.
pub fn aspect_locked_resize(
    edge: PipResizeEdge,
    new_rect: PipBounds,
    aspect: f32,
    min: MinPipSize,
) -> PipBounds {
    let ratio = sanitize_aspect(aspect) as f64;
    let (min_w, min_h) = effective_min_size(aspect, min);
    let cur_w = new_rect.width.max(1);
    let cur_h = new_rect.height.max(1);
    let right = new_rect.x.saturating_add(cur_w);
    let bottom = new_rect.y.saturating_add(cur_h);

    let from_width = |w_raw: i32| -> (i32, i32) {
        let w = w_raw.max(min_w);
        let h = ((w as f64 / ratio).round() as i32).max(min_h);
        (w, h)
    };
    let from_height = |h_raw: i32| -> (i32, i32) {
        let h = h_raw.max(min_h);
        let w = ((h as f64 * ratio).round() as i32).max(min_w);
        (w, h)
    };
    let from_corner = || -> (i32, i32) {
        if (cur_w as f64 / cur_h as f64) > ratio {
            from_width(cur_w)
        } else {
            from_height(cur_h)
        }
    };

    match edge {
        PipResizeEdge::Left => {
            let (w, h) = from_width(cur_w);
            PipBounds {
                x: right - w,
                y: new_rect.y,
                width: w,
                height: h,
            }
        }
        PipResizeEdge::Right => {
            let (w, h) = from_width(cur_w);
            PipBounds {
                x: new_rect.x,
                y: new_rect.y,
                width: w,
                height: h,
            }
        }
        PipResizeEdge::Top => {
            let (w, h) = from_height(cur_h);
            PipBounds {
                x: new_rect.x,
                y: bottom - h,
                width: w,
                height: h,
            }
        }
        PipResizeEdge::Bottom => {
            let (w, h) = from_height(cur_h);
            PipBounds {
                x: new_rect.x,
                y: new_rect.y,
                width: w,
                height: h,
            }
        }
        PipResizeEdge::BottomRight => {
            let (w, h) = from_corner();
            PipBounds {
                x: new_rect.x,
                y: new_rect.y,
                width: w,
                height: h,
            }
        }
        PipResizeEdge::BottomLeft => {
            let (w, h) = from_corner();
            PipBounds {
                x: right - w,
                y: new_rect.y,
                width: w,
                height: h,
            }
        }
        PipResizeEdge::TopRight => {
            let (w, h) = from_corner();
            PipBounds {
                x: new_rect.x,
                y: bottom - h,
                width: w,
                height: h,
            }
        }
        PipResizeEdge::TopLeft => {
            let (w, h) = from_corner();
            PipBounds {
                x: right - w,
                y: bottom - h,
                width: w,
                height: h,
            }
        }
    }
}

/// Platform capability check for PiP (`P1-15`: Linux Wayland vs X11 gating).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PipCapability {
    Supported,
    /// Native Wayland restricts global window positioning/always-on-top; requires compositor support or X11/XWayland.
    WaylandRestricted { reason: String },
    Unsupported { reason: String },
}

impl PipCapability {
    pub fn is_supported(&self) -> bool {
        matches!(self, Self::Supported)
    }
}

pub fn evaluate_linux_pip_capability(is_wayland: bool, x11_available: bool) -> PipCapability {
    if is_wayland && !x11_available {
        PipCapability::WaylandRestricted {
            reason: "pure Wayland session disallows client global PiP placement".to_owned(),
        }
    } else if x11_available {
        PipCapability::Supported
    } else {
        PipCapability::Unsupported {
            reason: "no X11/Wayland display available".to_owned(),
        }
    }
}

pub fn current_pip_capability() -> PipCapability {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        PipCapability::Supported
    }
    #[cfg(target_os = "linux")]
    {
        let is_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
            || std::env::var("XDG_SESSION_TYPE")
                .is_ok_and(|v| v.eq_ignore_ascii_case("wayland"));
        let x11_available = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
        evaluate_linux_pip_capability(is_wayland, x11_available)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        PipCapability::Unsupported {
            reason: "unsupported operating system".to_owned(),
        }
    }
}

/// Pure PiP state machine holding geometry, lock flag, and shared lock-free aspect ratio.
#[derive(Debug, Clone)]
pub struct PipState {
    pub active: bool,
    pub locked: bool,
    pub bounds: PipBounds,
    pub saved_main_bounds: Option<PipBounds>,
    pub capability: PipCapability,
    aspect: Arc<PipAspectLock>,
}

impl PipState {
    pub fn new(aspect: Arc<PipAspectLock>, capability: PipCapability) -> Self {
        Self {
            active: false,
            locked: false,
            bounds: PipBounds {
                x: 0,
                y: 0,
                width: DEFAULT_PIP_WIDTH,
                height: (DEFAULT_PIP_WIDTH as f32 / DEFAULT_PIP_ASPECT).round() as i32,
            },
            saved_main_bounds: None,
            capability,
            aspect,
        }
    }

    pub fn aspect_lock(&self) -> Arc<PipAspectLock> {
        Arc::clone(&self.aspect)
    }

    pub fn update_video_aspect(&self, aspect: f32) {
        self.aspect.store(aspect);
    }

    pub fn enter(&mut self, main_bounds: PipBounds, work_area: WorkArea) -> Option<PipBounds> {
        if !self.capability.is_supported() {
            return None;
        }
        if !self.active {
            self.saved_main_bounds = Some(main_bounds);
            self.bounds = default_pip_bounds(work_area, self.aspect.load());
            self.active = true;
            self.locked = false;
        }
        Some(self.bounds)
    }

    pub fn exit(&mut self) -> Option<PipBounds> {
        if !self.active {
            return None;
        }
        self.active = false;
        self.locked = false;
        self.saved_main_bounds.take()
    }

    pub fn set_locked(&mut self, locked: bool) {
        if self.active {
            self.locked = locked;
        }
    }

    pub fn toggle_lock(&mut self) -> bool {
        if self.active {
            self.locked = !self.locked;
        }
        self.locked
    }

    pub fn drag_by(&mut self, dx: i32, dy: i32, work_area: WorkArea) -> Option<PipBounds> {
        if !self.active || self.locked {
            return None;
        }
        let next = PipBounds {
            x: self.bounds.x.saturating_add(dx),
            y: self.bounds.y.saturating_add(dy),
            width: self.bounds.width,
            height: self.bounds.height,
        };
        self.bounds = clamp_pip_bounds(next, work_area, MinPipSize::default());
        Some(self.bounds)
    }

    pub fn resize(
        &mut self,
        edge: PipResizeEdge,
        new_rect: PipBounds,
        work_area: WorkArea,
    ) -> Option<PipBounds> {
        if !self.active || self.locked {
            return None;
        }
        let aspect = self.aspect.load();
        let mut resized = aspect_locked_resize(edge, new_rect, aspect, MinPipSize::default());
        let max_w = work_area.width.max(1);
        let max_h = work_area.height.max(1);
        let min_for_clamp = if resized.width > max_w || resized.height > max_h {
            let ratio = sanitize_aspect(aspect) as f64;
            let scale = (max_w as f64 / resized.width as f64)
                .min(max_h as f64 / resized.height as f64);
            let mut w = ((resized.width as f64 * scale).floor() as i32).clamp(1, max_w);
            let mut h = ((w as f64 / ratio).round() as i32).max(1);
            if h > max_h {
                h = max_h;
                w = ((h as f64 * ratio).round() as i32).clamp(1, max_w);
            }
            resized.width = w;
            resized.height = h;
            MinPipSize { width: 1, height: 1 }
        } else {
            MinPipSize::default()
        };
        self.bounds = clamp_pip_bounds(resized, work_area, min_for_clamp);
        Some(self.bounds)
    }
}

/// Pure `WM_NCHITTEST` border classifier (reusable across tests and Windows hook).
pub fn pip_hit_test(rect: PipBounds, cursor_x: i32, cursor_y: i32, border_px: i32) -> i32 {
    let right = rect.x.saturating_add(rect.width);
    let bottom = rect.y.saturating_add(rect.height);
    let b = border_px.max(1);
    let left = cursor_x >= rect.x && cursor_x < rect.x.saturating_add(b);
    let is_right = cursor_x < right && cursor_x >= right.saturating_sub(b);
    let top = cursor_y >= rect.y && cursor_y < rect.y.saturating_add(b);
    let is_bottom = cursor_y < bottom && cursor_y >= bottom.saturating_sub(b);

    match (top, is_bottom, left, is_right) {
        (true, _, true, _) => PipResizeEdge::TopLeft.to_hit_test(),
        (true, _, _, true) => PipResizeEdge::TopRight.to_hit_test(),
        (_, true, true, _) => PipResizeEdge::BottomLeft.to_hit_test(),
        (_, true, _, true) => PipResizeEdge::BottomRight.to_hit_test(),
        (_, _, true, _) => PipResizeEdge::Left.to_hit_test(),
        (_, _, _, true) => PipResizeEdge::Right.to_hit_test(),
        (true, _, _, _) => PipResizeEdge::Top.to_hit_test(),
        (_, true, _, _) => PipResizeEdge::Bottom.to_hit_test(),
        _ => 1, // HTCLIENT
    }
}

#[cfg(target_os = "windows")]
mod win_hooks {
    use super::*;
    use windows_sys::Win32::Foundation::{HWND, RECT};
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
    };

    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWCP_ROUND: u32 = 2;

    /// Applies Windows 11 rounded corners (`DWMWCP_ROUND`) to the PiP window.
    pub fn apply_pip_rounded_corners(hwnd: isize) {
        let pref = DWMWCP_ROUND;
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd as HWND,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&pref as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
        }
    }

    /// Toggles always-on-top z-order for the PiP window without stealing focus.
    pub fn set_pip_topmost(hwnd: isize, topmost: bool) {
        let z = if topmost { HWND_TOPMOST } else { HWND_NOTOPMOST };
        unsafe {
            let _ = SetWindowPos(
                hwnd as HWND,
                z,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    /// Lock-free `WM_SIZING` handler reading live `video-params/aspect` from `PipAspectLock`.
    pub fn handle_pip_wm_sizing(edge_wmsz: u32, rect: &mut RECT, aspect_lock: &PipAspectLock) -> bool {
        let Some(edge) = PipResizeEdge::from_wmsz(edge_wmsz) else {
            return false;
        };
        let bounds = PipBounds {
            x: rect.left,
            y: rect.top,
            width: rect.right.saturating_sub(rect.left),
            height: rect.bottom.saturating_sub(rect.top),
        };
        let out = aspect_locked_resize(edge, bounds, aspect_lock.load(), MinPipSize::default());
        rect.left = out.x;
        rect.top = out.y;
        rect.right = out.x.saturating_add(out.width);
        rect.bottom = out.y.saturating_add(out.height);
        true
    }
}

#[cfg(target_os = "windows")]
pub use win_hooks::{apply_pip_rounded_corners, handle_pip_wm_sizing, set_pip_topmost};
