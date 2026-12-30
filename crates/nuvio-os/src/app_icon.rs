use std::fs;
use std::path::{Path, PathBuf};

use image::ImageFormat;
use nuvio_core::AppError;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppIconOption {
    Original,
    Gold,
    ArcticBlue,
    Emerald,
    RoseGold,
    Copper,
    Graphite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct AppIconMetadata {
    pub option: AppIconOption,
    pub key: &'static str,
    pub display_name: &'static str,
    pub requires_gold_theme: bool,
    pub png_filename: &'static str,
    pub ico_filename: &'static str,
    pub icns_filename: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IconApplyResult {
    pub icon: AppIconOption,
    pub installed_path: Option<PathBuf>,
    pub updated_entries: usize,
    pub requires_relaunch: bool,
}

impl Default for AppIconOption {
    fn default() -> Self {
        Self::ArcticBlue
    }
}

impl AppIconOption {
    pub const ALL: [AppIconOption; 7] = [
        Self::ArcticBlue,
        Self::Original,
        Self::Gold,
        Self::Emerald,
        Self::RoseGold,
        Self::Copper,
        Self::Graphite,
    ];

    pub const fn key(self) -> &'static str {
        match self {
            Self::Original => "original",
            Self::Gold => "gold",
            Self::ArcticBlue => "arctic_blue",
            Self::Emerald => "emerald",
            Self::RoseGold => "rose_gold",
            Self::Copper => "copper",
            Self::Graphite => "graphite",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Original => "Sky Blue",
            Self::Gold => "Gold",
            Self::ArcticBlue => "Arctic Blue",
            Self::Emerald => "Emerald",
            Self::RoseGold => "Rose Gold",
            Self::Copper => "Copper",
            Self::Graphite => "Graphite",
        }
    }

    pub const fn requires_gold_theme(self) -> bool {
        false
    }

    pub const fn png_filename(self) -> &'static str {
        match self {
            Self::Original => "app-icon-original-transparent.png",
            Self::Gold => "app-icon-gold-transparent.png",
            Self::ArcticBlue => "app-icon-arctic_blue-transparent.png",
            Self::Emerald => "app-icon-emerald-transparent.png",
            Self::RoseGold => "app-icon-rose_gold-transparent.png",
            Self::Copper => "app-icon-copper-transparent.png",
            Self::Graphite => "app-icon-graphite-transparent.png",
        }
    }

    pub const fn ico_filename(self) -> &'static str {
        match self {
            Self::Original => "app-icon-original-transparent.ico",
            Self::Gold => "app-icon-gold-transparent.ico",
            Self::ArcticBlue => "app-icon-arctic_blue-transparent.ico",
            Self::Emerald => "app-icon-emerald-transparent.ico",
            Self::RoseGold => "app-icon-rose_gold-transparent.ico",
            Self::Copper => "app-icon-copper-transparent.ico",
            Self::Graphite => "app-icon-graphite-transparent.ico",
        }
    }

    pub const fn icns_filename(self) -> &'static str {
        match self {
            Self::Original => "app-icon-original-transparent.icns",
            Self::Gold => "app-icon-gold-transparent.icns",
            Self::ArcticBlue => "app-icon-arctic_blue-transparent.icns",
            Self::Emerald => "app-icon-emerald-transparent.icns",
            Self::RoseGold => "app-icon-rose_gold-transparent.icns",
            Self::Copper => "app-icon-copper-transparent.icns",
            Self::Graphite => "app-icon-graphite-transparent.icns",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|opt| opt.key() == key)
    }

    pub const fn metadata(self) -> AppIconMetadata {
        AppIconMetadata {
            option: self,
            key: self.key(),
            display_name: self.display_name(),
            requires_gold_theme: self.requires_gold_theme(),
            png_filename: self.png_filename(),
            ico_filename: self.ico_filename(),
            icns_filename: self.icns_filename(),
        }
    }

    pub fn all_metadata() -> [AppIconMetadata; 7] {
        Self::ALL.map(Self::metadata)
    }
}

/// Returns the selected icon colorway (all 7 Aero Wing colorways are unlocked for all users).
pub const fn effective_icon(selected: AppIconOption, _has_gold_theme: bool) -> AppIconOption {
    selected
}

/// Decodes raw PNG bytes into `(width, height, rgba_pixels)` for `window.set_icon` / `tray.set_icon`.
/// Rejects non-PNG inputs (such as `.ico` bytes) cleanly.
pub fn decode_rgba_icon(png_bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), AppError> {
    if !png_bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(AppError::InvalidArgument(
            "app icon must be PNG bytes, not ICO or unknown format".into(),
        ));
    }
    let img = image::load_from_memory_with_format(png_bytes, ImageFormat::Png)
        .map_err(|e| AppError::InvalidArgument(format!("invalid PNG icon: {e}")))?;
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    Ok((width, height, rgba.into_raw()))
}

/// Validates Apple `.icns` big-endian header and chunk lengths against total byte length.
pub fn is_valid_icns_big_endian(bytes: &[u8]) -> bool {
    if bytes.len() < 8 || &bytes[0..4] != b"icns" {
        return false;
    }
    let total_len = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    if total_len != bytes.len() || total_len < 8 {
        return false;
    }
    let mut offset = 8;
    while offset < total_len {
        if offset + 8 > total_len {
            return false;
        }
        let chunk_len = u32::from_be_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        if chunk_len < 8 || offset + chunk_len > total_len {
            return false;
        }
        offset += chunk_len;
    }
    offset == total_len
}

/// Rewrites the `Icon=` entry strictly inside `[Desktop Entry]`, preserving all other lines verbatim.
pub fn rewrite_desktop_icon_entry(contents: &str, icon_path: &Path) -> String {
    let icon_line = format!("Icon={}", icon_path.to_string_lossy());
    let newline = if contents.contains("\r\n") { "\r\n" } else { "\n" };
    let ends_with_newline = contents.ends_with('\n');

    let mut out: Vec<String> = Vec::new();
    let mut in_desktop_entry = false;
    let mut saw_desktop_entry = false;
    let mut replaced = false;

    for raw_line in contents.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_desktop_entry && !replaced {
                out.push(icon_line.clone());
                replaced = true;
            }
            in_desktop_entry = trimmed == "[Desktop Entry]";
            if in_desktop_entry {
                saw_desktop_entry = true;
            }
            out.push(raw_line.to_string());
            continue;
        }

        if (in_desktop_entry || !saw_desktop_entry) && raw_line.starts_with("Icon=") && !replaced {
            out.push(icon_line.clone());
            replaced = true;
            continue;
        }

        out.push(raw_line.to_string());
    }

    if !replaced {
        out.push(icon_line);
    }

    let mut joined = out.join(newline);
    if ends_with_newline {
        joined.push_str(newline);
    }
    joined
}

fn write_file_atomic(target: &Path, bytes: &[u8]) -> Result<(), AppError> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let ext = target.extension().and_then(|e| e.to_str()).unwrap_or("bin");
    let pid = std::process::id();
    let (mut file, tmp_path) = {
        let mut created = None;
        for _ in 0..16 {
            let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let candidate = target.with_extension(format!("{ext}.{pid}.{nanos}.{seq}.tmp"));
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(f) => {
                    created = Some((f, candidate));
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(AppError::Io(e)),
            }
        }
        created.ok_or_else(|| {
            AppError::Platform("failed to allocate unique temp file for atomic icon write".into())
        })?
    };

    if let Err(err) = file.write_all(bytes).and_then(|()| file.flush()) {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(AppError::Io(err));
    }
    drop(file);
    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(AppError::Io(err));
    }
    Ok(())
}

/// Copies the colorway PNG into `$XDG_DATA_HOME/icons/hicolor/256x256/apps/nuvio-air.png`
/// and updates `$XDG_DATA_HOME/applications/nuvio-air.desktop` when present (`P1-27`).
pub fn apply_linux_icon(
    option: AppIconOption,
    png_bytes: &[u8],
    xdg_data_home: &Path,
) -> Result<IconApplyResult, AppError> {
    let _ = decode_rgba_icon(png_bytes)?;
    let icon_path = xdg_data_home
        .join("icons")
        .join("hicolor")
        .join("256x256")
        .join("apps")
        .join("nuvio-air.png");
    write_file_atomic(&icon_path, png_bytes)?;

    let desktop_path = xdg_data_home.join("applications").join("nuvio-air.desktop");
    let mut updated_entries = 0;
    if desktop_path.is_file() {
        let original = fs::read_to_string(&desktop_path)?;
        let rewritten = rewrite_desktop_icon_entry(&original, &icon_path);
        write_file_atomic(&desktop_path, rewritten.as_bytes())?;
        updated_entries = 1;
    }

    Ok(IconApplyResult {
        icon: option,
        installed_path: Some(icon_path),
        updated_entries,
        requires_relaunch: false,
    })
}

/// Validates big-endian ICNS structure without mutating a signed `.app` bundle on disk.
pub fn apply_macos_icon(
    option: AppIconOption,
    icns_bytes: &[u8],
    _app_bundle_path: &Path,
) -> Result<IconApplyResult, AppError> {
    if !is_valid_icns_big_endian(icns_bytes) {
        return Err(AppError::InvalidArgument(
            "app icon ICNS header or chunk lengths are invalid".into(),
        ));
    }
    // Never mutate `<App>.app/Contents/Resources/` at runtime (breaks macOS code signature).
    Ok(IconApplyResult {
        icon: option,
        installed_path: None,
        updated_entries: 0,
        requires_relaunch: false,
    })
}

#[cfg(target_os = "windows")]
pub mod windows_icon {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize, IPersistFile, STGM_READWRITE,
    };
    use windows::Win32::UI::Shell::{
        IShellLinkW, SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify, ShellLink,
    };
    use windows::core::{Interface, PCWSTR};

    fn to_wide_null(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn is_nuvio_shortcut(path: &Path) -> bool {
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            return false;
        };
        if !ext.eq_ignore_ascii_case("lnk") {
            return false;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            return false;
        };
        let lower = stem.to_ascii_lowercase();
        lower == "nuvioair" || lower == "nuvio air" || lower == "nuvio"
    }

    /// Collects strictly per-user `.lnk` shortcuts (`Desktop`, `Start Menu\Programs`, `TaskBar` pinned).
    /// Zero elevated/All-Users paths and zero PowerShell spawning.
    pub fn default_user_shortcut_paths() -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            dirs.push(PathBuf::from(profile).join("Desktop"));
        }
        if let Some(appdata) = std::env::var_os("APPDATA") {
            let appdata = PathBuf::from(appdata);
            let programs = appdata
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs");
            dirs.push(programs.join("NuvioAir"));
            dirs.push(programs);
            dirs.push(
                appdata
                    .join("Microsoft")
                    .join("Internet Explorer")
                    .join("Quick Launch")
                    .join("User Pinned")
                    .join("TaskBar"),
            );
        }

        let mut links = Vec::new();
        for dir in dirs {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() && is_nuvio_shortcut(&path) {
                    links.push(path);
                }
            }
        }
        links
    }

    fn update_single_shortcut(lnk_path: &Path, ico_wide: &[u16]) -> Result<(), AppError> {
        let lnk_wide = to_wide_null(lnk_path.as_os_str());
        // SAFETY: COM is initialized on the calling thread; pointers remain valid for the call duration.
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| AppError::Platform(format!("CoCreateInstance(ShellLink): {e}")))?;
            let persist: IPersistFile = link
                .cast()
                .map_err(|e| AppError::Platform(format!("QueryInterface(IPersistFile): {e}")))?;
            persist
                .Load(PCWSTR(lnk_wide.as_ptr()), STGM_READWRITE)
                .map_err(|e| AppError::Platform(format!("IPersistFile::Load: {e}")))?;
            link.SetIconLocation(PCWSTR(ico_wide.as_ptr()), 0)
                .map_err(|e| AppError::Platform(format!("IShellLinkW::SetIconLocation: {e}")))?;
            persist
                .Save(PCWSTR(lnk_wide.as_ptr()), true)
                .map_err(|e| AppError::Platform(format!("IPersistFile::Save: {e}")))?;
        }
        Ok(())
    }

    /// Writes `.ico` to `%LOCALAPPDATA%\NuvioAir\icons\`, updates per-user `.lnk` shortcuts via
    /// Win32 `IShellLinkW` + `IPersistFile` (zero UAC/PowerShell), and calls `SHChangeNotify`.
    pub fn apply_windows_icon(
        option: AppIconOption,
        ico_bytes: &[u8],
        shortcuts: &[PathBuf],
    ) -> Result<IconApplyResult, AppError> {
        if ico_bytes.len() < 22 || ico_bytes[0..4] != [0, 0, 1, 0] {
            return Err(AppError::InvalidArgument(
                "app icon bytes must be a valid ICO file".into(),
            ));
        }
        let local_app_data = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .ok_or_else(|| AppError::Platform("LOCALAPPDATA is not set".into()))?;
        let icon_path = local_app_data
            .join("NuvioAir")
            .join("icons")
            .join(option.ico_filename());
        write_file_atomic(&icon_path, ico_bytes)?;

        let icon_path_for_thread = icon_path.clone();
        let shortcuts_owned = shortcuts.to_vec();
        // Run ShellLink COM updates on a dedicated STA thread so CoInitializeEx/CoUninitialize
        // never conflict with WebView2's COM apartment on the UI thread.
        let updated_entries = std::thread::Builder::new()
            .name("nuvio-win-icon".into())
            .spawn(move || -> usize {
                let ico_wide = to_wide_null(icon_path_for_thread.as_os_str());
                // SAFETY: Dedicated worker thread owns its STA COM apartment.
                let (should_uninit, com_ready) = unsafe {
                    let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                    if hr.is_ok() {
                        (true, true)
                    } else if hr == RPC_E_CHANGED_MODE {
                        (false, true)
                    } else {
                        tracing::warn!(?hr, "CoInitializeEx failed during icon shortcut update");
                        (false, false)
                    }
                };

                let mut count = 0;
                if com_ready {
                    for lnk in &shortcuts_owned {
                        if !lnk.is_file() {
                            continue;
                        }
                        match update_single_shortcut(lnk, &ico_wide) {
                            Ok(()) => count += 1,
                            Err(err) => {
                                tracing::warn!(path = %lnk.display(), %err, "failed to update shortcut icon");
                            }
                        }
                    }
                    if should_uninit {
                        // SAFETY: Matches successful CoInitializeEx on this thread.
                        unsafe { CoUninitialize() };
                    }
                }

                // SAFETY: SHCNF_IDLIST with null item pointers is valid per Win32 docs.
                unsafe {
                    SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
                }
                count
            })
            .map_err(|e| AppError::Platform(format!("failed to spawn icon update thread: {e}")))?
            .join()
            .map_err(|_| AppError::Platform("icon update thread panicked".into()))?;

        Ok(IconApplyResult {
            icon: option,
            installed_path: Some(icon_path),
            updated_entries,
            requires_relaunch: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn make_test_png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba(rgba));
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, ImageFormat::Png).unwrap();
        buf.into_inner()
    }

    #[test]
    fn exact_seven_colorways_and_gold_entitlement() {
        assert_eq!(AppIconOption::default(), AppIconOption::ArcticBlue);
        assert_eq!(AppIconOption::ALL.len(), 7);
        let keys: Vec<_> = AppIconOption::ALL.into_iter().map(|i| i.key()).collect();
        assert_eq!(
            keys,
            vec![
                "arctic_blue",
                "original",
                "gold",
                "emerald",
                "rose_gold",
                "copper",
                "graphite"
            ]
        );
        assert_eq!(AppIconOption::Original.display_name(), "Sky Blue");
        assert_eq!(
            AppIconOption::Gold.png_filename(),
            "app-icon-gold-transparent.png"
        );
        assert_eq!(
            AppIconOption::ArcticBlue.ico_filename(),
            "app-icon-arctic_blue-transparent.ico"
        );
        assert_eq!(
            AppIconOption::RoseGold.icns_filename(),
            "app-icon-rose_gold-transparent.icns"
        );
        for opt in AppIconOption::ALL {
            assert!(!opt.requires_gold_theme());
            assert_eq!(effective_icon(opt, false), opt);
        }
        assert_eq!(
            effective_icon(AppIconOption::Gold, true),
            AppIconOption::Gold
        );
        assert_eq!(AppIconOption::from_key("graphite"), Some(AppIconOption::Graphite));
        assert_eq!(AppIconOption::from_key("unknown"), None);
    }

    #[test]
    fn decode_rgba_icon_accepts_png_and_rejects_ico() {
        let png = make_test_png(4, 3, [12, 34, 56, 255]);
        let (w, h, pixels) = decode_rgba_icon(&png).unwrap();
        assert_eq!((w, h), (4, 3));
        assert_eq!(pixels.len(), 4 * 3 * 4);
        assert_eq!(&pixels[0..4], &[12, 34, 56, 255]);

        let ico_header = [0u8, 0, 1, 0, 1, 0, 16, 16];
        assert!(decode_rgba_icon(&ico_header).is_err());
    }

    #[test]
    fn rewrite_desktop_icon_preserves_other_lines_and_sections() {
        let input = "\
[Desktop Entry]
Type=Application
Name=NuvioAir
Icon=old-icon
Exec=/opt/nuvio-air/nuvio-air %u
MimeType=x-scheme-handler/nuvio;x-scheme-handler/stremio;

[Desktop Action NewWindow]
Name=New Window
Icon=action-icon-keep
Exec=/opt/nuvio-air/nuvio-air
";
        let target = Path::new("/home/u/.local/share/icons/hicolor/256x256/apps/nuvio-air.png");
        let output = rewrite_desktop_icon_entry(input, target);
        assert!(output.contains("Icon=/home/u/.local/share/icons/hicolor/256x256/apps/nuvio-air.png\n"));
        assert!(output.contains("MimeType=x-scheme-handler/nuvio;x-scheme-handler/stremio;\n"));
        assert!(output.contains("Icon=action-icon-keep\n"));
        assert!(!output.contains("Icon=old-icon"));

        let missing_icon = "[Desktop Entry]\nName=NuvioAir\n\n[Desktop Action Foo]\nName=Foo\n";
        let inserted = rewrite_desktop_icon_entry(missing_icon, target);
        let expected_icon = format!("Icon={}", target.display());
        let icon_pos = inserted.find(&expected_icon).unwrap();
        let action_pos = inserted.find("[Desktop Action Foo]").unwrap();
        assert!(icon_pos < action_pos);
    }

    #[test]
    fn apply_linux_icon_writes_png_and_updates_desktop_file() {
        let tmp = std::env::temp_dir().join(format!("nuvio_os_icon_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let apps = tmp.join("applications");
        fs::create_dir_all(&apps).unwrap();
        let desktop = apps.join("nuvio-air.desktop");
        fs::write(&desktop, "[Desktop Entry]\nName=NuvioAir\nIcon=old\n").unwrap();

        let png = make_test_png(2, 2, [255, 0, 0, 255]);
        let res = apply_linux_icon(AppIconOption::Emerald, &png, &tmp).unwrap();
        assert_eq!(res.updated_entries, 1);
        assert!(!res.requires_relaunch);
        assert!(res.installed_path.as_ref().unwrap().is_file());
        let updated = fs::read_to_string(&desktop).unwrap();
        assert!(updated.contains("nuvio-air.png"));
        assert!(!updated.contains("Icon=old"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn icns_big_endian_validator_rejects_corrupt_le_headers() {
        let mut valid = Vec::new();
        valid.extend_from_slice(b"icns");
        valid.extend_from_slice(&20u32.to_be_bytes());
        valid.extend_from_slice(b"icp4");
        valid.extend_from_slice(&12u32.to_be_bytes());
        valid.extend_from_slice(&[1, 2, 3, 4]);
        assert!(is_valid_icns_big_endian(&valid));

        let mut corrupt_le = Vec::new();
        corrupt_le.extend_from_slice(b"icns");
        corrupt_le.extend_from_slice(&20u32.to_le_bytes());
        corrupt_le.extend_from_slice(b"icp4");
        corrupt_le.extend_from_slice(&12u32.to_le_bytes());
        corrupt_le.extend_from_slice(&[1, 2, 3, 4]);
        assert!(!is_valid_icns_big_endian(&corrupt_le));
    }
}
