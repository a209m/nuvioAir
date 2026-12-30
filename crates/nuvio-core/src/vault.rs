use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::ptr::write_volatile;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::Argon2;
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};

use crate::AppError;

pub const KEYRING_SERVICE: &str = "com.nuvio.media.desktop";
pub const MASTER_KEY_USER: &str = "master_key_v1";

const VAULT_MAGIC: &[u8; 4] = b"NUVV";
const VAULT_VERSION: u8 = 1;
const MODE_KEYRING: u8 = 0;
const MODE_ARGON2_FALLBACK: u8 = 1;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
const AAD_LEN: usize = 4 + 1 + 1 + SALT_LEN;
const HEADER_LEN: usize = AAD_LEN + NONCE_LEN;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Wrapper that zeroes 32-byte key material when dropped.
struct SecretKey([u8; 32]);

impl SecretKey {
    fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl Drop for SecretKey {
    fn drop(&mut self) {
        for byte in &mut self.0 {
            unsafe { write_volatile(byte, 0) };
        }
    }
}

/// Abstract master-key storage so unit tests never touch the host OS credential store.
pub trait MasterKeyProvider: Send + Sync {
    fn get_key(&self) -> Result<Option<[u8; 32]>, AppError>;
    fn set_key(&self, key: &[u8; 32]) -> Result<(), AppError>;
    fn delete_key(&self) -> Result<(), AppError>;
}

/// OS keyring backend storing ONLY a single 32-byte hex-encoded master key
/// (64 bytes, well under the 2,560-byte Windows Credential Manager limit).
pub struct OsKeyringProvider;

impl MasterKeyProvider for OsKeyringProvider {
    fn get_key(&self) -> Result<Option<[u8; 32]>, AppError> {
        #[cfg(any(
            target_os = "windows",
            target_os = "macos",
            target_os = "linux",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd",
            target_os = "dragonfly"
        ))]
        {
            let entry = keyring::Entry::new(KEYRING_SERVICE, MASTER_KEY_USER)
                .map_err(|e| AppError::Platform(format!("keyring init failed: {e}")))?;
            match entry.get_password() {
                Ok(hex_str) => decode_master_key_hex(&hex_str).map(Some),
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(e) => Err(AppError::Platform(format!("keyring read failed: {e}"))),
            }
        }
        #[cfg(not(any(
            target_os = "windows",
            target_os = "macos",
            target_os = "linux",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd",
            target_os = "dragonfly"
        )))]
        {
            Err(AppError::Platform("OS keyring unavailable on this platform".to_owned()))
        }
    }

    fn set_key(&self, key: &[u8; 32]) -> Result<(), AppError> {
        #[cfg(any(
            target_os = "windows",
            target_os = "macos",
            target_os = "linux",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd",
            target_os = "dragonfly"
        ))]
        {
            let entry = keyring::Entry::new(KEYRING_SERVICE, MASTER_KEY_USER)
                .map_err(|e| AppError::Platform(format!("keyring init failed: {e}")))?;
            entry
                .set_password(&hex::encode(key))
                .map_err(|e| AppError::Platform(format!("keyring write failed: {e}")))
        }
        #[cfg(not(any(
            target_os = "windows",
            target_os = "macos",
            target_os = "linux",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd",
            target_os = "dragonfly"
        )))]
        {
            let _ = key;
            Err(AppError::Platform("OS keyring unavailable on this platform".to_owned()))
        }
    }

    fn delete_key(&self) -> Result<(), AppError> {
        #[cfg(any(
            target_os = "windows",
            target_os = "macos",
            target_os = "linux",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd",
            target_os = "dragonfly"
        ))]
        {
            let entry = keyring::Entry::new(KEYRING_SERVICE, MASTER_KEY_USER)
                .map_err(|e| AppError::Platform(format!("keyring init failed: {e}")))?;
            match entry.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                Err(e) => Err(AppError::Platform(format!("keyring delete failed: {e}"))),
            }
        }
        #[cfg(not(any(
            target_os = "windows",
            target_os = "macos",
            target_os = "linux",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd",
            target_os = "dragonfly"
        )))]
        {
            Ok(())
        }
    }
}

struct VaultState {
    key: Option<SecretKey>,
    mode: u8,
    salt: [u8; SALT_LEN],
    entries: BTreeMap<String, String>,
    using_fallback_vault: bool,
    force_fallback: bool,
}

/// Encrypted secret vault backed by AES-256-GCM in `<dataDir>/vault.enc`.
pub struct SecretVault {
    vault_path: PathBuf,
    provider: Arc<dyn MasterKeyProvider>,
    state: Mutex<VaultState>,
}

impl SecretVault {
    pub fn open(vault_path: PathBuf) -> Result<Self, AppError> {
        Self::open_with_provider(vault_path, Arc::new(OsKeyringProvider))
    }

    pub fn open_with_provider(
        vault_path: PathBuf,
        provider: Arc<dyn MasterKeyProvider>,
    ) -> Result<Self, AppError> {
        Self::open_internal(vault_path, provider, false)
    }

    /// Forces Argon2id headless fallback mode (primarily for diagnostics and tests).
    pub fn open_fallback_only(vault_path: PathBuf) -> Result<Self, AppError> {
        Self::open_internal(vault_path, Arc::new(UnavailableKeyProvider), true)
    }

    fn open_internal(
        vault_path: PathBuf,
        provider: Arc<dyn MasterKeyProvider>,
        force_fallback: bool,
    ) -> Result<Self, AppError> {
        let state = if vault_path.exists() {
            load_existing_vault(&vault_path, provider.as_ref(), force_fallback)?
        } else {
            VaultState {
                key: None,
                mode: if force_fallback {
                    MODE_ARGON2_FALLBACK
                } else {
                    MODE_KEYRING
                },
                salt: [0u8; SALT_LEN],
                entries: BTreeMap::new(),
                using_fallback_vault: force_fallback,
                force_fallback,
            }
        };

        Ok(Self {
            vault_path,
            provider,
            state: Mutex::new(state),
        })
    }

    pub fn using_fallback_vault(&self) -> bool {
        self.state
            .lock()
            .map(|g| g.using_fallback_vault)
            .unwrap_or(false)
    }

    pub fn has_secret(&self, key: &str) -> Result<bool, AppError> {
        let guard = self.lock_state()?;
        Ok(guard.entries.contains_key(key))
    }

    /// Returns a masked last-4 hint (`"••••a1b2"`), or `"••••"` when secret length <= 4.
    pub fn secret_hint(&self, key: &str) -> Result<Option<String>, AppError> {
        let guard = self.lock_state()?;
        let Some(val) = guard.entries.get(key) else {
            return Ok(None);
        };
        let char_count = val.chars().count();
        if char_count <= 4 {
            return Ok(Some("••••".to_owned()));
        }
        let tail: String = val.chars().skip(char_count - 4).collect();
        Ok(Some(format!("••••{tail}")))
    }

    pub fn get_secret(&self, key: &str) -> Result<Option<String>, AppError> {
        let guard = self.lock_state()?;
        Ok(guard.entries.get(key).cloned())
    }

    pub fn set_secret(&self, key: &str, value: &str) -> Result<(), AppError> {
        if key.trim().is_empty() {
            return Err(AppError::InvalidArgument("secret key must not be empty".to_owned()));
        }
        let mut guard = self.lock_state()?;
        self.ensure_key_initialized(&mut guard)?;
        let prev = guard.entries.insert(key.to_owned(), value.to_owned());
        if let Err(err) = persist_vault(&self.vault_path, &guard) {
            match prev {
                Some(old) => {
                    guard.entries.insert(key.to_owned(), old);
                }
                None => {
                    guard.entries.remove(key);
                }
            }
            return Err(err);
        }
        Ok(())
    }

    pub fn delete_secret(&self, key: &str) -> Result<(), AppError> {
        let mut guard = self.lock_state()?;
        if let Some(prev) = guard.entries.remove(key) {
            if self.vault_path.exists() {
                if let Err(err) = persist_vault(&self.vault_path, &guard) {
                    guard.entries.insert(key.to_owned(), prev);
                    return Err(err);
                }
            }
        }
        Ok(())
    }

    pub fn list_keys(&self) -> Result<Vec<String>, AppError> {
        let guard = self.lock_state()?;
        Ok(guard.entries.keys().cloned().collect())
    }

    /// Clears all in-memory secrets, removes `vault.enc`, and deletes the keyring master key.
    pub fn wipe_all(&self) -> Result<(), AppError> {
        let mut guard = self.lock_state()?;
        self.wipe_all_with_guard(&mut guard)
    }

    pub(crate) fn wipe_with<T>(
        &self,
        op: impl FnOnce(&mut dyn FnMut() -> Result<(), AppError>) -> Result<T, AppError>,
    ) -> Result<T, AppError> {
        let mut guard = self.lock_state()?;
        let mut wipe_vault = || self.wipe_all_with_guard(&mut guard);
        op(&mut wipe_vault)
    }

    fn wipe_all_with_guard(&self, guard: &mut VaultState) -> Result<(), AppError> {
        for val in guard.entries.values_mut() {
            // Best-effort clear of secret value buffer before dropping.
            let bytes = unsafe { val.as_bytes_mut() };
            for b in bytes {
                unsafe { write_volatile(b, 0) };
            }
        }
        guard.entries.clear();
        guard.key = None;
        guard.salt = [0u8; SALT_LEN];
        guard.mode = if guard.force_fallback {
            MODE_ARGON2_FALLBACK
        } else {
            MODE_KEYRING
        };
        guard.using_fallback_vault = guard.force_fallback;

        if self.vault_path.exists() {
            fs::remove_file(&self.vault_path)?;
        }
        if !guard.force_fallback {
            // Consistent with `replay_pending_wipe`: once `vault.enc` is removed, do not abort
            // `wipe()` (or strand `.wipe_pending`) when no OS keyring daemon is available.
            if let Err(err) = self.provider.delete_key() {
                tracing::warn!(%err, "ignoring keyring delete_key error while wiping vault");
            }
        }
        Ok(())
    }

    fn ensure_key_initialized(&self, state: &mut VaultState) -> Result<(), AppError> {
        if state.key.is_some() {
            return Ok(());
        }
        if state.force_fallback {
            let mut salt = [0u8; SALT_LEN];
            OsRng.fill_bytes(&mut salt);
            let derived = derive_fallback_key(&self.vault_path, &salt)?;
            state.salt = salt;
            state.mode = MODE_ARGON2_FALLBACK;
            state.using_fallback_vault = true;
            state.key = Some(derived);
            return Ok(());
        }

        match self.provider.get_key() {
            Ok(Some(existing)) => {
                state.mode = MODE_KEYRING;
                state.salt = [0u8; SALT_LEN];
                state.using_fallback_vault = false;
                state.key = Some(SecretKey(existing));
                Ok(())
            }
            Ok(None) => {
                let mut raw = [0u8; 32];
                OsRng.fill_bytes(&mut raw);
                match self.provider.set_key(&raw) {
                    Ok(()) => {
                        state.mode = MODE_KEYRING;
                        state.salt = [0u8; SALT_LEN];
                        state.using_fallback_vault = false;
                        state.key = Some(SecretKey(raw));
                        Ok(())
                    }
                    Err(err) => {
                        for b in &mut raw {
                            unsafe { write_volatile(b, 0) };
                        }
                        ensure_no_keyring_vault_on_disk(&self.vault_path, &err)?;
                        let mut salt = [0u8; SALT_LEN];
                        OsRng.fill_bytes(&mut salt);
                        let derived = derive_fallback_key(&self.vault_path, &salt)?;
                        state.salt = salt;
                        state.mode = MODE_ARGON2_FALLBACK;
                        state.using_fallback_vault = true;
                        state.key = Some(derived);
                        Ok(())
                    }
                }
            }
            Err(err) => {
                ensure_no_keyring_vault_on_disk(&self.vault_path, &err)?;
                let mut salt = [0u8; SALT_LEN];
                OsRng.fill_bytes(&mut salt);
                let derived = derive_fallback_key(&self.vault_path, &salt)?;
                state.salt = salt;
                state.mode = MODE_ARGON2_FALLBACK;
                state.using_fallback_vault = true;
                state.key = Some(derived);
                Ok(())
            }
        }
    }

    fn lock_state(&self) -> Result<std::sync::MutexGuard<'_, VaultState>, AppError> {
        self.state
            .lock()
            .map_err(|_| AppError::Vault("vault mutex poisoned".to_owned()))
    }
}

struct UnavailableKeyProvider;

impl MasterKeyProvider for UnavailableKeyProvider {
    fn get_key(&self) -> Result<Option<[u8; 32]>, AppError> {
        Err(AppError::Platform("keyring disabled".to_owned()))
    }
    fn set_key(&self, _key: &[u8; 32]) -> Result<(), AppError> {
        Err(AppError::Platform("keyring disabled".to_owned()))
    }
    fn delete_key(&self) -> Result<(), AppError> {
        Ok(())
    }
}

fn vault_header_mode(vault_path: &Path) -> Option<u8> {
    use std::io::Read;
    let mut file = File::open(vault_path).ok()?;
    let mut hdr = [0u8; 6];
    file.read_exact(&mut hdr).ok()?;
    if &hdr[0..4] == VAULT_MAGIC && hdr[4] == VAULT_VERSION {
        Some(hdr[5])
    } else {
        None
    }
}

fn ensure_no_keyring_vault_on_disk(vault_path: &Path, cause: &AppError) -> Result<(), AppError> {
    if vault_header_mode(vault_path) == Some(MODE_KEYRING) {
        return Err(AppError::Vault(format!(
            "OS keyring unavailable for existing keyring-mode vault.enc; refusing fallback downgrade: {cause}"
        )));
    }
    Ok(())
}

fn load_existing_vault(
    vault_path: &Path,
    provider: &dyn MasterKeyProvider,
    force_fallback: bool,
) -> Result<VaultState, AppError> {
    #[cfg(unix)]
    enforce_vault_file_mode_0600(vault_path)?;
    let raw = fs::read(vault_path)?;
    if raw.len() < HEADER_LEN + 16 {
        return Err(AppError::Vault("vault.enc is truncated or corrupt".to_owned()));
    }
    if &raw[0..4] != VAULT_MAGIC {
        return Err(AppError::Vault("vault.enc magic mismatch".to_owned()));
    }
    let version = raw[4];
    if version != VAULT_VERSION {
        return Err(AppError::Vault(format!(
            "unsupported vault.enc version: {version}"
        )));
    }
    let mode = raw[5];
    let mut salt = [0u8; SALT_LEN];
    salt.copy_from_slice(&raw[6..6 + SALT_LEN]);
    let aad = &raw[0..AAD_LEN];
    let nonce_bytes = &raw[AAD_LEN..HEADER_LEN];
    let ciphertext = &raw[HEADER_LEN..];

    let (key, using_fallback_vault) = match mode {
        MODE_KEYRING => {
            if force_fallback {
                return Err(AppError::Vault(
                    "vault.enc uses OS keyring; cannot open in fallback-only mode".to_owned(),
                ));
            }
            let raw_key = provider.get_key()?.ok_or_else(|| {
                AppError::Vault("OS keyring master key missing for existing vault.enc".to_owned())
            })?;
            (SecretKey(raw_key), false)
        }
        MODE_ARGON2_FALLBACK => (derive_fallback_key(vault_path, &salt)?, true),
        other => {
            return Err(AppError::Vault(format!(
                "unsupported vault.enc mode: {other}"
            )));
        }
    };

    let cipher = Aes256Gcm::new_from_slice(key.as_bytes())
        .map_err(|e| AppError::Crypto(format!("aes-gcm init failed: {e}")))?;
    let nonce = Nonce::from_slice(nonce_bytes);
    let plaintext = cipher
        .decrypt(
            nonce,
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map_err(|_| AppError::Crypto("vault.enc decryption or auth tag failed".to_owned()))?;

    let entries: BTreeMap<String, String> = serde_json::from_slice(&plaintext)?;
    Ok(VaultState {
        key: Some(key),
        mode,
        salt,
        entries,
        using_fallback_vault,
        force_fallback,
    })
}

fn persist_vault(vault_path: &Path, state: &VaultState) -> Result<(), AppError> {
    let key = state
        .key
        .as_ref()
        .ok_or_else(|| AppError::Vault("master key not initialized".to_owned()))?;
    let plaintext = serde_json::to_vec(&state.entries)?;

    let mut header = [0u8; HEADER_LEN];
    header[0..4].copy_from_slice(VAULT_MAGIC);
    header[4] = VAULT_VERSION;
    header[5] = state.mode;
    header[6..6 + SALT_LEN].copy_from_slice(&state.salt);

    let mut nonce_bytes = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce_bytes);
    header[AAD_LEN..HEADER_LEN].copy_from_slice(&nonce_bytes);

    let cipher = Aes256Gcm::new_from_slice(key.as_bytes())
        .map_err(|e| AppError::Crypto(format!("aes-gcm init failed: {e}")))?;
    let ciphertext = cipher
        .encrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: &plaintext,
                aad: &header[0..AAD_LEN],
            },
        )
        .map_err(|e| AppError::Crypto(format!("aes-gcm encrypt failed: {e}")))?;

    let mut out = Vec::with_capacity(HEADER_LEN + ciphertext.len());
    out.extend_from_slice(&header);
    out.extend_from_slice(&ciphertext);

    write_bytes_atomically(vault_path, &out)
}

fn derive_fallback_key(vault_path: &Path, salt: &[u8; SALT_LEN]) -> Result<SecretKey, AppError> {
    tracing::warn!(
        vault = %vault_path.display(),
        "SECURITY WARNING: secret vault using headless Argon2 fallback key derivation without OS keyring protection; rely on strict 0600 file permissions and enable a system keyring if available"
    );
    #[cfg(unix)]
    enforce_vault_file_mode_0600(vault_path)?;

    let mut hasher = Sha256::new();
    hasher.update(b"nuvio-air-vault-fallback-v1\0");
    if let Some(mid) = read_machine_id() {
        hasher.update(mid.as_bytes());
    }
    hasher.update(b"\0");
    for var in ["USERNAME", "USER", "COMPUTERNAME", "HOSTNAME"] {
        if let Ok(v) = std::env::var(var) {
            hasher.update(v.as_bytes());
        }
        hasher.update(b"\0");
    }
    if let Some(parent) = vault_path.parent() {
        hasher.update(parent.to_string_lossy().as_bytes());
    }
    let ikm = hasher.finalize();

    let mut out = [0u8; 32];
    Argon2::default()
        .hash_password_into(&ikm, salt, &mut out)
        .map_err(|e| AppError::Crypto(format!("argon2id derivation failed: {e}")))?;
    Ok(SecretKey(out))
}

#[cfg(unix)]
fn enforce_vault_file_mode_0600(vault_path: &Path) -> Result<(), AppError> {
    use std::os::unix::fs::PermissionsExt;
    let meta = match fs::symlink_metadata(vault_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    if meta.file_type().is_symlink() {
        return Err(AppError::Vault("vault.enc must not be a symlink".to_owned()));
    }
    let mode = meta.permissions().mode() & 0o777;
    if mode != 0o600 {
        tracing::warn!(
            vault = %vault_path.display(),
            mode = format_args!("{mode:o}"),
            "vault.enc permissions too permissive; tightening to 0600"
        );
        fs::set_permissions(vault_path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn read_machine_id() -> Option<String> {
    for path in ["/etc/machine-id", "/var/lib/dbus/machine-id"] {
        if let Ok(content) = fs::read_to_string(path) {
            let trimmed = content.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        return read_windows_machine_guid();
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

#[cfg(target_os = "windows")]
fn read_windows_machine_guid() -> Option<String> {
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, REG_SZ, RegCloseKey, RegOpenKeyExW,
        RegQueryValueExW,
    };
    let subkey: Vec<u16> = "SOFTWARE\\Microsoft\\Cryptography\0".encode_utf16().collect();
    let value_name: Vec<u16> = "MachineGuid\0".encode_utf16().collect();
    let mut hkey: HKEY = std::ptr::null_mut();
    let rc = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            subkey.as_ptr(),
            0,
            KEY_READ | KEY_WOW64_64KEY,
            &mut hkey,
        )
    };
    if rc != 0 || hkey.is_null() {
        return None;
    }
    let mut value_type: u32 = 0;
    let mut buf = [0u8; 256];
    let mut buf_len: u32 = buf.len() as u32;
    let qrc = unsafe {
        RegQueryValueExW(
            hkey,
            value_name.as_ptr(),
            std::ptr::null_mut(),
            &mut value_type,
            buf.as_mut_ptr(),
            &mut buf_len,
        )
    };
    unsafe { RegCloseKey(hkey) };
    if qrc != 0 || value_type != REG_SZ || buf_len < 2 {
        return None;
    }
    let words: Vec<u16> = buf[..buf_len as usize]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&w| w != 0)
        .collect();
    String::from_utf16(&words).ok().filter(|s| !s.is_empty())
}

fn decode_master_key_hex(hex_str: &str) -> Result<[u8; 32], AppError> {
    let bytes = hex::decode(hex_str.trim())
        .map_err(|e| AppError::Vault(format!("invalid keyring master key hex: {e}")))?;
    let arr: [u8; 32] = bytes
        .try_into()
        .map_err(|_| AppError::Vault("keyring master key must be 32 bytes".to_owned()))?;
    Ok(arr)
}

pub(crate) fn write_bytes_atomically(path: &Path, bytes: &[u8]) -> Result<(), AppError> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let fname = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "vault.enc".to_owned());
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!("{fname}.part.{}.{seq}", std::process::id()));

    #[cfg(unix)]
    let mut file = {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp_path)?
    };
    #[cfg(not(unix))]
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)?;

    let write_res = (|| -> Result<(), AppError> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(AppError::Io(err));
    }
    Ok(())
}

#[cfg(test)]
pub(crate) struct MemoryKeyProvider {
    key: Mutex<Option<[u8; 32]>>,
}

#[cfg(test)]
impl MemoryKeyProvider {
    pub(crate) fn new() -> Self {
        Self {
            key: Mutex::new(None),
        }
    }

    pub(crate) fn has_key(&self) -> bool {
        self.key.lock().unwrap().is_some()
    }
}

#[cfg(test)]
impl MasterKeyProvider for MemoryKeyProvider {
    fn get_key(&self) -> Result<Option<[u8; 32]>, AppError> {
        Ok(*self.key.lock().unwrap())
    }
    fn set_key(&self, key: &[u8; 32]) -> Result<(), AppError> {
        *self.key.lock().unwrap() = Some(*key);
        Ok(())
    }
    fn delete_key(&self) -> Result<(), AppError> {
        *self.key.lock().unwrap() = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(label: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "nuvio_core_vault_{label}_{}_{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn keyring_vault_encrypts_with_fresh_nonce_and_masks_hints() {
        let tmp = TestDir::new("keyring");
        let path = tmp.0.join("vault.enc");
        let provider = Arc::new(MemoryKeyProvider::new());

        let vault = SecretVault::open_with_provider(path.clone(), provider.clone()).unwrap();
        assert!(!vault.using_fallback_vault());
        vault.set_secret("p1:provider:tmdb_api_key", "SUPER_SECRET_TMDB_9876").unwrap();
        let disk_first = fs::read(&path).unwrap();
        assert!(!disk_first.windows(12).any(|w| w == b"SUPER_SECRET"));
        assert!(provider.has_key());

        vault.set_secret("p1:pin", "1234").unwrap();
        let disk_second = fs::read(&path).unwrap();
        assert_ne!(&disk_first[AAD_LEN..HEADER_LEN], &disk_second[AAD_LEN..HEADER_LEN]);

        assert!(vault.has_secret("p1:provider:tmdb_api_key").unwrap());
        assert_eq!(
            vault.secret_hint("p1:provider:tmdb_api_key").unwrap().as_deref(),
            Some("••••9876")
        );
        assert_eq!(vault.secret_hint("p1:pin").unwrap().as_deref(), Some("••••"));

        let reopened = SecretVault::open_with_provider(path.clone(), provider.clone()).unwrap();
        assert_eq!(
            reopened.get_secret("p1:provider:tmdb_api_key").unwrap().as_deref(),
            Some("SUPER_SECRET_TMDB_9876")
        );

        // Tampering with AAD header byte must fail GCM authentication.
        let mut tampered = fs::read(&path).unwrap();
        tampered[5] ^= 0x01;
        fs::write(&path, &tampered).unwrap();
        assert!(SecretVault::open_with_provider(path.clone(), provider.clone()).is_err());

        // Wipe clears vault and master key cleanly.
        reopened.wipe_all().unwrap();
        assert!(!path.exists());
        assert!(!provider.has_key());
    }

    #[test]
    fn refuses_silent_fallback_downgrade_for_existing_keyring_vault() {
        let tmp = TestDir::new("no_downgrade");
        let path = tmp.0.join("vault.enc");
        let ok_provider = Arc::new(MemoryKeyProvider::new());
        let vault = SecretVault::open_with_provider(path.clone(), ok_provider).unwrap();
        vault.set_secret("k", "secret_val").unwrap();
        let original_bytes = fs::read(&path).unwrap();
        assert_eq!(vault_header_mode(&path), Some(MODE_KEYRING));

        // Transient keyring failure on reopen must fail explicitly without touching vault.enc.
        struct TransientFailProvider;
        impl MasterKeyProvider for TransientFailProvider {
            fn get_key(&self) -> Result<Option<[u8; 32]>, AppError> {
                Err(AppError::Platform("keyring temporarily locked".to_owned()))
            }
            fn set_key(&self, _key: &[u8; 32]) -> Result<(), AppError> {
                Err(AppError::Platform("keyring temporarily locked".to_owned()))
            }
            fn delete_key(&self) -> Result<(), AppError> {
                Err(AppError::Platform("keyring temporarily locked".to_owned()))
            }
        }
        assert!(SecretVault::open_with_provider(path.clone(), Arc::new(TransientFailProvider)).is_err());
        assert_eq!(fs::read(&path).unwrap(), original_bytes);

        // Even if vault opened before a keyring-mode file appeared, set_secret must refuse downgrade.
        let other = SecretVault::open_with_provider(tmp.0.join("other.enc"), Arc::new(TransientFailProvider)).unwrap();
        let race_vault = SecretVault {
            vault_path: path.clone(),
            provider: Arc::new(TransientFailProvider),
            state: Mutex::new(VaultState {
                key: None,
                mode: MODE_KEYRING,
                salt: [0u8; SALT_LEN],
                entries: BTreeMap::new(),
                using_fallback_vault: false,
                force_fallback: false,
            }),
        };
        drop(other);
        assert!(race_vault.set_secret("k2", "v2").is_err());
        assert_eq!(fs::read(&path).unwrap(), original_bytes);
    }

    #[test]
    fn fallback_argon2_vault_sets_flag_and_roundtrips() {
        let tmp = TestDir::new("fallback");
        let path = tmp.0.join("vault.enc");
        let vault = SecretVault::open_fallback_only(path.clone()).unwrap();
        vault.set_secret("p1:debrid:torbox_api_key", "tb_live_secret_abcd").unwrap();
        assert!(vault.using_fallback_vault());

        let disk = fs::read(&path).unwrap();
        assert!(!disk.windows(7).any(|w| w == b"tb_live"));

        let reopened = SecretVault::open_fallback_only(path).unwrap();
        assert!(reopened.using_fallback_vault());
        assert_eq!(
            reopened.get_secret("p1:debrid:torbox_api_key").unwrap().as_deref(),
            Some("tb_live_secret_abcd")
        );
    }

    #[cfg(unix)]
    #[test]
    fn write_bytes_atomically_sets_0600_mode_on_unix() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = TestDir::new("unix_mode");
        let path = tmp.0.join("vault.enc");
        write_bytes_atomically(&path, b"secret-ciphertext").unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "expected 0o600, got {mode:#o}");
    }
}
