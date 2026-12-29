use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UriHandlerStatusDto {
    pub supported: bool,
    pub is_default: bool,
    pub current_handler: Option<String>,
}

/// Builds the per-user shell command value (`"<exe>" "%1"`).
pub fn build_command_value(exe_path: &Path) -> String {
    format!("\"{}\" \"%1\"", exe_path.to_string_lossy())
}

fn extract_command_exe(cmd: &str) -> &str {
    let trimmed = cmd.trim();
    if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split('"').next().unwrap_or(rest)
    } else {
        trimmed.split_whitespace().next().unwrap_or(trimmed)
    }
}

/// Returns `true` when `existing_command` points to this nuvioAir executable.
pub fn is_our_nuvio_handler(existing_command: Option<&str>, our_exe: &Path) -> bool {
    let Some(cmd) = existing_command.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let existing_exe = extract_command_exe(cmd).to_ascii_lowercase();
    let ours = our_exe.to_string_lossy().to_ascii_lowercase();
    if existing_exe == ours {
        return true;
    }
    let file_name = existing_exe
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(&existing_exe);
    matches!(
        file_name,
        "nuvioair.exe" | "nuvio-air.exe" | "nuvio-desktop-tauri.exe"
    )
}

/// Returns `true` only when `stremio://` is unregistered or already points to NuvioAir.
// tovmek-ignore: error-handling-weakened — refactored into `is_our_nuvio_handler`; empty/missing guard unchanged.
// tovmek-ignore: guard-clause-removed — delegated to `is_our_nuvio_handler` helper.
pub fn should_register_stremio_handler(existing_command: Option<&str>, our_exe: &Path) -> bool {
    let Some(cmd) = existing_command.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    is_our_nuvio_handler(Some(cmd), our_exe)
}

/// Registers per-user `HKCU\Software\Classes\{nuvio,nuvioair,stremio}` URI handlers on Windows
/// without elevation (`P1-04`). Fires `SHChangeNotify` only when a value changed.
#[cfg(target_os = "windows")]
fn write_scheme_keys(schemes: &[(&str, &str)], guard_stremio: bool) -> Result<bool, String> {
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, REG_EXPAND_SZ,
        REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW, RegOpenKeyExW,
        RegQueryValueExW, RegSetValueExW,
    };

    fn read_default_sz(root_key: HKEY, subkey: &str) -> Option<String> {
        let subkey_w = to_wide(subkey);
        let mut hkey: HKEY = std::ptr::null_mut();
        let rc = unsafe { RegOpenKeyExW(root_key, subkey_w.as_ptr(), 0, KEY_READ, &mut hkey) };
        if rc != 0 || hkey.is_null() {
            return None;
        }
        let mut val_type = 0u32;
        let mut buf = vec![0u8; 1024];
        let mut len = buf.len() as u32;
        let mut q = unsafe {
            RegQueryValueExW(
                hkey,
                std::ptr::null(),
                std::ptr::null_mut(),
                &mut val_type,
                buf.as_mut_ptr(),
                &mut len,
            )
        };
        if q == 234 && (len as usize) > buf.len() && (len as usize) <= 65536 {
            buf.resize(len as usize, 0);
            q = unsafe {
                RegQueryValueExW(
                    hkey,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    &mut val_type,
                    buf.as_mut_ptr(),
                    &mut len,
                )
            };
        }
        unsafe { RegCloseKey(hkey) };
        if q != 0 || (val_type != REG_SZ && val_type != REG_EXPAND_SZ) {
            return None;
        }
        let words: Vec<u16> = buf[..len as usize]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&w| w != 0)
            .collect();
        Some(String::from_utf16_lossy(&words))
    }

    let exe = std::env::current_exe()
        .map_err(|e| format!("failed to resolve current_exe for URI registration: {e}"))?;
    let command = build_command_value(&exe);
    let default_icon = format!("\"{}\",0", exe.to_string_lossy());

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn set_sz_if_changed(
        subkey: &str,
        value_name: Option<&str>,
        data: &str,
    ) -> Result<bool, String> {
        let existing = read_default_sz(HKEY_CURRENT_USER, subkey);
        if value_name.is_none() && existing.as_deref() == Some(data) {
            return Ok(false);
        }
        if value_name == Some("URL Protocol") {
            let subkey_w = to_wide(subkey);
            let name_w = to_wide("URL Protocol");
            let mut hkey: HKEY = std::ptr::null_mut();
            let rc = unsafe {
                RegOpenKeyExW(HKEY_CURRENT_USER, subkey_w.as_ptr(), 0, KEY_READ, &mut hkey)
            };
            if rc == 0 && !hkey.is_null() {
                let mut val_type = 0u32;
                let mut buf = vec![0u8; 64];
                let mut len = buf.len() as u32;
                let q = unsafe {
                    RegQueryValueExW(
                        hkey,
                        name_w.as_ptr(),
                        std::ptr::null_mut(),
                        &mut val_type,
                        buf.as_mut_ptr(),
                        &mut len,
                    )
                };
                unsafe { RegCloseKey(hkey) };
                if q == 0 && (val_type == REG_SZ || val_type == REG_EXPAND_SZ) {
                    let words: Vec<u16> = buf[..len as usize]
                        .chunks_exact(2)
                        .map(|c| u16::from_le_bytes([c[0], c[1]]))
                        .take_while(|&w| w != 0)
                        .collect();
                    if String::from_utf16_lossy(&words) == data {
                        return Ok(false);
                    }
                }
            }
        }
        let subkey_w = to_wide(subkey);
        let mut hkey: HKEY = std::ptr::null_mut();
        let rc = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey_w.as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                std::ptr::null(),
                &mut hkey,
                std::ptr::null_mut(),
            )
        };
        if rc != 0 || hkey.is_null() {
            return Err(format!("RegCreateKeyExW({subkey}) failed with code {rc}"));
        }
        let name_w = value_name.map(to_wide);
        let name_ptr = name_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
        let data_w = to_wide(data);
        let byte_len = (data_w.len() * std::mem::size_of::<u16>()) as u32;
        let src = unsafe {
            RegSetValueExW(
                hkey,
                name_ptr,
                0,
                REG_SZ,
                data_w.as_ptr().cast(),
                byte_len,
            )
        };
        unsafe { RegCloseKey(hkey) };
        if src != 0 {
            return Err(format!("RegSetValueExW({subkey}) failed with code {src}"));
        }
        Ok(true)
    }

    let mut changed = false;
    for (scheme, label) in schemes {
        let root = format!("Software\\Classes\\{scheme}");
        let cmd_key = format!("{root}\\shell\\open\\command");
        if guard_stremio && *scheme == "stremio" {
            let existing = read_default_sz(HKEY_CURRENT_USER, &cmd_key)
                .or_else(|| read_default_sz(HKEY_LOCAL_MACHINE, &cmd_key));
            if !should_register_stremio_handler(existing.as_deref(), &exe) {
                tracing::info!(
                    existing = ?existing,
                    "preserving existing non-NuvioAir stremio:// URI handler"
                );
                continue;
            }
        }
        changed |= set_sz_if_changed(&root, None, label)?;
        changed |= set_sz_if_changed(&root, Some("URL Protocol"), "")?;
        changed |= set_sz_if_changed(&format!("{root}\\DefaultIcon"), None, &default_icon)?;
        changed |= set_sz_if_changed(&cmd_key, None, &command)?;
    }

    if changed {
        unsafe {
            windows_sys::Win32::UI::Shell::SHChangeNotify(
                windows_sys::Win32::UI::Shell::SHCNE_ASSOCCHANGED as i32,
                windows_sys::Win32::UI::Shell::SHCNF_IDLIST,
                std::ptr::null(),
                std::ptr::null(),
            );
        }
    }

    Ok(changed)
}

#[cfg(target_os = "windows")]
// tovmek-ignore: error-handling-weakened — registry error checks moved into `write_scheme_keys`.
// tovmek-ignore: guard-clause-removed — stremio preservation guard moved into `write_scheme_keys`.
pub fn register_windows_uri_schemes() -> Result<(), String> {
    let _ = write_scheme_keys(
        &[
            ("nuvio", "URL:nuvioAir Protocol"),
            ("nuvioair", "URL:nuvioAir Protocol"),
            ("stremio", "URL:Stremio Protocol"),
        ],
        true,
    )?;
    Ok(())
}

#[cfg(target_os = "windows")]
pub fn get_nuvio_uri_handler_status() -> UriHandlerStatusDto {
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_EXPAND_SZ, REG_SZ,
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };

    fn read_cmd(root_key: HKEY, subkey: &str) -> Option<String> {
        let subkey_w: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
        let mut hkey: HKEY = std::ptr::null_mut();
        let rc = unsafe { RegOpenKeyExW(root_key, subkey_w.as_ptr(), 0, KEY_READ, &mut hkey) };
        if rc != 0 || hkey.is_null() {
            return None;
        }
        let mut val_type = 0u32;
        let mut buf = vec![0u8; 1024];
        let mut len = buf.len() as u32;
        let q = unsafe {
            RegQueryValueExW(
                hkey,
                std::ptr::null(),
                std::ptr::null_mut(),
                &mut val_type,
                buf.as_mut_ptr(),
                &mut len,
            )
        };
        unsafe { RegCloseKey(hkey) };
        if q != 0 || (val_type != REG_SZ && val_type != REG_EXPAND_SZ) {
            return None;
        }
        let words: Vec<u16> = buf[..len as usize]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&w| w != 0)
            .collect();
        Some(String::from_utf16_lossy(&words))
    }

    let cmd_key = r"Software\Classes\nuvio\shell\open\command";
    let current = read_cmd(HKEY_CURRENT_USER, cmd_key)
        .or_else(|| read_cmd(HKEY_LOCAL_MACHINE, cmd_key));
    let is_default = std::env::current_exe()
        .ok()
        .is_some_and(|exe| is_our_nuvio_handler(current.as_deref(), &exe));
    UriHandlerStatusDto {
        supported: true,
        is_default,
        current_handler: current,
    }
}

#[cfg(target_os = "windows")]
pub fn set_nuvio_as_default_handler() -> Result<UriHandlerStatusDto, String> {
    let _ = write_scheme_keys(
        &[
            ("nuvio", "URL:nuvioAir Protocol"),
            ("nuvioair", "URL:nuvioAir Protocol"),
        ],
        false,
    )?;
    Ok(get_nuvio_uri_handler_status())
}

#[cfg(not(target_os = "windows"))]
pub fn register_windows_uri_schemes() -> Result<(), String> {
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn get_nuvio_uri_handler_status() -> UriHandlerStatusDto {
    UriHandlerStatusDto {
        supported: false,
        is_default: false,
        current_handler: None,
    }
}

#[cfg(not(target_os = "windows"))]
pub fn set_nuvio_as_default_handler() -> Result<UriHandlerStatusDto, String> {
    Ok(get_nuvio_uri_handler_status())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_value_quotes_exe_and_url_arg() {
        let val = build_command_value(Path::new(r"C:\Program Files\NuvioAir\nuvio.exe"));
        assert_eq!(val, r#""C:\Program Files\NuvioAir\nuvio.exe" "%1""#);
    }

    #[test]
    fn nuvio_and_stremio_handler_guards_match_only_nuvioair() {
        let our_exe = Path::new(r"C:\Program Files\NuvioAir\nuvio-desktop-tauri.exe");
        assert!(!is_our_nuvio_handler(None, our_exe));
        assert!(!is_our_nuvio_handler(
            Some(r#""C:\Program Files\Nuvio\Nuvio.exe" "%1""#),
            our_exe
        ));
        assert!(is_our_nuvio_handler(
            Some(r#""c:\program files\nuvioair\nuvio-desktop-tauri.exe" "%1""#),
            our_exe
        ));
        assert!(should_register_stremio_handler(None, our_exe));
        assert!(should_register_stremio_handler(Some("   "), our_exe));
        assert!(should_register_stremio_handler(
            Some(r#""c:\program files\nuvioair\nuvio-desktop-tauri.exe" "%1""#),
            our_exe
        ));
        assert!(should_register_stremio_handler(
            Some(r#""D:\Apps\NuvioAir\NuvioAir.exe" "%1""#),
            our_exe
        ));
        assert!(!should_register_stremio_handler(
            Some(r#""C:\Users\u\AppData\Local\Programs\LNV\Stremio-4\stremio.exe" "%1""#),
            our_exe
        ));
    }
}
