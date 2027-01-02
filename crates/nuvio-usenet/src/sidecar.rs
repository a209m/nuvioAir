//! Go `nuvio-usenet` sidecar process host, lazy verified pack installer, and loopback HTTP IPC v1 client.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex as StdMutex, RwLock as StdRwLock};
use std::time::Duration;

use nuvio_core::{
    AppError, InstalledPack, LazyBinaryManager, PackDownloadSpec, PackProgress,
    ensure_rustls_ring_provider, read_bounded_text, redact_sensitive,
};
use rand::RngCore;
use rand::rngs::OsRng;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tracing::{debug, warn};

use crate::job_object::{
    KillOnCloseJob, attach_kill_on_close_tokio, configure_parent_death_signal,
};
use crate::models::{
    UsenetConfiguration, UsenetEngineUrls, UsenetFailureCode, UsenetFailureScope,
    UsenetMemoryProfile, UsenetPreparationError, UsenetStreamItem, UsenetSubtitle,
    is_valid_session_id,
};

pub const USENET_PACK_NAME: &str = "nuvio-usenet";
pub const SIDECAR_PROTOCOL_VERSION: u32 = 1;
pub const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
pub const IDLE_STOP_AFTER_SESSION: Duration = Duration::from_secs(30);
pub const IDLE_STOP_AFTER_PREWARM: Duration = Duration::from_secs(120);
pub const CONTROL_TIMEOUT: Duration = Duration::from_secs(150);
pub const DELETE_TIMEOUT: Duration = Duration::from_secs(2);
pub const DIAGNOSTICS_TIMEOUT: Duration = Duration::from_secs(5);
pub const STOP_GRACE_TIMEOUT: Duration = Duration::from_secs(2);
pub const MAX_CONTROL_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_READY_LINE_BYTES: usize = 64 * 1024;
pub const NZB_CACHE_DIR_NAME: &str = "usenet-nzb";

/// Thin wrapper over `nuvio_core::LazyBinaryManager` for verified `nuvio-usenet` binary installs.
#[derive(Debug, Clone)]
pub struct SidecarPackInstaller {
    manager: LazyBinaryManager,
}

impl SidecarPackInstaller {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            manager: LazyBinaryManager::new(data_dir),
        }
    }

    pub fn installed(
        &self,
        version: &str,
        filename: &str,
        expected_sha256_hex: Option<&str>,
    ) -> Result<Option<InstalledPack>, AppError> {
        self.manager
            .installed_binary(USENET_PACK_NAME, version, filename, expected_sha256_hex)
    }

    pub async fn ensure_installed<F>(
        &self,
        spec: &PackDownloadSpec,
        on_progress: F,
    ) -> Result<InstalledPack, AppError>
    where
        F: FnMut(PackProgress),
    {
        if spec.pack_name != USENET_PACK_NAME {
            return Err(AppError::InvalidArgument(format!(
                "expected pack_name '{USENET_PACK_NAME}', got '{}'",
                spec.pack_name
            )));
        }
        self.manager.ensure_installed(spec, on_progress).await
    }

    pub fn remove(&self) -> Result<(), AppError> {
        self.manager.remove_pack(USENET_PACK_NAME)
    }
}

/// Generates a CSPRNG 256-bit Bearer token formatted as 64 lowercase hex characters.
pub fn generate_bearer_token() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Bootstrap JSON delivered strictly over child `stdin` (never argv or environment variables).
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarBootstrap {
    pub token: String,
    pub listen: String,
    pub nzb_cache_dir: String,
    pub memory_mib: u32,
    #[serde(default)]
    pub certificates: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<String>,
}

impl fmt::Debug for SidecarBootstrap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SidecarBootstrap")
            .field("token", &"[REDACTED]")
            .field("listen", &self.listen)
            .field("nzb_cache_dir", &self.nzb_cache_dir)
            .field("memory_mib", &self.memory_mib)
            .field("certificates", &self.certificates.len())
            .field("providers", &self.providers.len())
            .finish()
    }
}

impl SidecarBootstrap {
    pub fn new(
        token: String,
        nzb_cache_dir: &Path,
        profile: UsenetMemoryProfile,
        providers: Vec<String>,
    ) -> Self {
        Self {
            token,
            listen: "127.0.0.1:0".to_owned(),
            nzb_cache_dir: nzb_cache_dir.to_string_lossy().into_owned(),
            memory_mib: profile.memory_mib(),
            certificates: Vec::new(),
            providers,
        }
    }
}

/// Readiness JSON line read from sidecar `stdout`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarReadyRecord {
    #[serde(default = "default_protocol_version")]
    pub protocol: u32,
    pub port: u16,
    #[serde(default)]
    pub version: Option<String>,
}

const fn default_protocol_version() -> u32 {
    SIDECAR_PROTOCOL_VERSION
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionEngineConfig {
    pub profile: String,
    pub read_ahead: u32,
    pub max_connections: u32,
    pub fast_mkv_startup: bool,
    pub fast_nzb_fetch: bool,
    pub cache_nzb: bool,
    pub allow_private_network: bool,
    pub hole_filling: bool,
    pub max_missing_articles: u32,
    pub max_consecutive_missing: u32,
}

impl From<&UsenetConfiguration> for SessionEngineConfig {
    fn from(cfg: &UsenetConfiguration) -> Self {
        Self {
            profile: cfg.profile.as_str().to_owned(),
            read_ahead: cfg.read_ahead,
            max_connections: cfg.max_connections,
            fast_mkv_startup: cfg.fast_mkv_startup,
            fast_nzb_fetch: cfg.fast_nzb_fetch,
            cache_nzb: cfg.cache_nzb,
            allow_private_network: cfg.allow_private_network,
            hole_filling: cfg.hole_filling,
            max_missing_articles: cfg.max_missing_articles,
            max_consecutive_missing: cfg.max_consecutive_missing,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenSessionRequest {
    pub keep_session_id: String,
    pub cache_scope: String,
    pub legacy_cache_scope: String,
    pub nzb_url: String,
    pub servers: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_idx: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_must_include: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode: Option<i32>,
    pub headers: BTreeMap<String, String>,
    pub config: SessionEngineConfig,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SessionSubtitleDto {
    pub id: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default = "default_und")]
    pub lang: String,
}

fn default_und() -> String {
    "und".to_owned()
}

#[derive(Debug, Clone, Deserialize)]
pub struct OpenSessionResponse {
    pub id: String,
    pub path: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub size: i64,
    #[serde(default)]
    pub subtitles: Vec<SessionSubtitleDto>,
    #[serde(default)]
    pub startup: serde_json::Value,
    #[serde(skip)]
    pub providers_header: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ControlAnswer {
    pub body: String,
    pub providers_header: Option<String>,
}

/// Builds `http-header-fields` entries for `libmpv` playback (Bearer header only, never `?token=`).
pub fn playback_headers(bearer_token: &str) -> Vec<(String, String)> {
    vec![(
        "Authorization".to_owned(),
        format!("Bearer {bearer_token}"),
    )]
}

/// Scrubs bearer token, provider credentials, and generic sensitive fields from sidecar log lines.
pub fn redact_sidecar_line(line: &str, token: &str, secrets: &[String]) -> String {
    let mut cleaned = line.to_owned();
    if !token.is_empty() {
        cleaned = cleaned.replace(token, "[REDACTED_TOKEN]");
    }
    for secret in secrets {
        if !secret.is_empty() {
            cleaned = cleaned.replace(secret, "[REDACTED]");
        }
    }
    redact_sensitive(&cleaned)
}

fn append_unique_secrets(target: &Arc<StdRwLock<Vec<String>>>, secrets: Vec<String>) {
    let mut guard = target.write().unwrap_or_else(|e| e.into_inner());
    for secret in secrets {
        if !secret.is_empty() && !guard.contains(&secret) {
            guard.push(secret);
        }
    }
}

async fn read_bounded_ready_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<String, UsenetPreparationError> {
    let mut buf = Vec::new();
    let n = (&mut *reader)
        .take(max_bytes as u64)
        .read_until(b'\n', &mut buf)
        .await
        .map_err(|_| {
            UsenetPreparationError::engine("Usenet engine exited or timed out before startup.")
        })?;
    if n == 0 {
        return Err(UsenetPreparationError::engine(
            "Usenet engine exited or timed out before startup.",
        ));
    }
    if n == max_bytes && !buf.ends_with(b"\n") {
        return Err(UsenetPreparationError::engine(
            "Usenet engine sent oversized readiness record.",
        ));
    }
    String::from_utf8(buf).map_err(|_| {
        UsenetPreparationError::engine("Usenet engine sent invalid readiness record.")
    })
}

async fn read_bounded_log_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> std::io::Result<Option<String>> {
    let mut buf = Vec::new();
    let n = (&mut *reader)
        .take(max_bytes as u64)
        .read_until(b'\n', &mut buf)
        .await?;
    if n == 0 {
        return Ok(None);
    }
    if n == max_bytes && !buf.ends_with(b"\n") {
        loop {
            buf.clear();
            let extra = (&mut *reader)
                .take(max_bytes as u64)
                .read_until(b'\n', &mut buf)
                .await?;
            if extra == 0 || buf.ends_with(b"\n") {
                break;
            }
        }
        return Ok(Some("[stderr line exceeded limit; dropped]".to_owned()));
    }
    if buf.ends_with(b"\n") {
        buf.pop();
    }
    if buf.ends_with(b"\r") {
        buf.pop();
    }
    Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
}

/// Authenticated loopback HTTP client (`127.0.0.1:<port>`, `.no_proxy()`, Bearer header only).
#[derive(Clone)]
pub struct SidecarHttpClient {
    http: reqwest::Client,
    endpoint: String,
    token: String,
}

impl fmt::Debug for SidecarHttpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SidecarHttpClient")
            .field("endpoint", &self.endpoint)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

impl SidecarHttpClient {
    pub fn new(port: u16, token: impl Into<String>) -> Result<Self, UsenetPreparationError> {
        ensure_rustls_ring_provider();
        let http = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(10))
            .timeout(CONTROL_TIMEOUT)
            .build()
            .map_err(|e| UsenetPreparationError::engine(format!("HTTP client init failed: {e}")))?;
        Ok(Self {
            http,
            endpoint: format!("http://127.0.0.1:{port}"),
            token: token.into(),
        })
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub fn playback_headers(&self) -> Vec<(String, String)> {
        playback_headers(&self.token)
    }

    pub async fn health(&self) -> Result<serde_json::Value, UsenetPreparationError> {
        let resp = self
            .http
            .get(format!("{}/health", self.endpoint))
            .header(AUTHORIZATION, format!("Bearer {}", self.token))
            .timeout(DIAGNOSTICS_TIMEOUT)
            .send()
            .await
            .map_err(|_| UsenetPreparationError::engine("Could not reach the Usenet engine."))?;
        let answer = parse_control_response(resp).await?;
        serde_json::from_str(&answer.body)
            .map_err(|_| UsenetPreparationError::engine("Invalid health response from Usenet engine."))
    }

    pub async fn open_session(
        &self,
        request: &OpenSessionRequest,
    ) -> Result<OpenSessionResponse, UsenetPreparationError> {
        let payload = serde_json::to_string(request)
            .map_err(|_| UsenetPreparationError::engine("Failed to serialize session request."))?;
        let resp = self
            .http
            .post(format!("{}/sessions", self.endpoint))
            .header(AUTHORIZATION, format!("Bearer {}", self.token))
            .header(CONTENT_TYPE, "application/json")
            .body(payload)
            .send()
            .await
            .map_err(|_| UsenetPreparationError::engine("Could not reach the Usenet engine."))?;
        let answer = parse_control_response(resp).await?;
        let mut parsed: OpenSessionResponse = serde_json::from_str(&answer.body).map_err(|_| {
            UsenetPreparationError::engine("Invalid session response from Usenet engine.")
        })?;
        let expected_prefix = format!("/stream/{}/", parsed.id);
        let rel_path = parsed.path.strip_prefix(&expected_prefix);
        let has_unsafe_segment = rel_path.is_none_or(|rel| {
            rel.split('/').any(|seg| {
                let lower = seg.to_ascii_lowercase();
                seg.is_empty()
                    || seg == "."
                    || seg == ".."
                    || seg.contains('\\')
                    || lower.contains("%2e")
            })
        });
        if !is_valid_session_id(&parsed.id) || has_unsafe_segment {
            return Err(UsenetPreparationError::engine(
                "Usenet engine returned invalid session identity.",
            ));
        }
        parsed.providers_header = answer.providers_header;
        Ok(parsed)
    }

    pub async fn delete_session(
        &self,
        session_id: &str,
    ) -> Result<ControlAnswer, UsenetPreparationError> {
        if !is_valid_session_id(session_id) {
            return Err(UsenetPreparationError::engine(
                "Invalid Usenet session identifier.",
            ));
        }
        let resp = self
            .http
            .delete(format!("{}/sessions/{session_id}", self.endpoint))
            .header(AUTHORIZATION, format!("Bearer {}", self.token))
            .timeout(DELETE_TIMEOUT)
            .send()
            .await
            .map_err(|_| UsenetPreparationError::engine("Could not reach the Usenet engine."))?;
        parse_control_response(resp).await
    }

    pub async fn session_diagnostics(
        &self,
        session_id: &str,
    ) -> Result<serde_json::Value, UsenetPreparationError> {
        if !is_valid_session_id(session_id) {
            return Err(UsenetPreparationError::engine(
                "Invalid Usenet session identifier.",
            ));
        }
        let resp = self
            .http
            .get(format!("{}/sessions/{session_id}/diagnostics", self.endpoint))
            .header(AUTHORIZATION, format!("Bearer {}", self.token))
            .timeout(DIAGNOSTICS_TIMEOUT)
            .send()
            .await
            .map_err(|_| UsenetPreparationError::engine("Could not reach the Usenet engine."))?;
        let answer = parse_control_response(resp).await?;
        serde_json::from_str(&answer.body).map_err(|_| {
            UsenetPreparationError::engine("Invalid diagnostics response from Usenet engine.")
        })
    }

    pub fn resolve_stream_item(
        &self,
        original: &UsenetStreamItem,
        resp: &OpenSessionResponse,
    ) -> Result<UsenetStreamItem, UsenetPreparationError> {
        if !is_valid_session_id(&resp.id) {
            return Err(UsenetPreparationError::engine(
                "Usenet engine returned invalid session identity.",
            ));
        }
        let stream_url = UsenetEngineUrls::stream_url(&self.endpoint, &resp.id, &resp.path)?;
        let mut subs = original.external_subtitles.clone();
        for sub in &resp.subtitles {
            if sub.id.parse::<u32>().is_err() {
                return Err(UsenetPreparationError::engine(
                    "Usenet engine returned invalid subtitle id.",
                ));
            }
            subs.push(UsenetSubtitle {
                url: UsenetEngineUrls::subtitle_url(
                    &self.endpoint,
                    &resp.id,
                    &sub.id,
                    &sub.filename,
                )?,
                language: sub.lang.clone(),
                name: (!sub.filename.trim().is_empty()).then(|| sub.filename.clone()),
            });
        }
        let mut resolved = original.clone();
        resolved.url = Some(stream_url);
        resolved.nzb_servers.clear();
        resolved.external_url = None;
        resolved.external_subtitles = subs;
        resolved.request_headers = self.playback_headers();
        resolved.filename = Some(resp.filename.clone());
        resolved.video_size = Some(resp.size);
        Ok(resolved)
    }
}

async fn parse_control_response(
    response: reqwest::Response,
) -> Result<ControlAnswer, UsenetPreparationError> {
    let status = response.status();
    let failure_hdr = response
        .headers()
        .get("x-usenet-failure")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let providers_hdr = response
        .headers()
        .get("x-usenet-providers")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let body = read_bounded_text(response, MAX_CONTROL_RESPONSE_BYTES)
        .await
        .map_err(|_| UsenetPreparationError::engine("The Usenet engine stopped answering."))?;
    if status.is_success() {
        return Ok(ControlAnswer {
            body,
            providers_header: providers_hdr,
        });
    }
    Err(UsenetPreparationError::from_response(
        status.as_u16(),
        &body,
        failure_hdr.as_deref(),
        providers_hdr.as_deref(),
    ))
}

#[derive(Debug, Clone)]
pub struct SidecarProcessConfig {
    pub binary_path: PathBuf,
    pub args: Vec<String>,
    pub nzb_cache_dir: PathBuf,
    pub startup_timeout: Duration,
}

impl SidecarProcessConfig {
    pub fn new(binary_path: PathBuf, nzb_cache_dir: PathBuf) -> Self {
        Self {
            binary_path,
            args: Vec::new(),
            nzb_cache_dir,
            startup_timeout: STARTUP_TIMEOUT,
        }
    }
}

/// Live sidecar process handle retaining the open `stdin` pipe tether and Win32 Job Object.
pub struct RunningSidecar {
    child: Child,
    /// Kept open for the lifetime of the child so parent crash/exit sends EOF immediately.
    stdin: Option<ChildStdin>,
    _job: Option<KillOnCloseJob>,
    stderr_task: Option<JoinHandle<()>>,
    stdout_task: Option<JoinHandle<()>>,
    redact_secrets: Arc<StdRwLock<Vec<String>>>,
    pub ready: SidecarReadyRecord,
    pub token: String,
    pub client: SidecarHttpClient,
    pub profile: UsenetMemoryProfile,
}

impl fmt::Debug for RunningSidecar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunningSidecar")
            .field("ready", &self.ready)
            .field("token", &"[REDACTED]")
            .field("client", &self.client)
            .field("profile", &self.profile)
            .finish()
    }
}

impl RunningSidecar {
    pub async fn spawn(
        proc_cfg: &SidecarProcessConfig,
        profile: UsenetMemoryProfile,
        providers: Vec<String>,
        redact_secrets: Vec<String>,
    ) -> Result<Self, UsenetPreparationError> {
        let token = generate_bearer_token();
        let mut cmd = Command::new(&proc_cfg.binary_path);
        // Keep `stdin` piped and owned by `RunningSidecar` for the full child lifetime so both
        // Linux and macOS receive EOF immediately if the parent exits or crashes (avoiding
        // Linux `PR_SET_PDEATHSIG` firing prematurely when a Tokio worker thread exits).
        cmd.args(&proc_cfg.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(target_os = "windows")]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        configure_parent_death_signal(&mut cmd);
        let mut child = cmd
            .spawn()
            .map_err(|_| UsenetPreparationError::engine("The Usenet engine could not start."))?;

        let job = match attach_kill_on_close_tokio(&child) {
            Ok(j) => Some(j),
            Err(err) => {
                warn!("failed to assign Usenet sidecar to Job Object: {err}");
                None
            }
        };

        let stderr = child.stderr.take();
        let token_for_stderr = token.clone();
        let shared_secrets = Arc::new(StdRwLock::new(Vec::new()));
        append_unique_secrets(&shared_secrets, redact_secrets);
        let secrets_for_stderr = Arc::clone(&shared_secrets);
        let mut stderr_task = stderr.map(|err_pipe| {
            tokio::spawn(async move {
                let mut reader = BufReader::new(err_pipe);
                while let Ok(Some(line)) =
                    read_bounded_log_line(&mut reader, MAX_READY_LINE_BYTES).await
                {
                    let safe = {
                        let secrets = secrets_for_stderr
                            .read()
                            .unwrap_or_else(|e| e.into_inner());
                        redact_sidecar_line(&line, &token_for_stderr, &secrets)
                    };
                    debug!(target: "nuvio_usenet::sidecar", "{safe}");
                }
            })
        });

        let Some(mut stdin) = child.stdin.take() else {
            cleanup_failed_spawn(&mut child, None, stderr_task.take()).await;
            return Err(UsenetPreparationError::engine("Usenet sidecar stdin unavailable."));
        };
        let bootstrap = SidecarBootstrap::new(
            token.clone(),
            &proc_cfg.nzb_cache_dir,
            profile,
            providers,
        );
        let bootstrap_json = match serde_json::to_string(&bootstrap) {
            Ok(j) => j,
            Err(_) => {
                cleanup_failed_spawn(&mut child, Some(stdin), stderr_task.take()).await;
                return Err(UsenetPreparationError::engine(
                    "Failed to serialize bootstrap JSON.",
                ));
            }
        };
        let bootstrap_line = format!("{bootstrap_json}\n");
        if stdin.write_all(bootstrap_line.as_bytes()).await.is_err() {
            cleanup_failed_spawn(&mut child, Some(stdin), stderr_task.take()).await;
            return Err(UsenetPreparationError::engine(
                "Failed to send bootstrap payload to Usenet engine.",
            ));
        }
        if stdin.flush().await.is_err() {
            cleanup_failed_spawn(&mut child, Some(stdin), stderr_task.take()).await;
            return Err(UsenetPreparationError::engine(
                "Failed to flush bootstrap payload to Usenet engine.",
            ));
        }

        let Some(stdout) = child.stdout.take() else {
            cleanup_failed_spawn(&mut child, Some(stdin), stderr_task.take()).await;
            return Err(UsenetPreparationError::engine("Usenet sidecar stdout unavailable."));
        };
        let mut reader = BufReader::new(stdout);
        let read_res = tokio::time::timeout(
            proc_cfg.startup_timeout,
            read_bounded_ready_line(&mut reader, MAX_READY_LINE_BYTES),
        )
        .await;

        let ready_line = match read_res {
            Ok(Ok(line)) => line,
            Ok(Err(err)) => {
                cleanup_failed_spawn(&mut child, Some(stdin), stderr_task.take()).await;
                return Err(err);
            }
            Err(_) => {
                cleanup_failed_spawn(&mut child, Some(stdin), stderr_task.take()).await;
                return Err(UsenetPreparationError::engine(
                    "Usenet engine exited or timed out before startup.",
                ));
            }
        };
        let ready: SidecarReadyRecord = match serde_json::from_str(ready_line.trim()) {
            Ok(r) => r,
            Err(_) => {
                cleanup_failed_spawn(&mut child, Some(stdin), stderr_task.take()).await;
                return Err(UsenetPreparationError::engine(
                    "Usenet engine sent invalid readiness record.",
                ));
            }
        };
        if ready.protocol != SIDECAR_PROTOCOL_VERSION || ready.port == 0 {
            cleanup_failed_spawn(&mut child, Some(stdin), stderr_task.take()).await;
            return Err(UsenetPreparationError::engine(
                "Usenet engine reported unsupported protocol or port.",
            ));
        }

        // Keep draining stdout post-ready so the child never blocks on a full stdout pipe.
        let stdout_task = Some(tokio::spawn(async move {
            let mut sink = Vec::new();
            while let Ok(n) = (&mut reader)
                .take(MAX_READY_LINE_BYTES as u64)
                .read_until(b'\n', &mut sink)
                .await
            {
                if n == 0 {
                    break;
                }
                sink.clear();
            }
        }));

        let client = SidecarHttpClient::new(ready.port, token.clone())?;
        Ok(Self {
            child,
            stdin: Some(stdin),
            _job: job,
            stderr_task,
            stdout_task,
            redact_secrets: shared_secrets,
            ready,
            token,
            client,
            profile,
        })
    }

    pub fn extend_redact_secrets(&self, secrets: Vec<String>) {
        append_unique_secrets(&self.redact_secrets, secrets);
    }

    pub fn pid(&self) -> Option<u32> {
        self.child.id()
    }

    pub fn is_running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Closes stdin to signal graceful shutdown, waits up to `STOP_GRACE_TIMEOUT`, then force-kills.
    pub async fn stop(mut self) {
        drop(self.stdin.take());
        let exited = tokio::time::timeout(STOP_GRACE_TIMEOUT, self.child.wait()).await;
        if !matches!(exited, Ok(Ok(_))) {
            let _ = self.child.kill().await;
            let _ = self.child.wait().await;
        }
        if let Some(t) = self.stderr_task.take() {
            let mut task = t;
            if tokio::time::timeout(Duration::from_millis(500), &mut task)
                .await
                .is_err()
            {
                task.abort();
                let _ = task.await;
            }
        }
        if let Some(t) = self.stdout_task.take() {
            t.abort();
            let _ = t.await;
        }
        drop(self._job.take());
    }
}

async fn cleanup_failed_spawn(
    child: &mut Child,
    stdin: Option<ChildStdin>,
    stderr_task: Option<JoinHandle<()>>,
) {
    drop(stdin);
    let _ = child.kill().await;
    let _ = child.wait().await;
    if let Some(t) = stderr_task {
        t.abort();
        let _ = t.await;
    }
}

struct SidecarState {
    running: Option<RunningSidecar>,
    generation: u64,
    pending_leases: usize,
    session_id: Option<String>,
    playback_url: Option<String>,
    idle_reaper: Option<JoinHandle<()>>,
    retired_sessions: Vec<String>,
    last_failure_code: Option<UsenetFailureCode>,
}

struct PendingLeaseGuard {
    state: Arc<Mutex<SidecarState>>,
    active: bool,
}

impl PendingLeaseGuard {
    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for PendingLeaseGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        if let Ok(mut guard) = self.state.try_lock() {
            guard.pending_leases = guard.pending_leases.saturating_sub(1);
        } else {
            let state = Arc::clone(&self.state);
            tokio::spawn(async move {
                let mut guard = state.lock().await;
                guard.pending_leases = guard.pending_leases.saturating_sub(1);
            });
        }
    }
}

/// High-level Usenet sidecar lifecycle owner with idle auto-terminate reaper (`30s` / `120s`).
pub struct UsenetSidecar {
    proc_cfg: StdMutex<SidecarProcessConfig>,
    settings: Arc<dyn Fn() -> UsenetConfiguration + Send + Sync>,
    idle_after_session: Duration,
    idle_after_prewarm: Duration,
    urls: Arc<UsenetEngineUrls>,
    state: Arc<Mutex<SidecarState>>,
}

impl UsenetSidecar {
    pub fn new(
        proc_cfg: SidecarProcessConfig,
        settings: Arc<dyn Fn() -> UsenetConfiguration + Send + Sync>,
    ) -> Self {
        Self::with_idle_timeouts(
            proc_cfg,
            settings,
            IDLE_STOP_AFTER_SESSION,
            IDLE_STOP_AFTER_PREWARM,
        )
    }

    pub fn with_idle_timeouts(
        proc_cfg: SidecarProcessConfig,
        settings: Arc<dyn Fn() -> UsenetConfiguration + Send + Sync>,
        idle_after_session: Duration,
        idle_after_prewarm: Duration,
    ) -> Self {
        Self {
            proc_cfg: StdMutex::new(proc_cfg),
            settings,
            idle_after_session,
            idle_after_prewarm,
            urls: Arc::new(UsenetEngineUrls::new()),
            state: Arc::new(Mutex::new(SidecarState {
                running: None,
                generation: 0,
                pending_leases: 0,
                session_id: None,
                playback_url: None,
                idle_reaper: None,
                retired_sessions: Vec::new(),
                last_failure_code: None,
            })),
        }
    }

    /// Updates the sidecar binary path for the next spawn without restarting an active session.
    pub async fn set_binary_path(&self, path: PathBuf) {
        let mut cfg = self.proc_cfg.lock().unwrap_or_else(|e| e.into_inner());
        cfg.binary_path = path;
    }

    pub fn urls(&self) -> Arc<UsenetEngineUrls> {
        Arc::clone(&self.urls)
    }

    pub async fn is_running(&self) -> bool {
        let mut guard = self.state.lock().await;
        match guard.running.as_mut() {
            Some(r) => r.is_running(),
            None => false,
        }
    }

    pub async fn current_port(&self) -> Option<u16> {
        let guard = self.state.lock().await;
        guard.running.as_ref().map(|r| r.ready.port)
    }

    /// Returns the active loopback playback URL and sidecar bearer headers, if a session is live.
    pub async fn active_playback_context(&self) -> Option<(String, Vec<(String, String)>)> {
        let guard = self.state.lock().await;
        let url = guard.playback_url.clone()?;
        let headers = guard.running.as_ref()?.client.playback_headers();
        Some((url, headers))
    }

    /// Starts the sidecar (if not already running) and arms the `120s` prewarm idle reaper.
    pub async fn prewarm_for_sources(
        &self,
        providers: Vec<String>,
        redact_secrets: Vec<String>,
    ) -> Result<(), UsenetPreparationError> {
        let cfg = (self.settings)().sanitized();
        let mut guard = self.state.lock().await;
        if guard.session_id.is_some() || guard.pending_leases > 0 {
            if let Some(running) = guard.running.as_ref() {
                running.extend_redact_secrets(redact_secrets);
            }
            return Ok(());
        }
        self.ensure_started_locked(&mut guard, cfg.profile, providers, redact_secrets)
            .await?;
        if !cfg.prewarm_on_launch && guard.session_id.is_none() && guard.pending_leases == 0 {
            self.schedule_idle_reaper_locked(&mut guard, self.idle_after_prewarm);
        }
        Ok(())
    }

    pub async fn open_session(
        &self,
        stream: &UsenetStreamItem,
        season: Option<i32>,
        episode: Option<i32>,
        profile_index: i64,
        redact_secrets: Vec<String>,
    ) -> Result<UsenetStreamItem, UsenetPreparationError> {
        let cfg = (self.settings)().sanitized();
        let (client, generation, previous_id) = {
            let mut guard = self.state.lock().await;
            if let Some(reaper) = guard.idle_reaper.take() {
                reaper.abort();
            }
            self.ensure_started_locked(
                &mut guard,
                cfg.profile,
                stream.nzb_servers.clone(),
                redact_secrets,
            )
            .await?;
            guard.pending_leases += 1;
            let client = guard
                .running
                .as_ref()
                .expect("started above")
                .client
                .clone();
            (client, guard.generation, guard.session_id.clone())
        };
        let mut lease = PendingLeaseGuard {
            state: Arc::clone(&self.state),
            active: true,
        };

        let mut headers = BTreeMap::new();
        for (k, v) in &stream.request_headers {
            headers.insert(k.clone(), v.clone());
        }
        if !headers.keys().any(|k| k.eq_ignore_ascii_case("user-agent")) {
            headers.insert("User-Agent".to_owned(), cfg.download_agent());
        }
        let req = OpenSessionRequest {
            keep_session_id: previous_id.clone().unwrap_or_default(),
            cache_scope: "unscoped".to_owned(),
            legacy_cache_scope: profile_index.to_string(),
            nzb_url: stream.nzb_url.clone().unwrap_or_default(),
            servers: stream.nzb_servers.clone(),
            file_idx: stream.file_idx,
            file_must_include: stream.file_must_include.clone(),
            season,
            episode,
            headers,
            config: SessionEngineConfig::from(&cfg),
        };

        // Perform the potentially 150s HTTP request WITHOUT holding `self.state`.
        let open_result = client.open_session(&req).await;

        let (outcome, to_stop, orphan_session) = {
            let mut guard = self.state.lock().await;
            lease.disarm();
            guard.pending_leases = guard.pending_leases.saturating_sub(1);
            match open_result {
                Ok(resp) => {
                    if guard.generation != generation || guard.running.is_none() {
                        (
                            Err(UsenetPreparationError::engine(
                                "Usenet engine restarted while opening session.",
                            )),
                            None,
                            Some(resp.id),
                        )
                    } else {
                        match client.resolve_stream_item(stream, &resp) {
                            Ok(resolved) => {
                                guard.retired_sessions.clear();
                                guard.session_id = Some(resp.id);
                                guard.playback_url = resolved.url.clone();
                                guard.last_failure_code = None;
                                if let Some(prev) = previous_id {
                                    guard.retired_sessions.push(prev);
                                }
                                (Ok(resolved), None, None)
                            }
                            Err(err) => {
                                guard.last_failure_code = err.failure;
                                (Err(err), None, Some(resp.id))
                            }
                        }
                    }
                }
                Err(err) => {
                    guard.last_failure_code = err.failure;
                    let stop_running = if guard.generation == generation
                        && previous_id.is_none()
                        && guard.session_id.is_none()
                        && guard.pending_leases == 0
                    {
                        guard.generation = guard.generation.wrapping_add(1);
                        guard.running.take()
                    } else {
                        None
                    };
                    (Err(err), stop_running, None)
                }
            }
        };

        if let Some(orphan_id) = orphan_session {
            let _ = client.delete_session(&orphan_id).await;
        }
        if let Some(running) = to_stop {
            running.stop().await;
        }
        outcome
    }

    pub async fn diagnostics(&self) -> Option<serde_json::Value> {
        let (client, id) = {
            let guard = self.state.lock().await;
            let client = guard.running.as_ref()?.client.clone();
            let id = guard.session_id.clone()?;
            (client, id)
        };
        client.session_diagnostics(&id).await.ok()
    }

    /// Releases the active session matching `url` and schedules the `30s` idle auto-terminate reaper.
    pub async fn release_session(&self, url: &str) {
        let (session_id, client, generation) = {
            let mut guard = self.state.lock().await;
            if guard.playback_url.as_deref() != Some(url) {
                return;
            }
            let session_id = guard.session_id.take();
            guard.playback_url = None;
            let client = guard.running.as_ref().map(|r| r.client.clone());
            (session_id, client, guard.generation)
        };

        let delete_failed = if let (Some(id), Some(c)) = (session_id, client) {
            c.delete_session(&id).await.is_err()
        } else {
            false
        };

        let to_stop = {
            let mut guard = self.state.lock().await;
            if delete_failed {
                if guard.generation == generation
                    && guard.pending_leases == 0
                    && guard.session_id.is_none()
                {
                    guard.generation = guard.generation.wrapping_add(1);
                    guard.running.take()
                } else {
                    None
                }
            } else {
                let cfg = (self.settings)().sanitized();
                if !cfg.prewarm_on_launch
                    && guard.pending_leases == 0
                    && guard.session_id.is_none()
                {
                    self.schedule_idle_reaper_locked(&mut guard, self.idle_after_session);
                }
                None
            }
        };
        if let Some(running) = to_stop {
            running.stop().await;
        }
    }

    pub async fn stop(&self) {
        let running = {
            let mut guard = self.state.lock().await;
            if let Some(reaper) = guard.idle_reaper.take() {
                reaper.abort();
            }
            guard.generation = guard.generation.wrapping_add(1);
            guard.session_id = None;
            guard.playback_url = None;
            guard.retired_sessions.clear();
            guard.running.take()
        };
        if let Some(r) = running {
            r.stop().await;
        }
    }

    pub async fn last_failure_code(&self) -> Option<UsenetFailureCode> {
        self.state.lock().await.last_failure_code
    }

    async fn ensure_started_locked(
        &self,
        guard: &mut SidecarState,
        profile: UsenetMemoryProfile,
        providers: Vec<String>,
        redact_secrets: Vec<String>,
    ) -> Result<(), UsenetPreparationError> {
        if let Some(running) = guard.running.as_mut()
            && running.is_running()
            && (running.profile == profile || guard.session_id.is_some() || guard.pending_leases > 0)
        {
            running.extend_redact_secrets(redact_secrets);
            return Ok(());
        }
        if let Some(old) = guard.running.take() {
            old.stop().await;
        }
        let proc_cfg = self.proc_cfg.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let started =
            RunningSidecar::spawn(&proc_cfg, profile, providers, redact_secrets).await?;
        self.urls.remember(started.ready.port);
        guard.generation = guard.generation.wrapping_add(1);
        guard.running = Some(started);
        Ok(())
    }

    fn schedule_idle_reaper_locked(&self, guard: &mut SidecarState, delay: Duration) {
        if let Some(prev) = guard.idle_reaper.take() {
            prev.abort();
        }
        let expected_gen = guard.generation;
        let state = Arc::clone(&self.state);
        guard.idle_reaper = Some(tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let to_stop = {
                let mut g = state.lock().await;
                if g.generation == expected_gen
                    && g.pending_leases == 0
                    && g.session_id.is_none()
                {
                    g.idle_reaper = None;
                    g.generation = g.generation.wrapping_add(1);
                    g.running.take()
                } else {
                    if g.generation == expected_gen {
                        g.idle_reaper = None;
                    }
                    None
                }
            };
            if let Some(running) = to_stop {
                running.stop().await;
            }
        }));
    }
}

pub fn check_failure_scope(code: UsenetFailureCode) -> UsenetFailureScope {
    code.scope()
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use tokio::io::BufReader;

    use super::{
        MAX_READY_LINE_BYTES, SidecarHttpClient, append_unique_secrets, read_bounded_log_line,
        read_bounded_ready_line, redact_sidecar_line,
    };
    use std::sync::{Arc, RwLock};

    #[test]
    fn dynamic_redact_secrets_updates_shared_list() {
        let shared = Arc::new(RwLock::new(Vec::new()));
        append_unique_secrets(&shared, vec!["first-secret".to_owned(), String::new()]);
        append_unique_secrets(
            &shared,
            vec!["second-secret".to_owned(), "first-secret".to_owned()],
        );
        let guard = shared.read().unwrap();
        assert_eq!(guard.len(), 2);
        let line = redact_sidecar_line("err first-secret second-secret tok", "tok", &guard);
        assert!(!line.contains("first-secret"));
        assert!(!line.contains("second-secret"));
        assert!(!line.contains("tok"));
        assert!(line.contains("[REDACTED]"));
        assert!(line.contains("[REDACTED_TOKEN]"));
    }

    #[tokio::test]
    async fn invalid_session_id_is_rejected_before_http_call() {
        let client = SidecarHttpClient::new(1, "secret-token").unwrap();
        for bad in ["../health", "abc?x=1", "short", "ZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZ"] {
            assert!(client.delete_session(bad).await.is_err(), "delete allowed {bad}");
            assert!(
                client.session_diagnostics(bad).await.is_err(),
                "diagnostics allowed {bad}"
            );
        }
    }

    #[tokio::test]
    async fn read_bounded_ready_line_rejects_oversized_line() {
        let oversized = vec![b'a'; MAX_READY_LINE_BYTES + 16];
        let mut reader = BufReader::new(Cursor::new(oversized));
        let err = read_bounded_ready_line(&mut reader, MAX_READY_LINE_BYTES)
            .await
            .unwrap_err();
        assert!(err.message.contains("oversized"), "unexpected err: {}", err.message);

        // Exact boundary with newline succeeds.
        let mut exact = vec![b' '; MAX_READY_LINE_BYTES - 1];
        exact.push(b'\n');
        let mut ok_reader = BufReader::new(Cursor::new(exact));
        let line = read_bounded_ready_line(&mut ok_reader, MAX_READY_LINE_BYTES)
            .await
            .unwrap();
        assert_eq!(line.len(), MAX_READY_LINE_BYTES);

        // Oversized stderr line drains remainder cleanly and keeps following line intact.
        let mut mixed = vec![b'x'; MAX_READY_LINE_BYTES + 5];
        mixed.extend_from_slice(b"\nnext-line\n");
        let mut log_reader = BufReader::new(Cursor::new(mixed));
        assert_eq!(
            read_bounded_log_line(&mut log_reader, MAX_READY_LINE_BYTES)
                .await
                .unwrap()
                .as_deref(),
            Some("[stderr line exceeded limit; dropped]")
        );
        assert_eq!(
            read_bounded_log_line(&mut log_reader, MAX_READY_LINE_BYTES)
                .await
                .unwrap()
                .as_deref(),
            Some("next-line")
        );
    }
}
