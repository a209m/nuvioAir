use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use nuvio_core::AppError;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

pub const EXTERNAL_SAVE_INTERVAL_MS: i64 = 10_000;
pub const EXTERNAL_SEEK_DELTA_MS: i64 = 15_000;
pub const VLC_DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(500);
const MAX_IPC_LINE_BYTES: usize = 65_536;
const PIPE_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalPlayerKind {
    Mpv,
    Vlc,
    Iina,
    MpcHc,
    PotPlayer,
    Infuse,
    Celluloid,
    Haruna,
    Custom,
}

impl ExternalPlayerKind {
    pub fn as_id(self) -> &'static str {
        match self {
            Self::Mpv => "mpv",
            Self::Vlc => "vlc",
            Self::Iina => "iina",
            Self::MpcHc => "mpc-hc",
            Self::PotPlayer => "potplayer",
            Self::Infuse => "infuse",
            Self::Celluloid => "celluloid",
            Self::Haruna => "haruna",
            Self::Custom => "custom",
        }
    }

    pub fn supports_ipc_monitor(self) -> bool {
        matches!(self, Self::Mpv | Self::Iina | Self::Vlc)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredPlayer {
    pub id: String,
    pub name: String,
    pub kind: ExternalPlayerKind,
    pub executable: PathBuf,
    pub supports_ipc: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExternalLaunchRequest {
    pub source_url: String,
    pub title: Option<String>,
    pub start_position_ms: Option<u64>,
    pub duration_ms: Option<u64>,
    pub headers: BTreeMap<String, String>,
    pub subtitles: Vec<String>,
    pub has_clear_key: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalLaunchPlan {
    pub executable: PathBuf,
    pub args: Vec<String>,
    /// Per-launch IPC endpoint (`\\.\pipe\nuvio-mpv-<pid>-<rand>` on Windows, `<tmp>/nuvio-mpv-<pid>-<rand>.sock` on Unix).
    pub ipc_endpoint: Option<String>,
    /// JSON lines delivered over IPC AFTER launch (keeps auth tokens & signed URLs off argv).
    pub ipc_bootstrap_commands: Vec<String>,
    /// Ephemeral loopback telnet address (`127.0.0.1:<port>`) for VLC Lua CLI monitoring.
    pub vlc_telnet_addr: Option<String>,
    /// Per-launch CSPRNG hex password for VLC Lua CLI telnet auth.
    pub vlc_telnet_password: Option<String>,
}

/// Discovers installed external players for the current OS plus optional custom executable path.
pub fn discover_players(custom_path: Option<&Path>) -> Vec<DiscoveredPlayer> {
    let mut found = Vec::new();
    let path_env = std::env::var_os("PATH").unwrap_or_default();
    let path_dirs: Vec<PathBuf> = std::env::split_paths(&path_env).collect();

    #[cfg(target_os = "windows")]
    {
        for (name, kind, exes, defaults) in [
            (
                "mpv",
                ExternalPlayerKind::Mpv,
                &["mpv.exe"][..],
                &[r"C:\Program Files\mpv\mpv.exe", r"C:\mpv\mpv.exe"][..],
            ),
            (
                "VLC",
                ExternalPlayerKind::Vlc,
                &["vlc.exe"][..],
                &[
                    r"C:\Program Files\VideoLAN\VLC\vlc.exe",
                    r"C:\Program Files (x86)\VideoLAN\VLC\vlc.exe",
                ][..],
            ),
            (
                "MPC-HC",
                ExternalPlayerKind::MpcHc,
                &["mpc-hc64.exe", "mpc-hc.exe"][..],
                &[
                    r"C:\Program Files\MPC-HC\mpc-hc64.exe",
                    r"C:\Program Files (x86)\MPC-HC\mpc-hc.exe",
                ][..],
            ),
            (
                "PotPlayer",
                ExternalPlayerKind::PotPlayer,
                &["PotPlayerMini64.exe", "PotPlayerMini.exe"][..],
                &[
                    r"C:\Program Files\DAUM\PotPlayer\PotPlayerMini64.exe",
                    r"C:\Program Files (x86)\DAUM\PotPlayer\PotPlayerMini.exe",
                ][..],
            ),
        ] {
            if let Some(p) = find_first_exe(&path_dirs, exes, defaults) {
                push_unique(&mut found, name, kind, p);
            }
        }
        for reg in discover_windows_registry_players() {
            if !found
                .iter()
                .any(|f| f.executable.to_string_lossy().eq_ignore_ascii_case(&reg.executable.to_string_lossy()))
            {
                found.push(reg);
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        for (name, kind, exes, defaults) in [
            (
                "IINA",
                ExternalPlayerKind::Iina,
                &["iina-cli"][..],
                &[
                    "/Applications/IINA.app/Contents/MacOS/iina-cli",
                    "/Applications/IINA.app",
                ][..],
            ),
            (
                "mpv",
                ExternalPlayerKind::Mpv,
                &["mpv"][..],
                &["/opt/homebrew/bin/mpv", "/usr/local/bin/mpv"][..],
            ),
            (
                "VLC",
                ExternalPlayerKind::Vlc,
                &["vlc"][..],
                &["/Applications/VLC.app/Contents/MacOS/VLC", "/Applications/VLC.app"][..],
            ),
            (
                "Infuse",
                ExternalPlayerKind::Infuse,
                &[][..],
                &["/Applications/Infuse.app"][..],
            ),
        ] {
            if let Some(p) = find_first_exe(&path_dirs, exes, defaults) {
                push_unique(&mut found, name, kind, p);
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        for (name, kind, exes, defaults) in [
            ("mpv", ExternalPlayerKind::Mpv, &["mpv"][..], &["/usr/bin/mpv"][..]),
            ("VLC", ExternalPlayerKind::Vlc, &["vlc"][..], &["/usr/bin/vlc"][..]),
            (
                "Celluloid",
                ExternalPlayerKind::Celluloid,
                &["celluloid"][..],
                &["/usr/bin/celluloid"][..],
            ),
            (
                "Haruna",
                ExternalPlayerKind::Haruna,
                &["haruna"][..],
                &["/usr/bin/haruna"][..],
            ),
        ] {
            if let Some(p) = find_first_exe(&path_dirs, exes, defaults) {
                push_unique(&mut found, name, kind, p);
            }
        }
        for desktop in discover_linux_desktop_players(&path_dirs) {
            if !found.iter().any(|f| f.executable == desktop.executable) {
                found.push(desktop);
            }
        }
    }

    if let Some(custom) = custom_path.filter(|p| p.exists() && !is_forbidden_windows_script(p)) {
        let name = custom
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Custom")
            .to_owned();
        if !found.iter().any(|f| f.executable == custom) {
            push_unique(&mut found, &name, ExternalPlayerKind::Custom, custom.to_path_buf());
        }
    }

    found
}

fn find_first_exe(path_dirs: &[PathBuf], names: &[&str], defaults: &[&str]) -> Option<PathBuf> {
    for d in defaults {
        let p = PathBuf::from(d);
        if p.exists() {
            return Some(p);
        }
    }
    for dir in path_dirs {
        for name in names {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn push_unique(
    list: &mut Vec<DiscoveredPlayer>,
    name: &str,
    kind: ExternalPlayerKind,
    executable: PathBuf,
) {
    if list.iter().any(|p| p.executable == executable) {
        return;
    }
    list.push(DiscoveredPlayer {
        id: kind.as_id().to_owned(),
        name: name.to_owned(),
        kind,
        executable,
        supports_ipc: kind.supports_ipc_monitor(),
    });
}

#[cfg(target_os = "windows")]
fn discover_windows_registry_players() -> Vec<DiscoveredPlayer> {
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ,
        RegCloseKey, RegEnumKeyExW, RegEnumValueW, RegGetValueW, RegOpenKeyExW,
    };

    const EXTS: &[&str] = &[".mp4", ".mkv", ".avi", ".mov", ".webm", ".m4v", ".m3u8"];

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    fn reg_read_sz(root: HKEY, subkey: &str, name: &str) -> Option<String> {
        let mut buf = vec![0u16; 1024];
        let mut bytes = (buf.len() * 2) as u32;
        let sk = to_wide(subkey);
        let vn = to_wide(name);
        let rc = unsafe {
            RegGetValueW(
                root,
                sk.as_ptr(),
                vn.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        if rc != 0 {
            return None;
        }
        let len = (bytes as usize / 2).saturating_sub(1);
        let s = String::from_utf16_lossy(&buf[..len.min(buf.len())]);
        let trimmed = s.trim_end_matches('\0').trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    }
    fn reg_enum(root: HKEY, subkey: &str, subkeys: bool) -> Vec<String> {
        let mut hkey: HKEY = std::ptr::null_mut();
        let sk = to_wide(subkey);
        let rc = unsafe { RegOpenKeyExW(root, sk.as_ptr(), 0, KEY_READ, &mut hkey) };
        if rc != 0 || hkey.is_null() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut idx = 0u32;
        let mut buf = vec![0u16; 512];
        loop {
            let mut len = buf.len() as u32;
            let rc = if subkeys {
                unsafe {
                    RegEnumKeyExW(
                        hkey,
                        idx,
                        buf.as_mut_ptr(),
                        &mut len,
                        std::ptr::null(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    )
                }
            } else {
                unsafe {
                    RegEnumValueW(
                        hkey,
                        idx,
                        buf.as_mut_ptr(),
                        &mut len,
                        std::ptr::null(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    )
                }
            };
            if rc != 0 {
                break;
            }
            out.push(String::from_utf16_lossy(&buf[..len as usize]));
            idx += 1;
        }
        unsafe { RegCloseKey(hkey) };
        out
    }

    let mut prog_ids: BTreeMap<String, Option<String>> = BTreeMap::new();
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        for app in reg_enum(root, r"Software\RegisteredApplications", false) {
            if let Some(cap) = reg_read_sz(root, r"Software\RegisteredApplications", &app) {
                for ext in EXTS {
                    if let Some(pid) = reg_read_sz(root, &format!(r"{cap}\FileAssociations"), ext) {
                        prog_ids.entry(pid).or_insert_with(|| Some(app.clone()));
                    }
                }
            }
        }
        for client in reg_enum(root, r"Software\Clients\Media", true) {
            for ext in EXTS {
                if let Some(pid) = reg_read_sz(
                    root,
                    &format!(r"Software\Clients\Media\{client}\Capabilities\FileAssociations"),
                    ext,
                ) {
                    prog_ids.entry(pid).or_insert_with(|| Some(client.clone()));
                }
            }
        }
    }
    for ext in EXTS {
        if let Some(pid) = reg_read_sz(
            HKEY_CURRENT_USER,
            &format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{ext}\UserChoice"),
            "ProgId",
        ) {
            prog_ids.entry(pid).or_insert(None);
        }
        for pid in reg_enum(HKEY_CLASSES_ROOT, &format!(r"{ext}\OpenWithProgids"), false) {
            prog_ids.entry(pid).or_insert(None);
        }
    }
    for exe in reg_enum(HKEY_CLASSES_ROOT, "Applications", true) {
        let supported = reg_enum(
            HKEY_CLASSES_ROOT,
            &format!(r"Applications\{exe}\SupportedTypes"),
            false,
        );
        if supported
            .iter()
            .any(|ext| EXTS.contains(&ext.to_ascii_lowercase().as_str()))
        {
            let name = reg_read_sz(
                HKEY_CLASSES_ROOT,
                &format!(r"Applications\{exe}"),
                "FriendlyAppName",
            );
            prog_ids.entry(format!(r"Applications\{exe}")).or_insert(name);
        }
    }

    let mut out = Vec::new();
    for (pid, app_name) in prog_ids {
        let Some(cmd) = reg_read_sz(HKEY_CLASSES_ROOT, &format!(r"{pid}\shell\open\command"), "")
        else {
            continue;
        };
        let Some(exe) = parse_windows_open_command_exe(&cmd) else {
            continue;
        };
        let stem = exe
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if matches!(
            stem.as_str(),
            "cmd" | "explorer" | "rundll32" | "powershell" | "pwsh" | "mshta" | "cscript" | "wscript"
        ) || is_unrelated_windows_app(&stem)
        {
            continue;
        }
        let kind = classify_player_kind(&stem);
        let label = app_name
            .filter(|n| !n.is_empty() && !n.starts_with('@'))
            .unwrap_or_else(|| stem.clone());
        if is_unrelated_windows_app(&label.to_ascii_lowercase()) || !exe.is_file() {
            continue;
        }
        push_unique(&mut out, &label, kind, exe);
    }
    out
}

#[cfg(target_os = "windows")]
fn parse_windows_open_command_exe(cmd: &str) -> Option<PathBuf> {
    let trimmed = cmd.trim();
    let raw_path = if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split_once('"')?.0
    } else {
        trimmed.split_whitespace().next()?
    };
    if raw_path.starts_with(r"\\") || raw_path.starts_with("//") {
        return None;
    }
    let p = PathBuf::from(raw_path);
    (p.is_absolute()
        && p.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe")))
    .then_some(p)
}

#[cfg(target_os = "windows")]
fn is_unrelated_windows_app(lower: &str) -> bool {
    [
        "browser", "editor", "chrome", "msedge", "firefox", "brave", "opera", "vivaldi",
        "iexplore", "notepad", "photos", "premiere", "resolve", "avidemux", "handbrake", "ffmpeg",
    ]
    .iter()
    .any(|bad| lower.contains(bad))
}

/// Parses the first program token from a Linux `.desktop` `Exec=` value following
/// freedesktop.org Desktop Entry quoting and backslash-escaping rules.
pub fn parse_desktop_exec_program(exec_value: &str) -> Option<String> {
    let mut chars = exec_value.trim_start().chars().peekable();
    let mut out = String::new();
    let mut in_quotes = false;
    while let Some(ch) = chars.next() {
        if in_quotes {
            match ch {
                '"' => in_quotes = false,
                '\\' => {
                    let next = chars.next()?;
                    if matches!(next, '"' | '`' | '$' | '\\') {
                        out.push(next);
                    } else {
                        out.push('\\');
                        out.push(next);
                    }
                }
                other => out.push(other),
            }
        } else {
            match ch {
                '"' => in_quotes = true,
                '\\' => {
                    let next = chars.next()?;
                    out.push(next);
                }
                c if c.is_ascii_whitespace() => break,
                other => out.push(other),
            }
        }
    }
    if in_quotes || out.is_empty() {
        return None;
    }
    Some(out)
}

#[cfg(target_os = "linux")]
fn discover_linux_desktop_players(path_dirs: &[PathBuf]) -> Vec<DiscoveredPlayer> {
    let mut dirs = vec![PathBuf::from("/usr/share/applications")];
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        dirs.push(PathBuf::from(xdg).join("applications"));
    } else if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".local/share/applications"));
    }
    let mut out = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let mut name = None;
            let mut exec = None;
            let mut is_player = false;
            let mut has_video_mime = false;
            for line in text.lines() {
                if let Some(v) = line.strip_prefix("Name=") {
                    if name.is_none() {
                        name = Some(v.trim().to_owned());
                    }
                } else if let Some(v) = line.strip_prefix("Exec=") {
                    if exec.is_none() {
                        exec = parse_desktop_exec_program(v);
                    }
                } else if let Some(v) = line.strip_prefix("Categories=") {
                    is_player = v.split(';').any(|c| c.trim() == "Player");
                } else if let Some(v) = line.strip_prefix("MimeType=") {
                    has_video_mime = v.split(';').any(|m| m.trim().starts_with("video/"));
                }
            }
            if !is_player || !has_video_mime {
                continue;
            }
            let (Some(label), Some(bin)) = (name, exec) else {
                continue;
            };
            let exe_path = PathBuf::from(&bin);
            let resolved = if exe_path.is_absolute() && exe_path.is_file() {
                Some(exe_path)
            } else {
                find_first_exe(path_dirs, &[&bin], &[])
            };
            if let Some(exe) = resolved {
                let stem = exe
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if matches!(stem.as_str(), "flatpak" | "snap" | "env") {
                    continue;
                }
                push_unique(&mut out, &label, classify_player_kind(&stem), exe);
            }
        }
    }
    out
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
fn classify_player_kind(stem_lower: &str) -> ExternalPlayerKind {
    if stem_lower.contains("mpv") {
        ExternalPlayerKind::Mpv
    } else if stem_lower.contains("vlc") {
        ExternalPlayerKind::Vlc
    } else if stem_lower.contains("iina") {
        ExternalPlayerKind::Iina
    } else if stem_lower.contains("mpc-hc") {
        ExternalPlayerKind::MpcHc
    } else if stem_lower.contains("potplayer") {
        ExternalPlayerKind::PotPlayer
    } else if stem_lower.contains("celluloid") {
        ExternalPlayerKind::Celluloid
    } else if stem_lower.contains("haruna") {
        ExternalPlayerKind::Haruna
    } else {
        ExternalPlayerKind::Custom
    }
}

fn is_forbidden_windows_script(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "bat" | "cmd"))
}

/// Strictly validates media target: allows ONLY `http://`, `https://` with valid host,
/// or an existing canonicalized regular local file path, with zero control characters.
pub fn validate_external_media_url(raw: &str, has_clear_key: bool) -> Result<String, AppError> {
    if has_clear_key {
        return Err(AppError::InvalidArgument(
            "ClearKey DRM streams cannot be launched in external players".to_owned(),
        ));
    }
    if raw.chars().any(|c| c.is_control() || c == '\0' || c == '\r' || c == '\n') {
        return Err(AppError::InvalidArgument(
            "media URL contains forbidden control characters".to_owned(),
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') {
        return Err(AppError::InvalidArgument(
            "media URL is empty or starts with '-'".to_owned(),
        ));
    }
    if let Ok(parsed) = Url::parse(trimmed) {
        let scheme = parsed.scheme();
        let is_windows_drive = cfg!(target_os = "windows")
            && scheme.len() == 1
            && scheme.as_bytes()[0].is_ascii_alphabetic()
            && trimmed.as_bytes().get(1) == Some(&b':');
        if !is_windows_drive {
            return match scheme {
                "http" | "https" if parsed.host_str().is_some() => Ok(trimmed.to_owned()),
                other => Err(AppError::InvalidArgument(format!(
                    "unsupported external player URL scheme '{other}' (only http/https or local file path allowed)"
                ))),
            };
        }
    }
    let path = Path::new(trimmed);
    if !path.is_file() {
        return Err(AppError::InvalidArgument(
            "external player target is neither a valid http(s) URL nor an existing local file".to_owned(),
        ));
    }
    let canonical = std::fs::canonicalize(path)
        .map_err(|e| AppError::InvalidArgument(format!("failed to canonicalize local media path: {e}")))?;
    let rendered = canonical.to_string_lossy().into_owned();
    #[cfg(target_os = "windows")]
    let rendered = match rendered.strip_prefix(r"\\?\") {
        Some(stripped) if stripped.as_bytes().get(1) == Some(&b':') => stripped.to_owned(),
        _ => rendered,
    };
    if rendered.is_empty()
        || rendered.starts_with('-')
        || rendered.chars().any(|c| c.is_control() || c == '\0' || c == '\r' || c == '\n')
    {
        return Err(AppError::InvalidArgument(
            "canonical local media path is unsafe".to_owned(),
        ));
    }
    Ok(rendered)
}

/// Strips NUL, CR, LF, and ASCII/ISO control characters from any CLI argument value.
pub fn strip_control_chars(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_control() && *c != '\0' && *c != '\r' && *c != '\n')
        .collect()
}

/// Generates a random lowercase hex nonce using CSPRNG (`rand::rngs::OsRng`).
pub fn random_nonce_hex(bytes_len: usize) -> String {
    let mut buf = vec![0u8; bytes_len.max(8)];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    let mut out = String::with_capacity(buf.len() * 2);
    for b in buf {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Generates a per-launch IPC endpoint scoped with current PID and CSPRNG nonce.
pub fn generate_mpv_ipc_endpoint() -> String {
    let pid = std::process::id();
    let nonce = random_nonce_hex(16);
    #[cfg(target_os = "windows")]
    {
        format!(r"\\.\pipe\nuvio-mpv-{pid}-{nonce}")
    }
    #[cfg(not(target_os = "windows"))]
    {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(std::env::temp_dir);
        let dir = base.join("nuvio");
        if std::fs::create_dir_all(&dir).is_ok() {
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        dir.join(format!("nuvio-mpv-{pid}-{nonce}.sock"))
            .display()
            .to_string()
    }
}

/// Builds a hardened external player CLI launch plan with zero flag smuggling and zero auth-token argv leaks.
pub fn build_launch_plan(
    player: &DiscoveredPlayer,
    req: &ExternalLaunchRequest,
) -> Result<ExternalLaunchPlan, AppError> {
    if is_forbidden_windows_script(&player.executable) {
        return Err(AppError::InvalidArgument(
            "refusing to launch .bat/.cmd script as external player".to_owned(),
        ));
    }
    let media_url = validate_external_media_url(&req.source_url, req.has_clear_key)?;
    let title = req
        .title
        .as_deref()
        .map(strip_control_chars)
        .map(|s| s.trim().trim_start_matches('-').trim().to_owned())
        .filter(|s| !s.is_empty());

    let mut clean_headers = BTreeMap::new();
    for (k, v) in &req.headers {
        let ck = strip_control_chars(k).trim().to_owned();
        let cv = strip_control_chars(v).trim().to_owned();
        if ck.is_empty() || cv.is_empty() {
            continue;
        }
        if k.contains('\0') || k.contains('\r') || k.contains('\n')
            || v.contains('\0') || v.contains('\r') || v.contains('\n')
        {
            return Err(AppError::InvalidArgument(
                "HTTP header contains forbidden control characters".to_owned(),
            ));
        }
        clean_headers.insert(ck, cv);
    }

    let clean_subs: Vec<String> = req
        .subtitles
        .iter()
        .filter_map(|s| validate_subtitle_target(s))
        .collect();

    let mut args = Vec::new();
    let mut ipc_endpoint = None;
    let mut ipc_bootstrap_commands = Vec::new();
    let mut vlc_telnet_addr = None;
    let mut vlc_telnet_password = None;

    match player.kind {
        ExternalPlayerKind::Mpv | ExternalPlayerKind::Iina => {
            let is_iina = player.kind == ExternalPlayerKind::Iina;
            let prefix = if is_iina { "--mpv-" } else { "--" };
            let endpoint = generate_mpv_ipc_endpoint();

            if is_iina {
                args.push("--no-stdin".to_owned());
                args.push("--keep-running".to_owned());
                if req.start_position_ms.unwrap_or(0) > 0 {
                    args.push("--mpv-resume-playback=no".to_owned());
                }
            } else {
                args.push("--no-terminal".to_owned());
            }
            args.push(format!("{prefix}idle=yes"));
            args.push(format!("{prefix}input-ipc-server={endpoint}"));
            if let Some(t) = title {
                args.push(format!("{prefix}force-media-title={t}"));
            }
            // Deliver auth headers, loadfile (with start offset), and external subtitles over IPC
            // instead of exposing tokens or signed URLs on process argv!
            if !clean_headers.is_empty() {
                let fields: Vec<String> = clean_headers
                    .iter()
                    .map(|(k, v)| format!("{k}: {v}"))
                    .collect();
                ipc_bootstrap_commands.push(
                    serde_json::json!({
                        "command": ["set_property", "http-header-fields", fields]
                    })
                    .to_string(),
                );
            }
            if let Some(start_ms) = req.start_position_ms.filter(|&ms| ms > 0) {
                let start_secs = format!("{:.3}", start_ms as f64 / 1000.0);
                ipc_bootstrap_commands.push(
                    serde_json::json!({
                        "command": ["loadfile", media_url, "replace", -1, format!("start={start_secs}")]
                    })
                    .to_string(),
                );
            } else {
                ipc_bootstrap_commands.push(
                    serde_json::json!({
                        "command": ["loadfile", media_url, "replace"]
                    })
                    .to_string(),
                );
            }
            for sub in &clean_subs {
                ipc_bootstrap_commands.push(
                    serde_json::json!({
                        "command": ["sub-add", sub, "select"]
                    })
                    .to_string(),
                );
            }
            ipc_endpoint = Some(endpoint);
        }
        ExternalPlayerKind::Vlc => {
            if has_secret_header(&clean_headers) {
                return Err(AppError::InvalidArgument(
                    "VLC CLI cannot receive secret auth headers off-argv; use mpv/IINA".to_owned(),
                ));
            }
            let password = random_nonce_hex(16);
            let port = reserve_ephemeral_loopback_port()?;
            let addr = format!("127.0.0.1:{port}");
            #[cfg(not(target_os = "macos"))]
            args.push("--no-one-instance".to_owned());
            args.push("--play-and-exit".to_owned());
            args.push("--extraintf=luacli".to_owned());
            args.push(format!(
                "--lua-config=cli={{host='telnet://{addr}',password='{password}'}}"
            ));
            if let Some(t) = title {
                args.push(format!("--meta-title={t}"));
            }
            if let Some(start_ms) = req.start_position_ms.filter(|&ms| ms > 0) {
                args.push(format!("--start-time={:.3}", start_ms as f64 / 1000.0));
            }
            if let Some(referrer) = clean_headers
                .iter()
                .find(|(k, _)| {
                    k.eq_ignore_ascii_case("referer") || k.eq_ignore_ascii_case("referrer")
                })
                .map(|(_, v)| v.as_str())
                .filter(|v| !v.starts_with('-'))
            {
                args.push(format!("--http-referrer={referrer}"));
            }
            if let Some(first_sub) = clean_subs.first() {
                args.push(format!("--sub-file={first_sub}"));
            }
            // Always terminate options with `--` before positional media URL to prevent flag smuggling.
            args.push("--".to_owned());
            args.push(media_url);
            vlc_telnet_addr = Some(addr);
            vlc_telnet_password = Some(password);
        }
        _ => {
            if has_secret_header(&clean_headers) {
                return Err(AppError::InvalidArgument(
                    "external player does not support secure header forwarding".to_owned(),
                ));
            }
            // Always terminate options with `--` before positional media URL.
            args.push("--".to_owned());
            args.push(media_url);
        }
    }

    Ok(ExternalLaunchPlan {
        executable: player.executable.clone(),
        args,
        ipc_endpoint,
        ipc_bootstrap_commands,
        vlc_telnet_addr,
        vlc_telnet_password,
    })
}

fn validate_subtitle_target(raw: &str) -> Option<String> {
    if raw.chars().any(|c| c.is_control() || c == '\0' || c == '\r' || c == '\n') {
        return None;
    }
    let t = raw.trim();
    if t.is_empty() || t.starts_with('-') {
        return None;
    }
    if let Ok(parsed) = Url::parse(t) {
        let scheme = parsed.scheme();
        let is_windows_drive = cfg!(target_os = "windows")
            && scheme.len() == 1
            && scheme.as_bytes()[0].is_ascii_alphabetic()
            && t.as_bytes().get(1) == Some(&b':');
        if !is_windows_drive {
            return matches!(scheme, "http" | "https")
                .then(|| parsed.host_str().map(|_| t.to_owned()))
                .flatten();
        }
    }
    let path = Path::new(t);
    if !path.is_file() {
        return None;
    }
    let canonical = std::fs::canonicalize(path).ok()?;
    let rendered = canonical.to_string_lossy().into_owned();
    #[cfg(target_os = "windows")]
    let rendered = match rendered.strip_prefix(r"\\?\") {
        Some(stripped) if stripped.as_bytes().get(1) == Some(&b':') => stripped.to_owned(),
        _ => rendered,
    };
    if rendered.is_empty()
        || rendered.starts_with('-')
        || rendered.chars().any(|c| c.is_control() || c == '\0' || c == '\r' || c == '\n')
    {
        return None;
    }
    Some(rendered)
}

fn has_secret_header(headers: &BTreeMap<String, String>) -> bool {
    headers.keys().any(|k| {
        let lower = k.to_ascii_lowercase();
        matches!(
            lower.as_str(),
            "authorization"
                | "proxy-authorization"
                | "cookie"
                | "x-api-key"
                | "x-plex-token"
                | "x-emby-token"
                | "x-mediabrowser-token"
        )
    })
}

fn reserve_ephemeral_loopback_port() -> Result<u16, AppError> {
    const MAX_ATTEMPTS: usize = 8;
    let mut last_err = None;
    for _ in 0..MAX_ATTEMPTS {
        match std::net::TcpListener::bind("127.0.0.1:0") {
            Ok(listener) => match listener.local_addr() {
                Ok(addr) if addr.port() != 0 => return Ok(addr.port()),
                Ok(_) => {
                    last_err = Some("OS returned port 0 for ephemeral VLC listener".to_owned());
                }
                Err(e) => {
                    last_err = Some(format!("failed reading ephemeral VLC port: {e}"));
                }
            },
            Err(e) => {
                last_err = Some(format!("failed binding ephemeral VLC port: {e}"));
            }
        }
    }
    Err(AppError::Network(last_err.unwrap_or_else(|| {
        "failed allocating ephemeral VLC port".to_owned()
    })))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalPlaybackUpdate {
    pub position_ms: i64,
    pub duration_ms: i64,
    pub playing: bool,
    pub eof: bool,
    pub is_seek: bool,
    pub should_save_progress: bool,
    pub timestamp_ms: i64,
}

/// Stateful progress/seek/pause/EOF tracker with `10s` save throttle and `|Δpos| > 15s` seek detection.
#[derive(Debug, Clone)]
pub struct ExternalPlaybackTracker {
    fallback_duration_ms: i64,
    last_position_ms: Option<i64>,
    last_playing: Option<bool>,
    last_saved_at_ms: Option<i64>,
    finished: bool,
}

impl ExternalPlaybackTracker {
    pub fn new(fallback_duration_ms: Option<u64>) -> Self {
        Self {
            fallback_duration_ms: fallback_duration_ms.unwrap_or(0) as i64,
            last_position_ms: None,
            last_playing: None,
            last_saved_at_ms: None,
            finished: false,
        }
    }

    pub fn update(
        &mut self,
        position_ms: i64,
        duration_ms: i64,
        playing: bool,
        eof: bool,
        now: DateTime<Utc>,
    ) -> Option<ExternalPlaybackUpdate> {
        if self.finished {
            return None;
        }
        let dur = if duration_ms > 0 {
            duration_ms
        } else {
            self.fallback_duration_ms
        };
        if dur <= 0 || position_ms < 0 {
            return None;
        }
        let pos = if eof { dur } else { position_ms.min(dur) };
        let is_seek = self
            .last_position_ms
            .is_some_and(|prev| (pos - prev).abs() > EXTERNAL_SEEK_DELTA_MS);
        let pause_transition = self.last_playing.is_some_and(|prev| prev != playing);
        let now_ms = now.timestamp_millis();
        let save_due = self
            .last_saved_at_ms
            .is_none_or(|prev| now_ms.saturating_sub(prev) >= EXTERNAL_SAVE_INTERVAL_MS);
        let should_save_progress = eof || is_seek || pause_transition || (playing && save_due);

        if should_save_progress {
            self.last_saved_at_ms = Some(now_ms);
        }
        self.last_position_ms = Some(pos);
        self.last_playing = Some(playing);
        if eof {
            self.finished = true;
        }

        Some(ExternalPlaybackUpdate {
            position_ms: pos,
            duration_ms: dur,
            playing,
            eof,
            is_seek,
            should_save_progress,
            timestamp_ms: now_ms,
        })
    }
}

/// JSON commands sent immediately after connecting to mpv/IINA JSON IPC.
pub fn mpv_observe_commands() -> String {
    ["time-pos", "duration", "pause", "eof-reached"]
        .iter()
        .enumerate()
        .map(|(i, prop)| {
            serde_json::json!({
                "command": ["observe_property", i + 1, prop]
            })
            .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

/// Parses newline-delimited mpv JSON IPC events into tracker updates.
#[derive(Debug)]
pub struct MpvIpcParser {
    tracker: ExternalPlaybackTracker,
    position_ms: Option<i64>,
    duration_ms: i64,
    playing: bool,
}

impl MpvIpcParser {
    pub fn new(fallback_duration_ms: Option<u64>) -> Self {
        Self {
            tracker: ExternalPlaybackTracker::new(fallback_duration_ms),
            position_ms: None,
            duration_ms: fallback_duration_ms.unwrap_or(0) as i64,
            playing: true,
        }
    }

    /// Returns `(optional_update, should_stop_monitoring)`.
    pub fn accept_line(
        &mut self,
        line: &str,
        now: DateTime<Utc>,
    ) -> (Option<ExternalPlaybackUpdate>, bool) {
        let Ok(val) = serde_json::from_str::<Value>(line.trim()) else {
            return (None, false);
        };
        match val.get("event").and_then(Value::as_str) {
            Some("shutdown") => {
                let upd = self
                    .position_ms
                    .and_then(|pos| self.tracker.update(pos, self.duration_ms, false, false, now));
                (upd, true)
            }
            Some("end-file") => {
                let eof = val.get("reason").and_then(Value::as_str) == Some("eof");
                let upd = self
                    .position_ms
                    .and_then(|pos| self.tracker.update(pos, self.duration_ms, self.playing, eof, now));
                (upd, true)
            }
            Some("property-change") => {
                let name = val.get("name").and_then(Value::as_str).unwrap_or("");
                match name {
                    "time-pos" => {
                        if let Some(secs) = val.get("data").and_then(Value::as_f64) {
                            if secs.is_finite() && secs >= 0.0 {
                                let pos = (secs * 1000.0).round() as i64;
                                self.position_ms = Some(pos);
                                return (
                                    self.tracker.update(pos, self.duration_ms, self.playing, false, now),
                                    false,
                                );
                            }
                        }
                    }
                    "duration" => {
                        if let Some(secs) = val.get("data").and_then(Value::as_f64) {
                            if secs.is_finite() && secs > 0.0 {
                                self.duration_ms = (secs * 1000.0).round() as i64;
                            }
                        }
                    }
                    "pause" => {
                        if let Some(paused) = val.get("data").and_then(Value::as_bool) {
                            self.playing = !paused;
                            if let Some(pos) = self.position_ms {
                                return (
                                    self.tracker.update(pos, self.duration_ms, self.playing, false, now),
                                    false,
                                );
                            }
                        }
                    }
                    "eof-reached" => {
                        if val.get("data").and_then(Value::as_bool) == Some(true) {
                            let pos = self.position_ms.unwrap_or(self.duration_ms);
                            return (
                                self.tracker.update(pos, self.duration_ms, self.playing, true, now),
                                true,
                            );
                        }
                    }
                    _ => {}
                }
                (None, false)
            }
            _ => (None, false),
        }
    }
}

/// Parses VLC Lua CLI telnet output lines into tracker updates.
#[derive(Debug)]
pub struct VlcTelnetParser {
    tracker: ExternalPlaybackTracker,
    pending_playing: Option<bool>,
    pending_pos_ms: Option<i64>,
    last_sample: Option<(i64, i64, bool)>,
    saw_stopped: bool,
}

impl VlcTelnetParser {
    pub fn new(fallback_duration_ms: Option<u64>) -> Self {
        Self {
            tracker: ExternalPlaybackTracker::new(fallback_duration_ms),
            pending_playing: None,
            pending_pos_ms: None,
            last_sample: None,
            saw_stopped: false,
        }
    }

    pub fn accept_line(
        &mut self,
        raw: &str,
        now: DateTime<Utc>,
    ) -> (Option<ExternalPlaybackUpdate>, bool) {
        let line = raw.trim_start_matches(['>', ' ']).trim();
        if line == "( state playing )" {
            self.pending_playing = Some(true);
            self.pending_pos_ms = None;
            return (None, false);
        }
        if line == "( state paused )" {
            self.pending_playing = Some(false);
            self.pending_pos_ms = None;
            return (None, false);
        }
        if line == "( state stopped )" {
            self.saw_stopped = true;
            if let Some((pos, dur, _)) = self.last_sample {
                let eof = dur > 0 && dur.saturating_sub(pos) <= 1_500;
                return (self.tracker.update(pos, dur, false, eof, now), true);
            }
            return (None, true);
        }
        if let Some(active) = self.pending_playing {
            if let Ok(secs) = line.parse::<i64>() {
                let ms = secs.saturating_mul(1_000);
                if let Some(pos_ms) = self.pending_pos_ms.take() {
                    self.pending_playing = None;
                    let dur = ms.max(0);
                    self.last_sample = Some((pos_ms, dur, active));
                    return (self.tracker.update(pos_ms, dur, active, false, now), false);
                } else {
                    self.pending_pos_ms = Some(ms);
                }
            }
        }
        (None, false)
    }

    pub fn is_stopped(&self) -> bool {
        self.saw_stopped
    }
}

/// Runs mpv/IINA JSON IPC monitoring over a loopback TCP address, Unix socket, or Windows named pipe.
pub fn monitor_mpv_stream<R: Read, W: Write>(
    reader: R,
    mut writer: W,
    bootstrap_commands: &[String],
    fallback_duration_ms: Option<u64>,
    mut on_update: impl FnMut(ExternalPlaybackUpdate),
) -> Result<(), AppError> {
    for cmd in bootstrap_commands {
        writer
            .write_all(cmd.as_bytes())
            .and_then(|()| writer.write_all(b"\n"))
            .map_err(|e| AppError::Io(e))?;
    }
    let obs = mpv_observe_commands();
    writer
        .write_all(obs.as_bytes())
        .and_then(|()| writer.flush())
        .map_err(|e| AppError::Io(e))?;

    let mut parser = MpvIpcParser::new(fallback_duration_ms);
    let mut buf_reader = BufReader::new(reader);
    let mut line = Vec::with_capacity(1024);
    loop {
        line.clear();
        let n = read_bounded_line(&mut buf_reader, &mut line, MAX_IPC_LINE_BYTES)?;
        if n == 0 {
            break;
        }
        let text = String::from_utf8_lossy(&line);
        let (upd, stop) = parser.accept_line(&text, Utc::now());
        if let Some(u) = upd {
            on_update(u);
        }
        if stop {
            break;
        }
    }
    Ok(())
}

/// Connects to an mpv/IINA IPC endpoint (Windows Named Pipe with `ERROR_FILE_NOT_FOUND`/`ERROR_PIPE_BUSY` retry,
/// POSIX Unix socket retry, or loopback TCP for tests) and streams `ExternalPlaybackUpdate` events.
pub fn monitor_mpv_ipc(
    endpoint: &str,
    bootstrap_commands: &[String],
    fallback_duration_ms: Option<u64>,
    on_update: impl FnMut(ExternalPlaybackUpdate),
) -> Result<(), AppError> {
    #[cfg(target_os = "windows")]
    if endpoint.starts_with(r"\\.\pipe\") {
        return monitor_windows_named_pipe(
            endpoint,
            bootstrap_commands,
            fallback_duration_ms,
            on_update,
        );
    }

    #[cfg(unix)]
    if endpoint.starts_with('/') {
        let deadline = Instant::now() + PIPE_CONNECT_TIMEOUT;
        let stream = loop {
            match std::os::unix::net::UnixStream::connect(endpoint) {
                Ok(s) => break s,
                Err(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => return Err(AppError::Io(e)),
            }
        };
        let reader = stream.try_clone().map_err(AppError::Io)?;
        return monitor_mpv_stream(reader, stream, bootstrap_commands, fallback_duration_ms, on_update);
    }

    let addr: SocketAddr = endpoint
        .parse()
        .map_err(|e| AppError::InvalidArgument(format!("invalid mpv IPC endpoint: {e}")))?;
    if !addr.ip().is_loopback() {
        return Err(AppError::InvalidArgument(
            "mpv TCP IPC monitor restricted to loopback addresses".to_owned(),
        ));
    }
    let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).map_err(AppError::Io)?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let reader = stream.try_clone().map_err(AppError::Io)?;
    monitor_mpv_stream(reader, stream, bootstrap_commands, fallback_duration_ms, on_update)
}

#[cfg(target_os = "windows")]
fn monitor_windows_named_pipe(
    pipe_name: &str,
    bootstrap_commands: &[String],
    fallback_duration_ms: Option<u64>,
    on_update: impl FnMut(ExternalPlaybackUpdate),
) -> Result<(), AppError> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Win32::Foundation::{
        ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_NO_DATA, ERROR_PIPE_BUSY, HANDLE,
    };
    use windows_sys::Win32::System::Pipes::{PIPE_READMODE_BYTE, SetNamedPipeHandleState};

    struct PipeReader<'a>(&'a std::fs::File);
    impl Read for PipeReader<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            match self.0.read(buf) {
                Ok(n) => Ok(n),
                Err(e)
                    if matches!(
                        e.raw_os_error().map(|c| c as u32),
                        Some(ERROR_NO_DATA) | Some(ERROR_BROKEN_PIPE)
                    ) =>
                {
                    Ok(0)
                }
                Err(e) => Err(e),
            }
        }
    }

    let deadline = Instant::now() + PIPE_CONNECT_TIMEOUT;
    let file = loop {
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(pipe_name)
        {
            Ok(f) => break f,
            Err(e)
                if matches!(
                    e.raw_os_error().map(|c| c as u32),
                    Some(ERROR_FILE_NOT_FOUND) | Some(ERROR_PIPE_BUSY)
                ) && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(AppError::Io(e)),
        }
    };
    let mut mode = PIPE_READMODE_BYTE;
    unsafe {
        let _ = SetNamedPipeHandleState(
            file.as_raw_handle() as HANDLE,
            &mut mode,
            std::ptr::null(),
            std::ptr::null(),
        );
    }
    monitor_mpv_stream(
        PipeReader(&file),
        &file,
        bootstrap_commands,
        fallback_duration_ms,
        on_update,
    )
}

/// Connects to VLC Lua CLI telnet on `127.0.0.1:<port>`, authenticates, and polls every `poll_interval`.
pub fn monitor_vlc_telnet(
    addr_str: &str,
    password: &str,
    fallback_duration_ms: Option<u64>,
    poll_interval: Duration,
    mut on_update: impl FnMut(ExternalPlaybackUpdate),
) -> Result<(), AppError> {
    let addr: SocketAddr = addr_str
        .parse()
        .map_err(|e| AppError::InvalidArgument(format!("invalid VLC telnet addr: {e}")))?;
    if !addr.ip().is_loopback() {
        return Err(AppError::InvalidArgument(
            "VLC telnet monitor restricted to 127.0.0.1 loopback".to_owned(),
        ));
    }
    let clean_pw = strip_control_chars(password);
    let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).map_err(AppError::Io)?;
    let _ = stream.set_read_timeout(Some(poll_interval.max(Duration::from_millis(50))));
    let mut writer = stream.try_clone().map_err(AppError::Io)?;
    let mut reader = BufReader::new(stream);

    writer
        .write_all(format!("{clean_pw}\n").as_bytes())
        .and_then(|()| writer.flush())
        .map_err(AppError::Io)?;

    let mut parser = VlcTelnetParser::new(fallback_duration_ms);
    let mut line = Vec::with_capacity(256);
    loop {
        if writer
            .write_all(b"status\nget_time\nget_length\n")
            .and_then(|()| writer.flush())
            .is_err()
        {
            break;
        }
        let poll_deadline = Instant::now() + poll_interval;
        while Instant::now() < poll_deadline {
            line.clear();
            match read_bounded_line(&mut reader, &mut line, MAX_IPC_LINE_BYTES) {
                Ok(0) => {
                    let _ = writer.shutdown(Shutdown::Both);
                    return Ok(());
                }
                Ok(_) => {
                    let text = String::from_utf8_lossy(&line);
                    let (upd, stop) = parser.accept_line(&text, Utc::now());
                    if let Some(u) = upd {
                        on_update(u);
                    }
                    if stop {
                        let _ = writer.shutdown(Shutdown::Both);
                        return Ok(());
                    }
                }
                Err(AppError::Io(ref e))
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    break;
                }
                Err(e) => return Err(e),
            }
        }
    }
    Ok(())
}

fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    out: &mut Vec<u8>,
    max_bytes: usize,
) -> Result<usize, AppError> {
    let mut total = 0usize;
    loop {
        let buf = reader.fill_buf().map_err(AppError::Io)?;
        if buf.is_empty() {
            return Ok(total);
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let take = (pos + 1).min(max_bytes.saturating_sub(out.len()));
            out.extend_from_slice(&buf[..take]);
            reader.consume(pos + 1);
            total += pos + 1;
            return Ok(total);
        }
        let len = buf.len();
        let take = len.min(max_bytes.saturating_sub(out.len()));
        out.extend_from_slice(&buf[..take]);
        reader.consume(len);
        total += len;
        if out.len() >= max_bytes {
            return Ok(total);
        }
    }
}

/// Ensures unused-import cleanliness on targets where `Instant` is only used by Unix/Windows pipe retry.
#[cfg(not(any(target_os = "windows", unix)))]
fn _unused_instant_marker(_: Instant) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_launch_plan_sends_numeric_loadfile_index_for_nonzero_start() {
        let player = DiscoveredPlayer {
            id: "mpv".to_owned(),
            name: "mpv".to_owned(),
            kind: ExternalPlayerKind::Mpv,
            executable: PathBuf::from("/usr/bin/mpv"),
            supports_ipc: true,
        };
        let req = ExternalLaunchRequest {
            source_url: "https://cdn.example.com/movie.mkv".to_owned(),
            start_position_ms: Some(12_500),
            ..Default::default()
        };
        let plan = build_launch_plan(&player, &req).expect("launch plan should succeed");
        let loadfile_cmd = plan
            .ipc_bootstrap_commands
            .iter()
            .map(|line| serde_json::from_str::<Value>(line).expect("valid JSON IPC command"))
            .find(|v| v.get("command").and_then(Value::as_array).and_then(|a| a.first()).and_then(Value::as_str) == Some("loadfile"))
            .expect("loadfile command present");
        let args = loadfile_cmd["command"].as_array().expect("command array");
        assert_eq!(args.len(), 5);
        assert_eq!(args[3].as_i64(), Some(-1));
        assert_eq!(args[4].as_str(), Some("start=12.500"));
    }
}
