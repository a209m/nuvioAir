use std::collections::BTreeMap;
use std::ffi::CString;
use std::mem::MaybeUninit;
use std::num::NonZeroUsize;
use std::slice;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lru::LruCache;
use nuvio_core::{AppError, RamTier, detect_total_ram_bytes, redact_sensitive};
use rquickjs::function::{Async, Func, Rest};
use rquickjs::{AsyncContext, AsyncRuntime, Ctx, Object, Value, async_with, qjs};
use serde_json::{Value as JsonValue, json};
use tokio::sync::{Semaphore, watch};
use tokio_util::sync::CancellationToken;

use crate::crypto_bridge::register_crypto_bridge;
use crate::dom_bridge::{max_cached_documents_for_tier, register_dom_bridge_with_limit};
use crate::fetch_bridge::{FetchBridgeConfig, MAX_INFLIGHT_FETCHES, register_fetch_bridge};
use crate::models::{
    PluginRuntimeResult, PluginScraper, PluginSettingsField, PluginSubtitleResult,
    js_plugin_media_type, normalize_plugin_type, to_stream_clear_keys,
};
use crate::polyfills::{CALL_JS, POLYFILL_JS, POLYFILL_VERSION, SETTINGS_CALL_JS};
use crate::repo::compute_code_sha256;

pub const MAX_CONCURRENT_PLUGINS: usize = 10;
pub const DEFAULT_PLUGIN_TIMEOUT: Duration = Duration::from_secs(60);
pub const DEFAULT_MEMORY_LIMIT_BYTES: usize = 64 * 1024 * 1024;
pub const DEFAULT_GC_THRESHOLD_BYTES: usize = 16 * 1024 * 1024;
pub const DEFAULT_MAX_STACK_SIZE_BYTES: usize = 1024 * 1024;
const MAX_PLUGIN_TIMER_DELAY_MS: i64 = 60_000;
const MAX_BYTECODE_CACHE_ENTRIES: usize = 64;

pub fn memory_limit_for_tier(tier: RamTier) -> usize {
    match tier {
        RamTier::Low => 48 * 1024 * 1024,
        RamTier::Standard | RamTier::High => DEFAULT_MEMORY_LIMIT_BYTES,
    }
}

pub fn max_concurrent_plugins_for_tier(tier: RamTier) -> usize {
    match tier {
        RamTier::Low => 4,
        RamTier::Standard => 8,
        RamTier::High => MAX_CONCURRENT_PLUGINS,
    }
}

#[derive(Debug, Clone)]
pub struct PluginExecutionOptions {
    pub timeout: Duration,
    pub memory_limit_bytes: usize,
    pub max_stack_size_bytes: usize,
    /// Must stay `false` by default (`P0-05`); opt-in per scraper only.
    pub allow_private_network: bool,
    /// Must stay `false` by default (`P0-05`); only inject `TMDB_API_KEY` when `true`.
    pub allow_tmdb_key: bool,
    pub tmdb_api_key: Option<String>,
    pub respect_search_pause: bool,
    pub cancel_token: Option<CancellationToken>,
}

impl Default for PluginExecutionOptions {
    fn default() -> Self {
        Self::for_tier(RamTier::from_total_bytes(detect_total_ram_bytes()))
    }
}

impl PluginExecutionOptions {
    pub fn for_tier(tier: RamTier) -> Self {
        Self {
            timeout: DEFAULT_PLUGIN_TIMEOUT,
            memory_limit_bytes: memory_limit_for_tier(tier),
            max_stack_size_bytes: DEFAULT_MAX_STACK_SIZE_BYTES,
            allow_private_network: false,
            allow_tmdb_key: false,
            tmdb_api_key: None,
            respect_search_pause: true,
            cancel_token: None,
        }
    }
}

struct BytecodeCache {
    entries: Mutex<LruCache<String, Vec<u8>>>,
}

impl Default for BytecodeCache {
    fn default() -> Self {
        Self::with_capacity(MAX_BYTECODE_CACHE_ENTRIES)
    }
}

impl BytecodeCache {
    fn with_capacity(capacity: usize) -> Self {
        let cap = NonZeroUsize::new(capacity).expect("bytecode cache capacity must be non-zero");
        Self {
            entries: Mutex::new(LruCache::new(cap)),
        }
    }

    fn key(label: &str, source_sha256: &str) -> String {
        format!(
            "{label}:{}:{POLYFILL_VERSION}:{source_sha256}",
            env!("CARGO_PKG_VERSION")
        )
    }

    fn get(&self, key: &str) -> Option<Vec<u8>> {
        self.entries.lock().ok()?.get(key).cloned()
    }

    fn insert(&self, key: String, bytes: Vec<u8>) {
        if let Ok(mut guard) = self.entries.lock() {
            guard.put(key, bytes);
        }
    }
}

/// Hardened QuickJS plugin runtime with concurrency cap, search pause gate,
/// memory/stack/interrupt enforcement (`P0-05`), and bytecode caching.
pub struct PluginRuntime {
    semaphore: Arc<Semaphore>,
    fetch_semaphore: Arc<Semaphore>,
    pause_tx: watch::Sender<bool>,
    bytecode_cache: Arc<BytecodeCache>,
    ram_tier: RamTier,
}

impl Default for PluginRuntime {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone)]
pub struct PluginCallArgs<'a> {
    pub tmdb_id: &'a str,
    pub media_type: &'a str,
    pub season: Option<i64>,
    pub episode: Option<i64>,
}

struct SandboxJob {
    scraper_id: String,
    code: String,
    settings_json: String,
    call_args_json: String,
    entrypoint: SandboxEntrypoint,
    opts: PluginExecutionOptions,
}

struct HostFnConfig {
    scraper_id: String,
    settings_json: String,
    call_args_json: String,
    tmdb_api_key: Option<String>,
    cancel_token: CancellationToken,
    result_slot: Arc<Mutex<Option<String>>>,
    fatal_slot: Arc<Mutex<Option<String>>>,
}

impl PluginRuntime {
    pub fn new() -> Self {
        Self::new_with_tier(RamTier::from_total_bytes(detect_total_ram_bytes()))
    }

    pub fn new_with_tier(tier: RamTier) -> Self {
        let (pause_tx, _) = watch::channel(false);
        Self {
            semaphore: Arc::new(Semaphore::new(max_concurrent_plugins_for_tier(tier))),
            fetch_semaphore: Arc::new(Semaphore::new(MAX_INFLIGHT_FETCHES)),
            pause_tx,
            bytecode_cache: Arc::new(BytecodeCache::default()),
            ram_tier: tier,
        }
    }

    pub fn set_search_paused(&self, paused: bool) {
        let _ = self.pause_tx.send(paused);
    }

    pub fn is_search_paused(&self) -> bool {
        *self.pause_tx.borrow()
    }

    /// Runs `getStreams(tmdbId, mediaType, season, episode)` on a blocking thread with full caps.
    pub async fn execute_plugin(
        &self,
        scraper_id: &str,
        code: &str,
        settings_json: &str,
        args: PluginCallArgs<'_>,
        opts: PluginExecutionOptions,
    ) -> Result<Vec<PluginRuntimeResult>, AppError> {
        let call_args_json = json!({
            "tmdbId": args.tmdb_id,
            "mediaType": args.media_type,
            "season": args.season,
            "episode": args.episode,
        })
        .to_string();

        let job = SandboxJob {
            scraper_id: scraper_id.to_owned(),
            code: code.to_owned(),
            settings_json: settings_json.to_owned(),
            call_args_json,
            entrypoint: SandboxEntrypoint::GetStreams,
            opts,
        };
        let raw_json = self.run_sandboxed(job).await?;
        Ok(parse_stream_results(&raw_json))
    }

    /// Runs `onSettings()` returning the parsed settings field schema.
    pub async fn get_plugin_settings_layout(
        &self,
        scraper_id: &str,
        code: &str,
        mut opts: PluginExecutionOptions,
    ) -> Result<Vec<PluginSettingsField>, AppError> {
        opts.respect_search_pause = false;
        let job = SandboxJob {
            scraper_id: scraper_id.to_owned(),
            code: code.to_owned(),
            settings_json: "{}".to_owned(),
            call_args_json: "{}".to_owned(),
            entrypoint: SandboxEntrypoint::OnSettings,
            opts,
        };
        let raw_json = self.run_sandboxed(job).await?;
        let fields: Vec<PluginSettingsField> = serde_json::from_str(&raw_json)
            .map_err(|e| AppError::InvalidArgument(format!("invalid onSettings layout JSON: {e}")))?;
        Ok(fields)
    }

    /// Runs the reference `testScraper` check against The Matrix (`tmdbId = "603"`).
    pub async fn test_scraper(
        &self,
        scraper: &PluginScraper,
        settings_json: &str,
        mut opts: PluginExecutionOptions,
    ) -> Result<Vec<PluginRuntimeResult>, AppError> {
        let base_type = if scraper.supports_type("movie") {
            "movie"
        } else {
            "tv"
        };
        let (season, episode) = if base_type == "tv" {
            (Some(1), Some(1))
        } else {
            (None, None)
        };
        let normalized_type = normalize_plugin_type(base_type);
        let js_media_type =
            js_plugin_media_type(&normalized_type, &scraper.supported_types, season, episode);
        opts.respect_search_pause = false;
        opts.allow_private_network = opts.allow_private_network || scraper.allow_private_network;
        opts.allow_tmdb_key = opts.allow_tmdb_key || scraper.allow_tmdb_key;
        self.execute_plugin(
            &scraper.id,
            &scraper.code,
            settings_json,
            PluginCallArgs {
                tmdb_id: "603",
                media_type: js_media_type,
                season,
                episode,
            },
            opts,
        )
        .await
    }

    async fn run_sandboxed(&self, job: SandboxJob) -> Result<String, AppError> {
        let external_cancel = job.opts.cancel_token.clone().unwrap_or_default();
        if !job.opts.respect_search_pause {
            return self.run_once_with_permit(&job, external_cancel).await;
        }

        let mut pause_rx = self.pause_tx.subscribe();
        loop {
            while *pause_rx.borrow() {
                tokio::select! {
                    _ = external_cancel.cancelled() => {
                        return Err(AppError::Platform("plugin execution cancelled".to_owned()));
                    }
                    changed = pause_rx.changed() => {
                        if changed.is_err() {
                            break;
                        }
                    }
                }
            }

            let attempt_cancel = external_cancel.child_token();
            let pause_flag = Arc::new(AtomicBool::new(false));
            let pause_watcher_cancel = attempt_cancel.clone();
            let pause_flag_w = Arc::clone(&pause_flag);
            let mut watch_rx = pause_rx.clone();

            let watcher = tokio::spawn(async move {
                loop {
                    if *watch_rx.borrow() {
                        pause_flag_w.store(true, Ordering::Release);
                        pause_watcher_cancel.cancel();
                        break;
                    }
                    tokio::select! {
                        _ = pause_watcher_cancel.cancelled() => break,
                        changed = watch_rx.changed() => {
                            if changed.is_err() {
                                break;
                            }
                        }
                    }
                }
            });

            let result = self
                .run_once_with_permit(&job, attempt_cancel.clone())
                .await;

            attempt_cancel.cancel();
            let _ = watcher.await;

            if pause_flag.load(Ordering::Acquire) && !external_cancel.is_cancelled() {
                continue;
            }
            return result;
        }
    }

    async fn run_once_with_permit(
        &self,
        job: &SandboxJob,
        cancel_token: CancellationToken,
    ) -> Result<String, AppError> {
        let permit = tokio::select! {
            biased;
            _ = cancel_token.cancelled() => {
                return Err(AppError::Platform("plugin execution cancelled".to_owned()));
            }
            p = self.semaphore.clone().acquire_owned() => {
                p.map_err(|_| AppError::Platform("plugin semaphore closed".to_owned()))?
            }
        };

        let interrupt_flag = Arc::new(AtomicBool::new(false));
        let deadline = Instant::now() + job.opts.timeout;
        let timer_cancel = cancel_token.child_token();

        let flag_for_timer = Arc::clone(&interrupt_flag);
        let cancel_for_timer = cancel_token.clone();
        let timeout = job.opts.timeout;
        let deadline_task = tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = timer_cancel.cancelled() => {
                    flag_for_timer.store(true, Ordering::Release);
                }
                _ = tokio::time::sleep(timeout) => {
                    flag_for_timer.store(true, Ordering::Release);
                    cancel_for_timer.cancel();
                }
            }
        });

        let cache = Arc::clone(&self.bytecode_cache);
        let fetch_semaphore = Arc::clone(&self.fetch_semaphore);
        let owned_job = SandboxJob {
            scraper_id: job.scraper_id.clone(),
            code: job.code.clone(),
            settings_json: job.settings_json.clone(),
            call_args_json: job.call_args_json.clone(),
            entrypoint: job.entrypoint,
            opts: job.opts.clone(),
        };
        let flag_for_js = Arc::clone(&interrupt_flag);
        let js_cancel = cancel_token.clone();
        let max_cached_docs = max_cached_documents_for_tier(self.ram_tier);

        let join_res = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let worker_rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| {
                    AppError::Platform(format!("failed to create plugin tokio runtime: {e}"))
                })?;
            let local = tokio::task::LocalSet::new();
            local.block_on(
                &worker_rt,
                execute_in_quickjs(
                    cache,
                    fetch_semaphore,
                    owned_job,
                    flag_for_js,
                    deadline,
                    js_cancel,
                    max_cached_docs,
                ),
            )
        })
        .await;

        deadline_task.abort();

        match join_res {
            Ok(res) => res,
            Err(e) => Err(AppError::Platform(format!("plugin worker panicked: {e}"))),
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum SandboxEntrypoint {
    GetStreams,
    OnSettings,
}

async fn execute_in_quickjs(
    cache: Arc<BytecodeCache>,
    fetch_semaphore: Arc<Semaphore>,
    job: SandboxJob,
    interrupt_flag: Arc<AtomicBool>,
    deadline: Instant,
    cancel_token: CancellationToken,
    max_cached_docs: usize,
) -> Result<String, AppError> {
    let SandboxJob {
        scraper_id,
        code,
        settings_json,
        call_args_json,
        entrypoint,
        opts,
    } = job;
    let rt = AsyncRuntime::new()
        .map_err(|e| AppError::Platform(format!("failed to create QuickJS runtime: {e}")))?;
    // Mandatory resource caps (`P0-05`).
    rt.set_memory_limit(opts.memory_limit_bytes).await;
    rt.set_gc_threshold(DEFAULT_GC_THRESHOLD_BYTES).await;
    rt.set_max_stack_size(opts.max_stack_size_bytes).await;

    let int_flag = Arc::clone(&interrupt_flag);
    rt.set_interrupt_handler(Some(Box::new(move || {
        int_flag.load(Ordering::Relaxed) || Instant::now() >= deadline
    })))
    .await;

    let ctx = AsyncContext::full(&rt)
        .await
        .map_err(|e| AppError::Platform(format!("failed to create QuickJS context: {e}")))?;

    let captured_result: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let fatal_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let result_slot = Arc::clone(&captured_result);
    let fatal_slot = Arc::clone(&fatal_error);

    let tmdb_key_opt = if opts.allow_tmdb_key {
        opts.tmdb_api_key.clone()
    } else {
        None
    };

    let host_cancel = cancel_token.clone();
    let eval_res: Result<(crate::fetch_bridge::FetchBridgeGuard, Option<crate::dom_bridge::DomBridgeGuard>), AppError> = async_with!(&ctx => |c| {
        register_host_functions(
            &c,
            HostFnConfig {
                scraper_id,
                settings_json,
                call_args_json,
                tmdb_api_key: tmdb_key_opt,
                cancel_token: host_cancel.clone(),
                result_slot: Arc::clone(&result_slot),
                fatal_slot: Arc::clone(&fatal_slot),
            },
        ).map_err(|e| format_js_err(&c, e))?;

        register_crypto_bridge(&c).map_err(|e| format_js_err(&c, e))?;
        let fetch_guard = register_fetch_bridge(
            &c,
            FetchBridgeConfig {
                allow_private_network: opts.allow_private_network,
                timeout: opts.timeout,
                global_cancel: host_cancel,
                fetch_semaphore,
            },
        )
        .map_err(|e| format_js_err(&c, e))?;
        let dom_guard = matches!(entrypoint, SandboxEntrypoint::GetStreams)
            .then(|| register_dom_bridge_with_limit(&c, max_cached_docs))
            .transpose()
            .map_err(|e| format_js_err(&c, e))?;

        // 1. Cached polyfill.js
        let polyfill_sha = compute_code_sha256(POLYFILL_JS);
        eval_cached_script(&c, &cache, "polyfill.js", &polyfill_sha, POLYFILL_JS)?;

        // 2. Cached wrapped plugin script
        let wrapped = wrap_plugin_module(&code);
        let code_sha = compute_code_sha256(&code);
        eval_cached_script(&c, &cache, "scraper.js", &code_sha, &wrapped)?;

        // 3. Cached call.js / settings-call.js
        let (label, entry_src) = match entrypoint {
            SandboxEntrypoint::GetStreams => ("call.js", CALL_JS),
            SandboxEntrypoint::OnSettings => ("settings-call.js", SETTINGS_CALL_JS),
        };
        let entry_sha = compute_code_sha256(entry_src);
        eval_cached_script(&c, &cache, label, &entry_sha, entry_src)?;

        Ok((fetch_guard, dom_guard))
    })
    .await;

    // Drive async promises/fetches until idle OR cancelled/timed out while guards stay alive.
    let eval_res = match eval_res {
        Ok(guards) => {
            tokio::select! {
                biased;
                _ = cancel_token.cancelled() => {
                    interrupt_flag.store(true, Ordering::Release);
                }
                _ = rt.idle() => {}
            }
            drop(guards);
            Ok(())
        }
        Err(e) => Err(e),
    };

    if let Some(fatal) = fatal_error.lock().ok().and_then(|mut g| g.take()) {
        return Err(AppError::Platform(redact_sensitive(&format!(
            "plugin terminated: {fatal}"
        ))));
    }

    if let Err(err) = eval_res {
        return Err(err);
    }

    if interrupt_flag.load(Ordering::Acquire) || Instant::now() >= deadline {
        return Err(AppError::Platform(
            "plugin execution interrupted (timeout or cancellation)".to_owned(),
        ));
    }

    let raw = captured_result
        .lock()
        .ok()
        .and_then(|mut g| g.take())
        .unwrap_or_else(|| "[]".to_owned());
    Ok(raw)
}

fn register_host_functions(ctx: &Ctx<'_>, cfg: HostFnConfig) -> rquickjs::Result<()> {
    let HostFnConfig {
        scraper_id,
        settings_json,
        call_args_json,
        tmdb_api_key,
        cancel_token,
        result_slot,
        fatal_slot,
    } = cfg;
    let globals = ctx.globals();

    // __plugin_sleep(ms) bounded 0..60_000ms and cancellable
    globals.set(
        "__plugin_sleep",
        Func::from(Async(move |ms: f64| {
            let clamped = if ms.is_finite() {
                (ms.max(0.0) as i64).clamp(0, MAX_PLUGIN_TIMER_DELAY_MS)
            } else {
                0
            } as u64;
            let cancel = cancel_token.clone();
            async move {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {}
                    _ = tokio::time::sleep(Duration::from_millis(clamped)) => {}
                }
            }
        })),
    )?;

    // console.* redacted via nuvio_core::redact_sensitive
    let console = Object::new(ctx.clone())?;
    for level in ["log", "info", "warn", "error", "debug"] {
        let sid = scraper_id.to_owned();
        let lvl = level;
        console.set(
            level,
            Func::from(move |args: Rest<Value<'_>>| {
                let mut parts = Vec::with_capacity(args.0.len());
                for val in args.0 {
                    parts.push(js_value_to_log_string(&val));
                }
                let msg = redact_sensitive(&parts.join(" "));
                match lvl {
                    "error" => tracing::error!(target: "PluginRuntime", scraper_id = %sid, "{msg}"),
                    "warn" => tracing::warn!(target: "PluginRuntime", scraper_id = %sid, "{msg}"),
                    "info" => tracing::info!(target: "PluginRuntime", scraper_id = %sid, "{msg}"),
                    _ => tracing::debug!(target: "PluginRuntime", scraper_id = %sid, "{msg}"),
                }
            }),
        )?;
    }
    globals.set("console", console)?;

    let sid = scraper_id;
    globals.set("__get_scraper_id", Func::from(move || sid.clone()))?;

    let settings = settings_json;
    globals.set("__get_scraper_settings", Func::from(move || settings.clone()))?;

    globals.set(
        "__get_tmdb_api_key",
        Func::from(move || tmdb_api_key.clone()),
    )?;

    let args_json = call_args_json;
    globals.set("__get_call_args", Func::from(move || args_json.clone()))?;

    globals.set(
        "__capture_result",
        Func::from(move |json_str: String| {
            if let Ok(mut guard) = result_slot.lock()
                && guard.is_none()
            {
                *guard = Some(json_str);
            }
        }),
    )?;

    globals.set(
        "__capture_fatal",
        Func::from(move |err_str: String| {
            if let Ok(mut guard) = fatal_slot.lock()
                && guard.is_none()
            {
                *guard = Some(err_str);
            }
        }),
    )?;

    Ok(())
}

fn wrap_plugin_module(code: &str) -> String {
    format!(
        "var module = {{ exports: {{}} }};\nvar exports = module.exports;\n(function() {{\n{code}\n}})();\n"
    )
}

enum BytecodeEvalError {
    LoadFailed,
    EvalFailed(rquickjs::Error),
}

enum BytecodeCompileError {
    CompileException(rquickjs::Error),
    WriteFailed,
}

/// Evaluates a global script using cached QuickJS bytecode keyed by `(label, pkg_version, POLYFILL_VERSION, sha256)`.
/// Only recompiles from source on cache miss or bytecode deserialization (`JS_ReadObject`) failure.
/// Runtime evaluation errors (throw/OOM/interrupt) are caught and returned immediately without re-executing.
fn eval_cached_script(
    ctx: &Ctx<'_>,
    cache: &BytecodeCache,
    label: &str,
    sha256: &str,
    source: &str,
) -> Result<(), AppError> {
    let key = BytecodeCache::key(label, sha256);
    if let Some(bytecode) = cache.get(&key) {
        match eval_bytecode_global(ctx, &bytecode) {
            Ok(()) => return Ok(()),
            Err(BytecodeEvalError::EvalFailed(err)) => return Err(format_js_err(ctx, err)),
            Err(BytecodeEvalError::LoadFailed) => {
                // `ctx.catch()` already cleared any deserialization exception before recompiling.
            }
        }
    }
    match compile_global_bytecode(ctx, source, label) {
        Ok(compiled) => {
            cache.insert(key, compiled.clone());
            match eval_bytecode_global(ctx, &compiled) {
                Ok(()) => Ok(()),
                Err(BytecodeEvalError::EvalFailed(err)) => Err(format_js_err(ctx, err)),
                Err(BytecodeEvalError::LoadFailed) => Err(AppError::Platform(
                    "QuickJS bytecode load failed after compilation".to_owned(),
                )),
            }
        }
        Err(BytecodeCompileError::CompileException(err)) => Err(format_js_err(ctx, err)),
        Err(BytecodeCompileError::WriteFailed) => {
            // Fallback direct eval only when bytecode serialization failed before any execution.
            ctx.eval::<(), _>(source).map_err(|e| format_js_err(ctx, e))
        }
    }
}

fn compile_global_bytecode(
    ctx: &Ctx<'_>,
    source: &str,
    filename: &str,
) -> Result<Vec<u8>, BytecodeCompileError> {
    let c_src = CString::new(source).map_err(|_| BytecodeCompileError::WriteFailed)?;
    let c_file = CString::new(filename).map_err(|_| BytecodeCompileError::WriteFailed)?;
    let raw_ctx = ctx.as_raw().as_ptr();
    unsafe {
        let compiled = qjs::JS_Eval(
            raw_ctx,
            c_src.as_ptr(),
            source.len() as _,
            c_file.as_ptr(),
            (qjs::JS_EVAL_TYPE_GLOBAL | qjs::JS_EVAL_FLAG_COMPILE_ONLY) as i32,
        );
        if qjs::JS_IsException(compiled) {
            return Err(BytecodeCompileError::CompileException(
                rquickjs::Error::Exception,
            ));
        }
        let mut len = MaybeUninit::uninit();
        let buf = qjs::JS_WriteObject(
            raw_ctx,
            len.as_mut_ptr(),
            compiled,
            qjs::JS_WRITE_OBJ_BYTECODE as i32,
        );
        qjs::JS_FreeValue(raw_ctx, compiled);
        if buf.is_null() {
            let _ = ctx.catch();
            return Err(BytecodeCompileError::WriteFailed);
        }
        let byte_len = len.assume_init() as usize;
        let out = slice::from_raw_parts(buf, byte_len).to_vec();
        qjs::js_free(raw_ctx, buf.cast());
        Ok(out)
    }
}

fn eval_bytecode_global(ctx: &Ctx<'_>, bytecode: &[u8]) -> Result<(), BytecodeEvalError> {
    let raw_ctx = ctx.as_raw().as_ptr();
    unsafe {
        let obj = qjs::JS_ReadObject(
            raw_ctx,
            bytecode.as_ptr(),
            bytecode.len() as _,
            qjs::JS_READ_OBJ_BYTECODE as i32,
        );
        if qjs::JS_IsException(obj) {
            let _ = ctx.catch();
            return Err(BytecodeEvalError::LoadFailed);
        }
        // `JS_EvalFunction` consumes ownership of `obj`.
        let res = qjs::JS_EvalFunction(raw_ctx, obj);
        if qjs::JS_IsException(res) {
            return Err(BytecodeEvalError::EvalFailed(rquickjs::Error::Exception));
        }
        qjs::JS_FreeValue(raw_ctx, res);
        Ok(())
    }
}

fn format_js_err(ctx: &Ctx<'_>, err: rquickjs::Error) -> AppError {
    let caught = ctx.catch();
    let detail = if !caught.is_undefined() && !caught.is_null() {
        if let Some(obj) = caught.as_object() {
            let name: String = obj.get("name").unwrap_or_default();
            let message: String = obj.get("message").unwrap_or_default();
            if !name.is_empty() || !message.is_empty() {
                format!("{name}: {message}")
            } else {
                format!("{err}")
            }
        } else {
            caught
                .as_string()
                .and_then(|s| s.to_string().ok())
                .unwrap_or_else(|| format!("{err}"))
        }
    } else {
        format!("{err}")
    };
    AppError::Platform(redact_sensitive(&format!("QuickJS error: {detail}")))
}

fn js_value_to_log_string(val: &Value<'_>) -> String {
    if val.is_null() {
        return "null".to_owned();
    }
    if val.is_undefined() {
        return "undefined".to_owned();
    }
    if let Some(s) = val.as_string() {
        return s.to_string().unwrap_or_default();
    }
    if let Some(b) = val.as_bool() {
        return b.to_string();
    }
    if let Some(i) = val.as_int() {
        return i.to_string();
    }
    if let Some(f) = val.as_float() {
        return f.to_string();
    }
    if let Some(obj) = val.as_object()
        && let Ok(Some(msg)) = obj.get::<_, Option<String>>("message")
    {
        let name: String = obj.get("name").unwrap_or_else(|_| "Error".to_owned());
        return format!("{name}: {msg}");
    }
    format!("{val:?}")
}

/// Parses raw JSON returned from JS `getStreams()` into normalized `PluginRuntimeResult`s.
pub fn parse_stream_results(raw_json: &str) -> Vec<PluginRuntimeResult> {
    let Ok(JsonValue::Array(items)) = serde_json::from_str::<JsonValue>(raw_json) else {
        return Vec::new();
    };
    let mut results = Vec::new();
    for entry in items {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let url = match obj.get("url") {
            Some(JsonValue::String(s)) if !s.trim().is_empty() && !s.contains("[object") => {
                s.clone()
            }
            Some(JsonValue::Object(inner)) => match inner.get("url").and_then(JsonValue::as_str) {
                Some(s) if !s.trim().is_empty() && !s.contains("[object") => s.to_owned(),
                _ => continue,
            },
            _ => continue,
        };

        let headers = obj.get("headers").and_then(JsonValue::as_object).and_then(|map| {
            let mut parsed = BTreeMap::new();
            for (k, v) in map {
                if let Some(s) = v.as_str() {
                    parsed.insert(k.clone(), s.to_owned());
                }
            }
            if parsed.is_empty() {
                None
            } else {
                Some(parsed)
            }
        });

        let subtitles = obj.get("subtitles").and_then(JsonValue::as_array).and_then(|arr| {
            let mut subs = Vec::new();
            for sub in arr {
                let Some(so) = sub.as_object() else {
                    continue;
                };
                let Some(sub_url) = clean_str(so.get("url")) else {
                    continue;
                };
                let language = clean_str(so.get("language")).unwrap_or_else(|| "Unknown".to_owned());
                let name = clean_str(so.get("name"));
                let sub_headers =
                    so.get("headers").and_then(JsonValue::as_object).and_then(|map| {
                        let mut parsed = BTreeMap::new();
                        for (k, v) in map {
                            if let Some(s) = v.as_str() {
                                parsed.insert(k.clone(), s.to_owned());
                            }
                        }
                        if parsed.is_empty() {
                            None
                        } else {
                            Some(parsed)
                        }
                    });
                subs.push(PluginSubtitleResult {
                    url: sub_url,
                    language,
                    name,
                    headers: sub_headers,
                });
            }
            if subs.is_empty() { None } else { Some(subs) }
        });

        let clear_keys = obj
            .get("behaviorHints")
            .and_then(JsonValue::as_object)
            .and_then(|bh| to_stream_clear_keys(bh.get("clearKeys")));

        let name = clean_str(obj.get("name"));
        let title = clean_str(obj.get("title"))
            .or_else(|| name.clone())
            .unwrap_or_else(|| "Unknown".to_owned());

        results.push(PluginRuntimeResult {
            title,
            name,
            url,
            quality: clean_str(obj.get("quality")),
            size: clean_str(obj.get("size")),
            language: clean_str(obj.get("language")),
            provider: clean_str(obj.get("provider")),
            stream_type: clean_str(obj.get("type")),
            seeders: obj.get("seeders").and_then(JsonValue::as_i64),
            peers: obj.get("peers").and_then(JsonValue::as_i64),
            info_hash: clean_str(obj.get("infoHash")),
            headers,
            subtitles,
            clear_keys,
        });
    }
    results
}

fn clean_str(value: Option<&JsonValue>) -> Option<String> {
    let s = value?.as_str()?.trim();
    if s.is_empty() || s.contains("[object") {
        None
    } else {
        Some(s.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ram_tier_caps_match_spec() {
        assert_eq!(DEFAULT_MEMORY_LIMIT_BYTES, 64 * 1024 * 1024);
        assert_eq!(DEFAULT_GC_THRESHOLD_BYTES, 16 * 1024 * 1024);
        assert_eq!(MAX_CONCURRENT_PLUGINS, 10);

        assert_eq!(memory_limit_for_tier(RamTier::Low), 48 * 1024 * 1024);
        assert_eq!(memory_limit_for_tier(RamTier::Standard), 64 * 1024 * 1024);
        assert_eq!(memory_limit_for_tier(RamTier::High), 64 * 1024 * 1024);

        assert_eq!(max_concurrent_plugins_for_tier(RamTier::Low), 4);
        assert_eq!(max_concurrent_plugins_for_tier(RamTier::Standard), 8);
        assert_eq!(max_concurrent_plugins_for_tier(RamTier::High), 10);

        assert_eq!(
            PluginRuntime::new_with_tier(RamTier::Low).semaphore.available_permits(),
            4
        );
        assert_eq!(
            PluginRuntime::new_with_tier(RamTier::Standard).semaphore.available_permits(),
            8
        );
        assert_eq!(
            PluginRuntime::new_with_tier(RamTier::High).semaphore.available_permits(),
            10
        );
        assert_eq!(
            PluginExecutionOptions::for_tier(RamTier::Low).memory_limit_bytes,
            48 * 1024 * 1024
        );
    }

    #[test]
    fn bytecode_cache_evicts_least_recently_used_entry() {
        let cache = BytecodeCache::with_capacity(2);
        cache.insert("k1".to_owned(), vec![1]);
        cache.insert("k2".to_owned(), vec![2]);
        // Touch k1 so k2 becomes least recently used.
        assert_eq!(cache.get("k1"), Some(vec![1]));
        cache.insert("k3".to_owned(), vec![3]);
        assert_eq!(cache.get("k1"), Some(vec![1]));
        assert_eq!(cache.get("k2"), None);
        assert_eq!(cache.get("k3"), Some(vec![3]));
    }

    #[tokio::test]
    async fn mid_execution_pause_waits_for_resume_and_retries() {
        let rt = Arc::new(PluginRuntime::new());
        let rt_bg = Arc::clone(&rt);
        let opts = PluginExecutionOptions {
            timeout: Duration::from_secs(5),
            respect_search_pause: true,
            ..Default::default()
        };
        let code = r#"
            module.exports.getStreams = async function() {
                await new Promise(function(resolve) { setTimeout(resolve, 120); });
                return [{ title: "resumed", url: "https://example.test/ok" }];
            };
        "#;

        let mut task = tokio::spawn(async move {
            rt_bg
                .execute_plugin(
                    "pause-retry-test",
                    code,
                    "{}",
                    PluginCallArgs {
                        tmdb_id: "603",
                        media_type: "movie",
                        season: None,
                        episode: None,
                    },
                    opts,
                )
                .await
        });

        tokio::time::sleep(Duration::from_millis(30)).await;
        rt.set_search_paused(true);

        // Must remain paused rather than failing immediately or completing early.
        let paused_wait = tokio::time::timeout(Duration::from_millis(200), &mut task).await;
        assert!(
            paused_wait.is_err(),
            "plugin must wait while search is paused instead of failing immediately"
        );

        rt.set_search_paused(false);
        let results = task
            .await
            .expect("task join")
            .expect("plugin should retry and succeed after resume");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "resumed");
    }
}
