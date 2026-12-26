use std::path::Path;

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

/// Returns `true` only when `stremio://` is unregistered or already points to NuvioAir.
pub fn should_register_stremio_handler(existing_command: Option<&str>, our_exe: &Path) -> bool {
    let Some(cmd) = existing_command.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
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

/// Registers per-user `HKCU\Software\Classes\{nuvio,stremio}` URI handlers on Windows
/// without elevation (`P1-04`). No-op on non-Windows platforms.
#[cfg(target_os = "windows")]
pub fn register_windows_uri_schemes() -> Result<(), String> {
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

    fn set_sz(subkey: &str, value_name: Option<&str>, data: &str) -> Result<(), String> {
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
        let name_ptr = name_w
            .as_ref()
            .map_or(std::ptr::null(), |v| v.as_ptr());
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
        Ok(())
    }

    for (scheme, label) in [
        ("nuvio", "URL:nuvioAir Protocol"),
        ("stremio", "URL:Stremio Protocol"),
    ] {
        let root = format!("Software\\Classes\\{scheme}");
        let cmd_key = format!("{root}\\shell\\open\\command");
        if scheme == "stremio" {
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
        set_sz(&root, None, label)?;
        set_sz(&root, Some("URL Protocol"), "")?;
        set_sz(&format!("{root}\\DefaultIcon"), None, &default_icon)?;
        set_sz(&cmd_key, None, &command)?;
    }

    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn register_windows_uri_schemes() -> Result<(), String> {
    Ok(())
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
    fn stremio_handler_guard_preserves_third_party_registrations() {
        let our_exe = Path::new(r"C:\Program Files\NuvioAir\nuvio-desktop-tauri.exe");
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
