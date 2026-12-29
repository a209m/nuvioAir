use serde::{Deserialize, Serialize};

pub const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
pub const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
pub const DWMWA_BORDER_COLOR: u32 = 34;
pub const DWMWA_CAPTION_COLOR: u32 = 35;
pub const DWMWA_TEXT_COLOR: u32 = 36;

pub const DWMWCP_DONOTROUND: i32 = 1;
pub const DWMWCP_ROUND: i32 = 2;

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

#[cfg(target_os = "windows")]
mod native {
    use super::*;
    use nuvio_core::AppError;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, HWND_BOTTOM, SWP_NOACTIVATE, SetWindowPos, WS_CHILD,
        WS_CLIPSIBLINGS, WS_VISIBLE,
    };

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
    probe_primary_gpu_info, resize_child_hwnd,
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
