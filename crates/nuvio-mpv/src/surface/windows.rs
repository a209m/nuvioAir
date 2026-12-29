use serde::{Deserialize, Serialize};

pub const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
pub const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
pub const DWMWA_BORDER_COLOR: u32 = 34;
pub const DWMWA_CAPTION_COLOR: u32 = 35;
pub const DWMWA_TEXT_COLOR: u32 = 36;

pub const DWMWCP_DONOTROUND: i32 = 1;
pub const DWMWCP_ROUND: i32 = 2;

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
    pub show_cmd: u32,
    pub flags: u32,
    pub min_x: i32,
    pub min_y: i32,
    pub max_x: i32,
    pub max_y: i32,
    pub normal_left: i32,
    pub normal_top: i32,
    pub normal_right: i32,
    pub normal_bottom: i32,
}

#[cfg(target_os = "windows")]
mod native {
    use super::*;
    use nuvio_core::AppError;
    use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, RDW_ALLCHILDREN,
        RDW_ERASE, RDW_FRAME, RDW_INVALIDATE, RDW_UPDATENOW, RedrawWindow,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GWL_EXSTYLE, GWL_STYLE, GetWindowLongW, GetWindowPlacement,
        GetWindowRect, HWND_BOTTOM, HWND_TOP, IsIconic, IsZoomed, SW_MAXIMIZE, SW_RESTORE,
        SW_SHOWMAXIMIZED, SW_SHOWNORMAL, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOOWNERZORDER, SWP_NOREDRAW, SWP_NOSIZE, SWP_NOZORDER, SendMessageW, SetWindowLongW,
        SetWindowPlacement, SetWindowPos, ShowWindow, WINDOWPLACEMENT, WM_SETREDRAW, WS_CAPTION,
        WS_CHILD, WS_CLIPSIBLINGS, WS_EX_CLIENTEDGE, WS_EX_DLGMODALFRAME, WS_EX_STATICEDGE,
        WS_EX_WINDOWEDGE, WS_THICKFRAME, WS_VISIBLE,
    };

    struct RedrawGuard(HWND);

    impl RedrawGuard {
        fn pause(hwnd: HWND) -> Self {
            unsafe {
                let _ = SendMessageW(hwnd, WM_SETREDRAW, 0, 0);
            }
            Self(hwnd)
        }
    }

    impl Drop for RedrawGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = SendMessageW(self.0, WM_SETREDRAW, 1, 0);
            }
        }
    }

    pub fn apply_window_corner_preference(hwnd: isize, rounded: bool) {
        let pref = if rounded {
            DWMWCP_ROUND
        } else {
            DWMWCP_DONOTROUND
        };
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd as HWND,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&pref as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            );
        }
    }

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

    /// Toggles borderless fullscreen matching upstream `player_bridge.cpp:334-438`.
    /// Returns `true` if window state changed, `false` if skipped (double-enter or invalid monitor).
    pub fn set_borderless_fullscreen(
        hwnd: isize,
        fullscreen: bool,
        saved: &mut Option<SavedWindowRect>,
    ) -> bool {
        let hwnd = hwnd as HWND;
        unsafe {
            if fullscreen {
                // Guard double-enter so SavedWindowRect is never overwritten with borderless styles.
                if saved.is_some() {
                    return false;
                }
                let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                let mut info: MONITORINFO = std::mem::zeroed();
                info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                if monitor.is_null() || GetMonitorInfoW(monitor, &mut info) == 0 {
                    return false;
                }
                let w = info.rcMonitor.right - info.rcMonitor.left;
                let h = info.rcMonitor.bottom - info.rcMonitor.top;
                if w <= 0 || h <= 0 {
                    return false;
                }

                let mut rect: RECT = std::mem::zeroed();
                let _ = GetWindowRect(hwnd, &mut rect);
                let style = GetWindowLongW(hwnd, GWL_STYLE);
                let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE);
                let mut placement: WINDOWPLACEMENT = std::mem::zeroed();
                placement.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
                let has_placement = GetWindowPlacement(hwnd, &mut placement) != 0;
                *saved = Some(SavedWindowRect {
                    x: rect.left,
                    y: rect.top,
                    width: (rect.right - rect.left).max(800),
                    height: (rect.bottom - rect.top).max(520),
                    style,
                    ex_style,
                    show_cmd: if has_placement { placement.showCmd } else { SW_SHOWNORMAL as u32 },
                    flags: if has_placement { placement.flags } else { 0 },
                    min_x: if has_placement { placement.ptMinPosition.x } else { -1 },
                    min_y: if has_placement { placement.ptMinPosition.y } else { -1 },
                    max_x: if has_placement { placement.ptMaxPosition.x } else { -1 },
                    max_y: if has_placement { placement.ptMaxPosition.y } else { -1 },
                    normal_left: if has_placement { placement.rcNormalPosition.left } else { rect.left },
                    normal_top: if has_placement { placement.rcNormalPosition.top } else { rect.top },
                    normal_right: if has_placement { placement.rcNormalPosition.right } else { rect.right },
                    normal_bottom: if has_placement { placement.rcNormalPosition.bottom } else { rect.bottom },
                });

                if IsIconic(hwnd) != 0 || IsZoomed(hwnd) != 0 {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }

                let redraw_guard = RedrawGuard::pause(hwnd);
                let cur_style = GetWindowLongW(hwnd, GWL_STYLE);
                let cur_ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE);
                let new_style = cur_style & !((WS_CAPTION | WS_THICKFRAME) as i32);
                let new_ex_style = cur_ex_style
                    & !((WS_EX_DLGMODALFRAME
                        | WS_EX_WINDOWEDGE
                        | WS_EX_CLIENTEDGE
                        | WS_EX_STATICEDGE) as i32);
                SetWindowLongW(hwnd, GWL_STYLE, new_style);
                SetWindowLongW(hwnd, GWL_EXSTYLE, new_ex_style);
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOP,
                    info.rcMonitor.left,
                    info.rcMonitor.top,
                    w,
                    h,
                    SWP_FRAMECHANGED | SWP_NOOWNERZORDER | SWP_NOACTIVATE | SWP_NOREDRAW,
                );
                // -1px height nudge forces WM_NCCALCSIZE/inset recomputation when entering from maximized.
                let _ = SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    0,
                    0,
                    w,
                    (h - 1).max(1),
                    SWP_NOMOVE
                        | SWP_NOZORDER
                        | SWP_NOACTIVATE
                        | SWP_NOOWNERZORDER
                        | SWP_FRAMECHANGED
                        | SWP_NOREDRAW,
                );
                let _ = SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    0,
                    0,
                    w,
                    h,
                    SWP_NOMOVE
                        | SWP_NOZORDER
                        | SWP_NOACTIVATE
                        | SWP_NOOWNERZORDER
                        | SWP_FRAMECHANGED
                        | SWP_NOREDRAW,
                );
                drop(redraw_guard);
                apply_dwm_dark_chrome(
                    hwnd as isize,
                    NUVIO_CHROME_BG_RGB,
                    NUVIO_CHROME_BG_RGB,
                    NUVIO_CHROME_TEXT_RGB,
                );
                apply_window_corner_preference(hwnd as isize, false);
                let _ = RedrawWindow(
                    hwnd,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    RDW_FRAME | RDW_INVALIDATE | RDW_ERASE | RDW_UPDATENOW | RDW_ALLCHILDREN,
                );
                true
            } else if let Some(prev) = saved.take() {
                SetWindowLongW(hwnd, GWL_STYLE, prev.style);
                SetWindowLongW(hwnd, GWL_EXSTYLE, prev.ex_style);
                let _ = SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_FRAMECHANGED
                        | SWP_NOMOVE
                        | SWP_NOSIZE
                        | SWP_NOZORDER
                        | SWP_NOOWNERZORDER
                        | SWP_NOACTIVATE,
                );
                apply_dwm_dark_chrome(
                    hwnd as isize,
                    NUVIO_CHROME_BG_RGB,
                    NUVIO_CHROME_BG_RGB,
                    NUVIO_CHROME_TEXT_RGB,
                );
                let _ = RedrawWindow(
                    hwnd,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    RDW_FRAME | RDW_INVALIDATE | RDW_UPDATENOW,
                );
                let placement = WINDOWPLACEMENT {
                    length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                    flags: prev.flags,
                    showCmd: if prev.show_cmd == SW_SHOWMAXIMIZED as u32 {
                        SW_SHOWNORMAL as u32
                    } else {
                        prev.show_cmd
                    },
                    ptMinPosition: POINT { x: prev.min_x, y: prev.min_y },
                    ptMaxPosition: POINT { x: prev.max_x, y: prev.max_y },
                    rcNormalPosition: RECT {
                        left: prev.normal_left,
                        top: prev.normal_top,
                        right: prev.normal_right,
                        bottom: prev.normal_bottom,
                    },
                };
                let _ = SetWindowPlacement(hwnd, &placement);
                if prev.show_cmd == SW_SHOWMAXIMIZED as u32 {
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                }
                apply_window_corner_preference(hwnd as isize, IsZoomed(hwnd) == 0);
                true
            } else {
                false
            }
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

    #[derive(Debug, Clone)]
    pub struct WindowsGpuInfo {
        pub name: String,
        pub is_uma: bool,
    }

    pub fn probe_primary_gpu_info() -> Option<&'static WindowsGpuInfo> {
        use std::sync::OnceLock;
        static GPU_INFO: OnceLock<Option<WindowsGpuInfo>> = OnceLock::new();
        GPU_INFO
            .get_or_init(|| unsafe {
                use std::ffi::c_void;
                use windows::Win32::Foundation::HMODULE;
                use windows::Win32::Graphics::Direct3D::{
                    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL,
                };
                use windows::Win32::Graphics::Direct3D11::{
                    D3D11_FEATURE_D3D11_OPTIONS2, D3D11_FEATURE_DATA_D3D11_OPTIONS2,
                    D3D11_SDK_VERSION, ID3D11Device,
                };
                use windows::Win32::Graphics::Dxgi::{
                    DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIAdapter, IDXGIFactory1,
                };
                use windows::core::{GUID, HRESULT, Interface};

                const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;

                type CreateDxgiFactory1Fn =
                    unsafe extern "system" fn(*const GUID, *mut *mut c_void) -> HRESULT;
                type D3d11CreateDeviceFn = unsafe extern "system" fn(
                    *mut c_void,
                    D3D_DRIVER_TYPE,
                    HMODULE,
                    u32,
                    *const D3D_FEATURE_LEVEL,
                    u32,
                    u32,
                    *mut *mut c_void,
                    *mut D3D_FEATURE_LEVEL,
                    *mut *mut c_void,
                ) -> HRESULT;

                // Load strictly from System32 to avoid DLL search-order hijacking, and keep
                // loaded for process lifetime because GPU UMDs spawn async worker threads.
                let dxgi_lib: libloading::Library =
                    libloading::os::windows::Library::load_with_flags(
                        "dxgi.dll",
                        LOAD_LIBRARY_SEARCH_SYSTEM32,
                    )
                    .ok()?
                    .into();
                let create_factory: libloading::Symbol<CreateDxgiFactory1Fn> =
                    dxgi_lib.get(b"CreateDXGIFactory1\0").ok()?;

                let mut raw_factory: *mut c_void = std::ptr::null_mut();
                let hr = create_factory(&IDXGIFactory1::IID, &mut raw_factory);
                if hr.is_err() || raw_factory.is_null() {
                    std::mem::forget(dxgi_lib);
                    return None;
                }
                let factory = IDXGIFactory1::from_raw(raw_factory);
                // Pick first non-software adapter so WARP never masks the real GPU.
                let mut chosen = None;
                for idx in 0..8 {
                    let Ok(adapter1) = factory.EnumAdapters1(idx) else {
                        break;
                    };
                    let Ok(desc) = adapter1.GetDesc1() else {
                        continue;
                    };
                    if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                        continue;
                    }
                    chosen = Some((adapter1, desc));
                    break;
                }
                let Some((adapter1, desc)) = chosen else {
                    std::mem::forget(dxgi_lib);
                    return None;
                };
                let end = desc
                    .Description
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(desc.Description.len());
                let name = String::from_utf16_lossy(&desc.Description[..end])
                    .trim()
                    .to_owned();

                let mut is_uma = desc.DedicatedVideoMemory <= 512 * 1024 * 1024
                    && desc.SharedSystemMemory >= 2 * 1024 * 1024 * 1024;
                if let Ok(adapter) = adapter1.cast::<IDXGIAdapter>()
                    && let Ok(d3d11_win) = libloading::os::windows::Library::load_with_flags(
                        "d3d11.dll",
                        LOAD_LIBRARY_SEARCH_SYSTEM32,
                    )
                {
                    let d3d11_lib: libloading::Library = d3d11_win.into();
                    if let Ok(create_device) =
                        d3d11_lib.get::<D3d11CreateDeviceFn>(b"D3D11CreateDevice\0")
                    {
                        let mut raw_device: *mut c_void = std::ptr::null_mut();
                        let hr = create_device(
                            adapter.as_raw(),
                            D3D_DRIVER_TYPE_UNKNOWN,
                            HMODULE::default(),
                            0,
                            std::ptr::null(),
                            0,
                            D3D11_SDK_VERSION,
                            &mut raw_device,
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                        );
                        if hr.is_ok() && !raw_device.is_null() {
                            let dev = ID3D11Device::from_raw(raw_device);
                            let mut opts2 = D3D11_FEATURE_DATA_D3D11_OPTIONS2::default();
                            if dev
                                .CheckFeatureSupport(
                                    D3D11_FEATURE_D3D11_OPTIONS2,
                                    (&mut opts2 as *mut D3D11_FEATURE_DATA_D3D11_OPTIONS2).cast(),
                                    std::mem::size_of::<D3D11_FEATURE_DATA_D3D11_OPTIONS2>() as u32,
                                )
                                .is_ok()
                            {
                                is_uma = opts2.UnifiedMemoryArchitecture.as_bool();
                            }
                            drop(dev);
                        }
                    }
                    std::mem::forget(d3d11_lib);
                }
                drop(adapter1);
                drop(factory);
                std::mem::forget(dxgi_lib);

                tracing::debug!(gpu = %name, is_uma, "probed primary Windows DXGI/D3D11 GPU");
                Some(WindowsGpuInfo { name, is_uma })
            })
            .as_ref()
    }

    pub fn detect_primary_gpu() -> Option<String> {
        probe_primary_gpu_info().map(|g| g.name.clone())
    }

    pub fn is_primary_gpu_uma() -> bool {
        probe_primary_gpu_info().is_some_and(|g| g.is_uma)
    }
}

#[cfg(target_os = "windows")]
pub use native::{
    WindowsGpuInfo, apply_dwm_dark_chrome, apply_window_corner_preference,
    create_child_video_hwnd, destroy_child_hwnd, detect_primary_gpu, is_primary_gpu_uma,
    probe_primary_gpu_info, resize_child_hwnd, set_borderless_fullscreen,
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
