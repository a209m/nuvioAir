use serde::{Deserialize, Serialize};

pub const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
pub const DWMWA_BORDER_COLOR: u32 = 34;
pub const DWMWA_CAPTION_COLOR: u32 = 35;
pub const DWMWA_TEXT_COLOR: u32 = 36;

pub const NUVIO_CHROME_BG_RGB: u32 = 0x0D0D0D;
pub const NUVIO_CHROME_TEXT_RGB: u32 = 0xF5F7F8;

pub const RTX_VSR_FILTER: &str = "d3d11vpp=scale=2:scaling-mode=nvidia";
pub const RTX_TRUE_HDR_FILTER: &str =
    "d3d11vpp=format=x2bgr10:nvidia-true-hdr,format=x2bgr10:transfer=pq:primaries=bt.2020";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoHostMode {
    SameHwnd,
    ChildHwnd,
}

impl VideoHostMode {
    pub fn from_env() -> Self {
        match std::env::var("NUVIO_WIN_VIDEO_HOST")
            .ok()
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("child") | Some("child-hwnd") => Self::ChildHwnd,
            _ => Self::SameHwnd,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::SameHwnd => "same-hwnd",
            Self::ChildHwnd => "child-hwnd",
        }
    }
}

/// Builds Windows `d3d11vpp` filter chain. True HDR is strictly gated on SDR gamma not in `{pq, hlg}`.
pub fn build_rtx_vf_chain(vsr_enabled: bool, true_hdr_enabled: bool, gamma: Option<&str>) -> String {
    let mut filters = Vec::new();
    if vsr_enabled {
        filters.push(RTX_VSR_FILTER);
    }
    if true_hdr_enabled && is_sdr_gamma(gamma) {
        filters.push(RTX_TRUE_HDR_FILTER);
    }
    filters.join(",")
}

pub fn is_sdr_gamma(gamma: Option<&str>) -> bool {
    let Some(g) = gamma.map(str::trim).filter(|s| !s.is_empty()) else {
        // Default unknown gamma conservatively to false so we never force True HDR over HDR content before reconfig.
        return false;
    };
    let lower = g.to_ascii_lowercase();
    lower != "pq" && lower != "hlg" && lower != "st2084" && lower != "arib-std-b67"
}

pub fn rgb_to_colorref(rgb: u32) -> u32 {
    let r = (rgb >> 16) & 0xff;
    let g = (rgb >> 8) & 0xff;
    let b = rgb & 0xff;
    (b << 16) | (g << 8) | r
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SavedWindowRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub style: i32,
    pub ex_style: i32,
}

#[cfg(target_os = "windows")]
mod native {
    use super::*;
    use nuvio_core::AppError;
    use windows_sys::Win32::Foundation::{HWND, RECT};
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GWL_EXSTYLE, GWL_STYLE, GetWindowLongW, GetWindowRect,
        HWND_BOTTOM, HWND_TOP, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_NOZORDER, SendMessageW, SetWindowLongW, SetWindowPos, WM_SETREDRAW, WS_CAPTION,
        WS_CHILD, WS_CLIPSIBLINGS, WS_EX_CLIENTEDGE, WS_EX_DLGMODALFRAME, WS_EX_STATICEDGE,
        WS_EX_WINDOWEDGE, WS_THICKFRAME, WS_VISIBLE,
    };

    pub fn apply_dwm_dark_chrome(hwnd: isize, caption_rgb: u32, border_rgb: u32, text_rgb: u32) {
        let hwnd = hwnd as HWND;
        let dark: i32 = 1;
        let caption = rgb_to_colorref(caption_rgb);
        let border = rgb_to_colorref(border_rgb);
        let text = rgb_to_colorref(text_rgb);
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&dark as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_CAPTION_COLOR,
                (&caption as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                (&border as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_TEXT_COLOR,
                (&text as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
        }
    }

    /// Toggles borderless fullscreen with `-1px` height nudge + restore so maximized insets recompute cleanly.
    pub fn set_borderless_fullscreen(
        hwnd: isize,
        fullscreen: bool,
        saved: &mut Option<SavedWindowRect>,
    ) {
        let hwnd = hwnd as HWND;
        unsafe {
            let _ = SendMessageW(hwnd, WM_SETREDRAW, 0, 0);
            if fullscreen {
                let mut rect: RECT = std::mem::zeroed();
                let _ = GetWindowRect(hwnd, &mut rect);
                let style = GetWindowLongW(hwnd, GWL_STYLE);
                let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE);
                if saved.is_none() {
                    *saved = Some(SavedWindowRect {
                        x: rect.left,
                        y: rect.top,
                        width: (rect.right - rect.left).max(800),
                        height: (rect.bottom - rect.top).max(520),
                        style,
                        ex_style,
                    });
                }
                let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                let mut info: MONITORINFO = std::mem::zeroed();
                info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                let _ = GetMonitorInfoW(monitor, &mut info);
                let w = info.rcMonitor.right - info.rcMonitor.left;
                let h = info.rcMonitor.bottom - info.rcMonitor.top;
                let new_style = style & !((WS_CAPTION | WS_THICKFRAME) as i32);
                let new_ex_style = ex_style
                    & !((WS_EX_DLGMODALFRAME
                        | WS_EX_WINDOWEDGE
                        | WS_EX_CLIENTEDGE
                        | WS_EX_STATICEDGE) as i32);
                SetWindowLongW(hwnd, GWL_STYLE, new_style);
                SetWindowLongW(hwnd, GWL_EXSTYLE, new_ex_style);
                // -1px height nudge forces WM_NCCALCSIZE/inset recomputation when entering from maximized.
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOP,
                    info.rcMonitor.left,
                    info.rcMonitor.top,
                    w,
                    (h - 1).max(1),
                    SWP_FRAMECHANGED | SWP_NOACTIVATE,
                );
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOP,
                    info.rcMonitor.left,
                    info.rcMonitor.top,
                    w,
                    h,
                    SWP_NOZORDER | SWP_FRAMECHANGED | SWP_NOACTIVATE,
                );
            } else if let Some(prev) = saved.take() {
                SetWindowLongW(hwnd, GWL_STYLE, prev.style);
                SetWindowLongW(hwnd, GWL_EXSTYLE, prev.ex_style);
                let _ = SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    prev.x,
                    prev.y,
                    prev.width,
                    prev.height,
                    SWP_NOZORDER | SWP_FRAMECHANGED | SWP_NOACTIVATE,
                );
                apply_dwm_dark_chrome(
                    hwnd as isize,
                    NUVIO_CHROME_BG_RGB,
                    NUVIO_CHROME_BG_RGB,
                    NUVIO_CHROME_TEXT_RGB,
                );
            }
            let _ = SendMessageW(hwnd, WM_SETREDRAW, 1, 0);
            let _ = SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
            );
        }
    }

    pub fn create_child_video_hwnd(parent_hwnd: isize, width: i32, height: i32) -> Result<isize, AppError> {
        let class_name: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class_name.as_ptr(),
                std::ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS,
                0,
                0,
                width.max(1),
                height.max(1),
                parent_hwnd as HWND,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            return Err(AppError::Platform("CreateWindowExW failed for child video HWND".to_owned()));
        }
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                HWND_BOTTOM,
                0,
                0,
                width.max(1),
                height.max(1),
                SWP_NOACTIVATE,
            );
        }
        Ok(hwnd as isize)
    }

    pub fn resize_child_hwnd(child_hwnd: isize, width: i32, height: i32) {
        unsafe {
            let _ = SetWindowPos(
                child_hwnd as HWND,
                HWND_BOTTOM,
                0,
                0,
                width.max(1),
                height.max(1),
                SWP_NOACTIVATE,
            );
        }
    }

    pub fn destroy_child_hwnd(child_hwnd: isize) {
        if child_hwnd != 0 {
            unsafe {
                let _ = DestroyWindow(child_hwnd as HWND);
            }
        }
    }

    pub fn detect_primary_gpu() -> Option<String> {
        None
    }
}

#[cfg(target_os = "windows")]
pub use native::{
    apply_dwm_dark_chrome, create_child_video_hwnd, destroy_child_hwnd, detect_primary_gpu,
    resize_child_hwnd, set_borderless_fullscreen,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtx_true_hdr_strictly_gated_on_sdr_gamma() {
        assert_eq!(build_rtx_vf_chain(false, false, Some("bt.1886")), "");
        assert_eq!(
            build_rtx_vf_chain(true, false, Some("pq")),
            "d3d11vpp=scale=2:scaling-mode=nvidia"
        );
        // Never apply True HDR to PQ/HLG/unknown gamma.
        assert_eq!(build_rtx_vf_chain(false, true, Some("pq")), "");
        assert_eq!(build_rtx_vf_chain(false, true, Some("hlg")), "");
        assert_eq!(build_rtx_vf_chain(false, true, None), "");
        assert_eq!(
            build_rtx_vf_chain(true, true, Some("pq")),
            "d3d11vpp=scale=2:scaling-mode=nvidia"
        );
        // SDR gamma enables both filters in exact order.
        assert_eq!(
            build_rtx_vf_chain(true, true, Some("bt.1886")),
            format!("{RTX_VSR_FILTER},{RTX_TRUE_HDR_FILTER}")
        );
        assert_eq!(rgb_to_colorref(0x0D0D0D), 0x000D0D0D);
        assert_eq!(rgb_to_colorref(0xF5F7F8), 0x00F8F7F5);
    }
}
