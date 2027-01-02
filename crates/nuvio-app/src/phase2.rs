//! Phase 2 `AppFacade` methods: Auth/Device-Link/Custom-Server, Multi-Profile/PIN/Avatars,
//! Cloud Sync orchestration, Foreground hook, and TMDB/MDBList settings & OAuth.
//! Zero `tauri::*` imports — shared identically by Stack A and future Stack C.

use std::time::{Duration, Instant};

use nuvio_catalog::mdblist::auth::{clear_stored_auth, load_stored_auth, save_stored_auth};
use nuvio_catalog::mdblist::settings::{
    load_mdblist_api_key, mdblist_api_key_vault_key, normalize_mdblist_rating_order,
};
use nuvio_catalog::tmdb::settings::{load_tmdb_api_key, tmdb_api_key_vault_key};
use nuvio_catalog::{
    MdbListDeviceSession, MdbListHttpRequest, MdbListSettings, MdbListStoredAuth, MdbListTokens,
    MdbListUser, TmdbSettings, normalize_tmdb_language, validate_verification_url,
};
use nuvio_cloud::{
    AuthEvent, AuthFlags, AuthState, CosmeticEntitlement, DEVICE_LINK_MAX_CONSECUTIVE_FAILURES,
    DEVICE_LINK_MAX_POLL_ATTEMPTS, DeviceClientMetadata, MemberAccess, MemberTier,
    NetworkCondition, PROVIDER_MDBLIST, PROVIDER_TMDB, ProfileCreationResult, ProfilePushPayload,
    SERVER_CONFIGURATION_KV_KEY, ServerCapabilities, ServerConfiguration, ServerDiscoveryService,
    StorageBucket, SupabaseError, SyncScope, SyncStatusEvent, build_discovery_url,
    format_device_link_code, generate_uuid_v4, is_official_url, is_valid_avatar_url,
    parse_zoned_iso_to_epoch_ms, render_qr_svg,
};
use nuvio_core::{
    AppError, AppFeaturePolicy, AppStorage, DEFAULT_PROFILE_COLOR_HEX, DEFAULT_PROFILE_ID,
    DEFAULT_PROFILE_INDEX, DEFAULT_PROFILE_NAME,
};

use crate::assets::{AssetError, AssetTarget, fetch_storage_asset};
use crate::facade::{
    AppFacade, DeviceLinkPending, KV_ACTIVE_PROFILE_INDEX_KEY, MdbListOAuthPending,
    ProfileWarmData, list_profiles_sync, load_auth_flags_sync, load_shell_prefs_for_profile_sync,
    load_theme_for_profile_sync, profile_exists_sync,
};
use crate::host::AppEvent;
use crate::ipc::{
    AuthStateDto, AvatarCatalogItemDto, DeviceLinkPollDto, DeviceLinkSessionDto,
    DiscoveredServerDto, MdbListDeviceAuthDto, MdbListDevicePollDto, MdbListSettingsDto,
    MdbListSettingsPatch, MemberAccessDto, PinVerifyResultDto, ProfileBackgroundItemDto,
    ProfileCreateInput, ProfileSummary, ProfileSwitchResult, ProfileUpdateInput,
    ServerCapabilitiesDto, ServerStatusDto, SyncStatusDto, TmdbSettingsDto, TmdbSettingsPatch,
    mask_hint, validate_hex_rgb, validate_pin_format,
};

const MAX_PROFILE_NAME_CHARS: usize = 40;
const FOCUS_THROTTLE: Duration = Duration::from_secs(10);
const MDBLIST_OAUTH_MAX_INTERVAL_SECS: u64 = 3_600;
const MDBLIST_OAUTH_MAX_EXPIRES_IN_SECS: u64 = 365 * 86_400;
const MDBLIST_OAUTH_SLOW_DOWN_SECS: u64 = 5;

const ALL_MDBLIST_PROVIDERS: &[&str] = &[
    "imdb",
    "tmdb",
    "tomatoes",
    "metacritic",
    "trakt",
    "letterboxd",
    "audience",
    "mal",
];

// ---- DTO converters ----

pub(crate) fn network_condition_to_str(condition: NetworkCondition) -> &'static str {
    match condition {
        NetworkCondition::Unknown => "unknown",
        NetworkCondition::Checking => "checking",
        NetworkCondition::Online => "online",
        NetworkCondition::NoInternet => "no_internet",
        NetworkCondition::ServersUnreachable => "servers_unreachable",
    }
}

pub(crate) fn member_access_to_dto(access: &MemberAccess) -> MemberAccessDto {
    let tier = access.tier.map(|t| match t {
        MemberTier::Supporter => "supporter".to_owned(),
        MemberTier::SupporterPlus => "supporter_plus".to_owned(),
    });
    let entitlements = access
        .entitlements
        .iter()
        .map(|ent| match ent {
            CosmeticEntitlement::GoldTheme => "GOLD_THEME".to_owned(),
            CosmeticEntitlement::JadeTheme => "JADE_THEME".to_owned(),
            CosmeticEntitlement::RoseGoldTheme => "ROSE_GOLD_THEME".to_owned(),
            CosmeticEntitlement::ArcticBlueTheme => "ARCTIC_BLUE_THEME".to_owned(),
            CosmeticEntitlement::GraphiteTheme => "GRAPHITE_THEME".to_owned(),
            CosmeticEntitlement::ProfileBackgrounds => "PROFILE_BACKGROUNDS".to_owned(),
            CosmeticEntitlement::ProfileAvatars => "PROFILE_AVATARS".to_owned(),
        })
        .collect();
    MemberAccessDto { tier, entitlements }
}

pub(crate) fn server_status_dto(
    active: &ServerConfiguration,
    official: &ServerConfiguration,
) -> ServerStatusDto {
    let label = if active.is_custom {
        url::Url::parse(&active.backend_url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
            .unwrap_or_else(|| active.backend_url.clone())
    } else {
        "Official Nuvio".to_owned()
    };
    ServerStatusDto {
        is_custom: active.is_custom,
        label,
        backend_url: active.backend_url.clone(),
        has_official_config: !official.backend_url.trim().is_empty()
            && !official.publishable_key.trim().is_empty(),
        capabilities: ServerCapabilitiesDto {
            email_password_auth: active.capabilities.email_password_auth,
            tv_login: active.capabilities.tv_login,
            watch_party: active.capabilities.watch_party,
        },
    }
}

fn auth_state_to_dto(state: &AuthState, signed_out_notice: bool, error: Option<String>) -> AuthStateDto {
    match state {
        AuthState::Loading => AuthStateDto::Loading,
        AuthState::Unauthenticated => AuthStateDto::Unauthenticated {
            signed_out_notice,
            error,
        },
        AuthState::Authenticated {
            user_id,
            email,
            is_anonymous,
        } => AuthStateDto::Authenticated {
            user_id: user_id.clone(),
            email: email.clone(),
            is_anonymous: *is_anonymous,
        },
    }
}

fn sync_event_to_dto(ev: SyncStatusEvent, network_condition: &str) -> SyncStatusDto {
    SyncStatusDto {
        scope: match ev.scope {
            SyncScope::Full => "full".to_owned(),
            SyncScope::Activity => "activity".to_owned(),
        },
        profile_index: ev.profile_id as i64,
        refreshing: ev.refreshing,
        last_ok: ev.last_ok,
        last_synced_ms: ev.last_synced_ms,
        error: ev.error,
        network_condition: network_condition.to_owned(),
    }
}

async fn run_blocking<T, F>(label: &'static str, f: F) -> Result<T, AppError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, AppError> + Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| AppError::Platform(format!("{label} join error: {e}")))?
}

fn now_epoch_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn map_tmdb_dto(settings: &TmdbSettings, hint: Option<String>) -> TmdbSettingsDto {
    TmdbSettingsDto {
        enabled: settings.enabled,
        language: settings.language.clone(),
        has_custom_api_key: !settings.api_key.trim().is_empty(),
        custom_api_key_hint: hint,
        use_trailers: settings.use_trailers,
        use_artwork: settings.use_artwork,
        use_basic_info: settings.use_basic_info,
        use_details: settings.use_details,
        use_credits: settings.use_credits,
        use_productions: settings.use_productions,
        use_networks: settings.use_networks,
        use_episodes: settings.use_episodes,
        use_season_posters: settings.use_season_posters,
        use_more_like_this: settings.use_more_like_this,
        use_collections: settings.use_collections,
    }
}

fn map_mdblist_dto(
    settings: &MdbListSettings,
    api_key_hint: Option<String>,
    stored_auth: &MdbListStoredAuth,
) -> MdbListSettingsDto {
    MdbListSettingsDto {
        enabled: settings.enabled,
        has_api_key: settings.has_api_key(),
        api_key_hint,
        oauth_connected: stored_auth.tokens.is_some(),
        oauth_username: stored_auth.user.as_ref().and_then(|u| u.username.clone()),
        show_on_hero: settings.show_on_hero,
        rating_order: normalize_mdblist_rating_order(&settings.rating_order),
        enabled_providers: settings.enabled_providers_in_priority_order(),
        watched_threshold_percent: settings.watched_threshold_percent,
    }
}

fn load_tmdb_dto_sync(storage: &AppStorage, profile_index: i64) -> Result<TmdbSettingsDto, AppError> {
    let settings = TmdbSettings::load(storage, profile_index)?;
    let hint = if settings.api_key.trim().is_empty() {
        None
    } else {
        storage
            .vault()
            .secret_hint(&tmdb_api_key_vault_key(profile_index))?
            .or_else(|| mask_hint(&settings.api_key))
    };
    Ok(map_tmdb_dto(&settings, hint))
}

fn load_mdblist_dto_sync(
    storage: &AppStorage,
    profile_index: i64,
) -> Result<MdbListSettingsDto, AppError> {
    let settings = MdbListSettings::load(storage, profile_index)?;
    let api_key_hint = if settings.has_api_key() {
        storage
            .vault()
            .secret_hint(&mdblist_api_key_vault_key(profile_index))?
            .or_else(|| mask_hint(&settings.api_key))
    } else {
        None
    };
    let stored_auth = load_stored_auth(storage.vault(), profile_index).unwrap_or_default();
    Ok(map_mdblist_dto(&settings, api_key_hint, &stored_auth))
}

impl AppFacade {
    pub(crate) fn current_auth_dto_with_flags(&self, flags: &AuthFlags) -> AuthStateDto {
        auth_state_to_dto(
            &self.auth_repo.state(),
            flags.signed_out_notice,
            self.auth_repo.last_error(),
        )
    }

    async fn current_auth_dto(&self) -> AuthStateDto {
        let storage = self.storage.clone();
        let flags = run_blocking("load_auth_flags", move || Ok(load_auth_flags_sync(&storage)))
            .await
            .unwrap_or_default();
        self.current_auth_dto_with_flags(&flags)
    }

    fn emit_auth_changed(&self, dto: AuthStateDto) {
        self.auth_revision.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.host.emit_event(AppEvent::AuthChanged { state: dto });
    }

    async fn emit_profiles_changed(&self) {
        let storage = self.storage.clone();
        let active = self.active_profile_index();
        if let Ok(profiles) = run_blocking("list_profiles", move || list_profiles_sync(&storage)).await
        {
            self.host.emit_event(AppEvent::ProfilesChanged {
                profiles,
                active_profile_index: active,
            });
        }
    }

    // ---- Startup & Reactive Watchers ----

    /// Hydrates local auth, cached profiles (owner-checked), avatar cache, and background cache
    /// behind a single mutex barrier shared by `app_ready` and `run_background_startup`.
    pub async fn hydrate_local_startup_state(&self) {
        let mut hydrated = self.startup_hydrated.lock().await;
        if *hydrated {
            return;
        }
        let _ = self.auth_repo.initialize().await;
        let owner = self.auth_repo.state().user_id().map(str::to_owned);
        let _ = self.profile_repo.load_cached_for_user(owner.as_deref()).await;

        let active_idx = self.profile_repo.active_profile_index() as i64;
        if active_idx != self.active_profile_index() {
            let storage = self.storage.clone();
            if run_blocking("profile_exists", move || profile_exists_sync(&storage, active_idx))
                .await
                .unwrap_or(false)
            {
                let storage = self.storage.clone();
                let _ = run_blocking("save_active_idx", move || {
                    storage.set_kv(KV_ACTIVE_PROFILE_INDEX_KEY, &active_idx.to_string())
                })
                .await;
                if let Ok(mut g) = self.state.lock() {
                    g.active_profile_index = active_idx;
                }
            }
        }

        let is_registered = self.auth_repo.state().is_registered_authenticated();
        let _ = self.avatar_repo.hydrate_from_cache(is_registered).await;
        if is_registered {
            let _ = self.profile_bg_repo.hydrate_from_cache().await;
        }
        self.auth_revision.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        *hydrated = true;
    }

    /// Spawns reactive watchers (auth/sync/network) and runs non-blocking startup hydration.
    /// Safe to invoke inside any Tokio runtime (Tauri `async_runtime::spawn` or tests).
    pub async fn run_background_startup(self: &std::sync::Arc<Self>) {
        self.ensure_watchers_started();
        self.hydrate_local_startup_state().await;

        let auth_dto = self.current_auth_dto().await;
        self.emit_auth_changed(auth_dto);
        self.emit_profiles_changed().await;

        // Public standard avatar catalog warms on startup even before sign-in (matches AppGate.kt).
        let this_avatars = std::sync::Arc::clone(self);
        tokio::spawn(async move {
            let is_reg = this_avatars.auth_repo.state().is_registered_authenticated();
            let entitlements = if is_reg {
                this_avatars.member_access_repo.access().await.entitlements
            } else {
                nuvio_cloud::CosmeticEntitlements::default()
            };
            let _ = this_avatars
                .avatar_repo
                .refresh_avatars(&entitlements, false, is_reg)
                .await;
        });

        let auth_state = self.auth_repo.state();
        if let AuthState::Authenticated {
            user_id,
            is_anonymous: false,
            ..
        } = auth_state
        {
            let _ = self.member_access_repo.hydrate_cached(&user_id).await;
            let this = std::sync::Arc::clone(self);
            tokio::spawn(async move {
                let meta = DeviceClientMetadata::current_desktop();
                let _ = this
                    .device_registration
                    .register_if_authenticated(true, &meta)
                    .await;
                let still_valid = this.auth_repo.validate_session().await;
                if !still_valid {
                    return;
                }
                let access = this.member_access_repo.refresh(&user_id).await;
                if access
                    .entitlements
                    .includes(CosmeticEntitlement::ProfileBackgrounds)
                {
                    let _ = this
                        .profile_bg_repo
                        .fetch_catalog(&access.entitlements)
                        .await;
                }
                if this.profile_repo.pull_profiles().await.is_ok() {
                    this.emit_profiles_changed().await;
                }
                let idx = this.active_profile_index() as i32;
                let _ = this.sync_manager.pull_all_for_profile(idx);
            });
        }

        let this_net = std::sync::Arc::clone(self);
        tokio::spawn(async move {
            let _ = this_net.network_refresh_status(false).await;
        });
    }

    fn ensure_watchers_started(self: &std::sync::Arc<Self>) {
        let should_start = {
            let Ok(mut g) = self.state.lock() else {
                return;
            };
            if g.runtime_handle.is_none() {
                g.runtime_handle = tokio::runtime::Handle::try_current().ok();
            }
            if g.watchers_started {
                false
            } else {
                g.watchers_started = true;
                true
            }
        };
        if !should_start {
            return;
        }

        // Sync status -> UI event
        let mut sync_rx = self.sync_manager.subscribe_status();
        let this_sync = std::sync::Arc::clone(self);
        tokio::spawn(async move {
            while let Ok(ev) = sync_rx.recv().await {
                let full_done = matches!(ev.scope, nuvio_cloud::SyncScope::Full)
                    && !ev.refreshing
                    && ev.last_ok;
                let activity_done = matches!(ev.scope, nuvio_cloud::SyncScope::Activity)
                    && !ev.refreshing
                    && ev.last_ok;
                let synced_profile = i64::from(ev.profile_id);
                let net = network_condition_to_str(this_sync.network_status.condition());
                let dto = sync_event_to_dto(ev, net);
                if let Ok(mut slot) = this_sync.last_sync_status.lock() {
                    *slot = dto.clone();
                }
                if activity_done {
                    this_sync.invalidate_home_cache();
                }
                if full_done {
                    this_sync.addon_repo.clear_hydration_backoff();
                    this_sync.invalidate_cw_enrichment_cache();
                    this_sync.invalidate_home_cache();
                    let hydrate_facade = std::sync::Arc::clone(&this_sync);
                    tokio::spawn(async move {
                        if hydrate_facade
                            .addon_repo
                            .hydrate_missing_manifests(synced_profile)
                            .await
                            > 0
                        {
                            hydrate_facade.invalidate_home_cache();
                        }
                    });
                    let active_idx = this_sync.active_profile_index();
                    let storage = this_sync.storage.clone();
                    if let Ok((theme, tmdb_settings)) =
                        run_blocking("post_full_sync_reload", move || {
                            let theme = load_theme_for_profile_sync(&storage, active_idx)
                                .unwrap_or_default();
                            let tmdb = TmdbSettings::load(&storage, active_idx).unwrap_or_default();
                            Ok((theme, tmdb))
                        })
                        .await
                    {
                        this_sync.tmdb_client.update_settings(tmdb_settings);
                        this_sync.mdblist_ratings.clear_cache();
                        this_sync.host.emit_event(AppEvent::ThemeChanged {
                            theme: theme.theme_id,
                            amoled: theme.amoled,
                        });
                    }
                }
                this_sync
                    .host
                    .emit_event(AppEvent::SyncStatus { status: dto });
            }
        });

        // Network condition -> UI event
        let mut net_rx = self.network_status.subscribe();
        let this_net = std::sync::Arc::clone(self);
        tokio::spawn(async move {
            while net_rx.changed().await.is_ok() {
                let cond = network_condition_to_str(*net_rx.borrow()).to_owned();
                if let Ok(mut slot) = this_net.last_sync_status.lock() {
                    slot.network_condition = cond.clone();
                }
                this_net
                    .host
                    .emit_event(AppEvent::NetworkChanged { condition: cond });
            }
        });

        // Auth state transitions -> UI event
        let mut auth_rx = self.auth_repo.subscribe_state();
        let this_auth = std::sync::Arc::clone(self);
        tokio::spawn(async move {
            while auth_rx.changed().await.is_ok() {
                let dto = this_auth.current_auth_dto().await;
                this_auth.emit_auth_changed(dto);
            }
        });

        // Hardened AuthInvalidated cleanup
        let mut evt_rx = self.auth_repo.subscribe_events();
        let this_evt = std::sync::Arc::clone(self);
        tokio::spawn(async move {
            while let Ok(ev) = evt_rx.recv().await {
                if matches!(ev, AuthEvent::AuthInvalidated { .. }) {
                    this_evt.sync_manager.cancel_account_sync().await;
                    let _ = this_evt.member_access_repo.clear_local_state().await;
                    let _ = this_evt.avatar_repo.invalidate().await;
                    let _ = this_evt.profile_bg_repo.invalidate().await;
                    let dto = this_evt.current_auth_dto().await;
                    this_evt.emit_auth_changed(dto);
                }
            }
        });
    }

    /// Foreground hook triggered on main window `Focused(true)`.
    /// Throttles device registration (15m monotonic), network probe, and sync activity pull (2.5s / 2m).
    pub fn on_window_focused(self: &std::sync::Arc<Self>) {
        if !self.claim_focus_refresh_slot() {
            return;
        }
        let this = std::sync::Arc::clone(self);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                this.run_foreground_refresh().await;
            });
        }
    }

    /// Async foreground entry point for UI threads outside an entered Tokio context
    /// (e.g., Win32 `WindowEvent::Focused(true)` dispatched via `tauri::async_runtime::spawn`).
    pub async fn run_foreground_refresh_throttled(self: &std::sync::Arc<Self>) {
        if !self.claim_focus_refresh_slot() {
            return;
        }
        self.run_foreground_refresh().await;
    }

    fn claim_focus_refresh_slot(&self) -> bool {
        let Ok(mut g) = self.state.lock() else {
            return false;
        };
        if g.last_focus_refresh
            .is_some_and(|t| t.elapsed() < FOCUS_THROTTLE)
        {
            false
        } else {
            g.last_focus_refresh = Some(Instant::now());
            true
        }
    }

    pub async fn run_foreground_refresh(self: &std::sync::Arc<Self>) {
        let _ = self.network_refresh_status(false).await;
        if let AuthState::Authenticated {
            user_id,
            is_anonymous: false,
            ..
        } = self.auth_repo.state()
        {
            let meta = DeviceClientMetadata::current_desktop();
            let _ = self
                .device_registration
                .register_if_authenticated(false, &meta)
                .await;
            let _ = self.member_access_repo.refresh_if_stale(&user_id).await;
            let active_idx = self.active_profile_index() as i32;
            self.sync_manager.request_foreground_pull(active_idx, false);
        }
    }

    // ---- Auth & Server (15 commands) ----

    pub async fn auth_get_state(&self) -> AuthStateDto {
        self.current_auth_dto().await
    }

    pub async fn member_get_access(&self) -> MemberAccessDto {
        if !self.auth_repo.state().is_registered_authenticated() {
            return MemberAccessDto::default();
        }
        member_access_to_dto(&self.member_access_repo.access().await)
    }

    pub async fn auth_sign_in_email(
        &self,
        email: &str,
        password: &str,
    ) -> Result<AuthStateDto, AppError> {
        self.auth_repo
            .sign_in_with_email(email, password)
            .await
            .map_err(AppError::from)?;
        self.post_sign_in_refresh().await;
        Ok(self.current_auth_dto().await)
    }

    pub async fn auth_sign_up_email(
        &self,
        email: &str,
        password: &str,
    ) -> Result<AuthStateDto, AppError> {
        let session = self
            .auth_repo
            .sign_up_with_email(email, password)
            .await
            .map_err(AppError::from)?;
        if session.is_some() {
            self.post_sign_in_refresh().await;
        }
        Ok(self.current_auth_dto().await)
    }

    pub async fn auth_sign_in_offline_guest(&self) -> Result<AuthStateDto, AppError> {
        self.auth_repo.sign_in_anonymously().await?;
        let _ = self.profile_repo.load_cached().await;
        let dto = self.current_auth_dto().await;
        self.emit_auth_changed(dto.clone());
        self.emit_profiles_changed().await;
        Ok(dto)
    }

    pub async fn auth_sign_out(&self) -> Result<AuthStateDto, AppError> {
        self.sync_manager.cancel_account_sync().await;
        self.pause_and_stop_engines().await;
        let _ = self.member_access_repo.clear_local_state().await;
        let _ = self.avatar_repo.invalidate().await;
        let _ = self.profile_bg_repo.invalidate().await;
        self.auth_repo.sign_out().await?;
        self.clear_in_memory_caches_after_wipe();
        let _ = self.profile_repo.load_cached().await;
        self.emit_post_wipe_events();
        Ok(self.current_auth_dto().await)
    }

    pub async fn auth_delete_account(&self) -> Result<AuthStateDto, AppError> {
        if !AppFeaturePolicy::desktop().account_deletion_enabled {
            return Err(AppError::InvalidArgument(
                "account deletion is disabled on desktop".to_owned(),
            ));
        }
        self.sync_manager.cancel_account_sync().await;
        self.pause_and_stop_engines().await;
        let _ = self.member_access_repo.clear_local_state().await;
        let _ = self.avatar_repo.invalidate().await;
        let _ = self.profile_bg_repo.invalidate().await;
        self.auth_repo.delete_account().await?;
        self.clear_in_memory_caches_after_wipe();
        let _ = self.profile_repo.load_cached().await;
        self.emit_post_wipe_events();
        Ok(self.current_auth_dto().await)
    }

    pub async fn auth_dismiss_signed_out_notice(&self) -> Result<(), AppError> {
        let storage = self.storage.clone();
        run_blocking("dismiss_signed_out_notice", move || {
            let mut flags = load_auth_flags_sync(&storage);
            flags.signed_out_notice = false;
            storage.set_kv(nuvio_cloud::AUTH_FLAGS_KV_KEY, &serde_json::to_string(&flags)?)
        })
        .await?;
        self.auth_repo.clear_error();
        let dto = self.current_auth_dto().await;
        self.emit_auth_changed(dto);
        Ok(())
    }

    pub async fn auth_device_link_start(&self) -> Result<DeviceLinkSessionDto, AppError> {
        let cfg = self.supabase.server_config().await;
        self.supabase
            .validate_configured()
            .await
            .map_err(|e| AppError::InvalidArgument(e.to_string()))?;
        if !cfg.capabilities.tv_login {
            return Err(AppError::InvalidArgument(
                "Device-link sign-in is disabled on this server.".to_owned(),
            ));
        }

        let nonce = generate_uuid_v4();
        let redirect_url = cfg.device_link_redirect_url();
        let device_name = DeviceClientMetadata::current_desktop().device_name;
        let started = self
            .supabase
            .rpc_start_device_login_session(&nonce, &redirect_url, &device_name)
            .await
            .map_err(AppError::from)?
            .into_iter()
            .next()
            .filter(|s| {
                !s.device_code.trim().is_empty()
                    && !s.user_code.trim().is_empty()
                    && !s.verification_uri_complete.trim().is_empty()
            })
            .ok_or_else(|| {
                AppError::Platform("Device-link session response was incomplete.".to_owned())
            })?;

        let formatted_code = format_device_link_code(&started.user_code);
        let qr_svg = render_qr_svg(&started.verification_uri_complete)?;
        let poll_interval_seconds = (started.poll_interval_seconds.max(1) as u64).clamp(2, 10);

        let now = Instant::now();
        self.insert_device_link_session(
            started.device_code.clone(),
            DeviceLinkPending {
                nonce,
                consecutive_failures: 0,
                attempts: 0,
                created_at: now,
            },
            now,
        )?;

        Ok(DeviceLinkSessionDto {
            device_code: started.device_code,
            user_code: started.user_code,
            formatted_code,
            verification_uri_complete: started.verification_uri_complete,
            qr_svg,
            poll_interval_seconds,
        })
    }

    pub async fn auth_device_link_poll(
        &self,
        device_code: &str,
    ) -> Result<DeviceLinkPollDto, AppError> {
        let code = device_code.trim().to_owned();
        let (nonce, attempts) = {
            let mut sessions = self
                .device_link_sessions
                .lock()
                .map_err(|_| AppError::Platform("device-link mutex poisoned".to_owned()))?;
            let Some(entry) = sessions.get_mut(&code) else {
                return Ok(DeviceLinkPollDto {
                    status: "expired".to_owned(),
                    message: Some("No active device-link session.".to_owned()),
                    auth: None,
                });
            };
            if entry.created_at.elapsed() >= crate::facade::DEVICE_LINK_SESSION_TTL {
                sessions.remove(&code);
                return Ok(DeviceLinkPollDto {
                    status: "expired".to_owned(),
                    message: Some("Device-link session expired.".to_owned()),
                    auth: None,
                });
            }
            entry.attempts = entry.attempts.saturating_add(1);
            if entry.attempts > DEVICE_LINK_MAX_POLL_ATTEMPTS {
                sessions.remove(&code);
                return Ok(DeviceLinkPollDto {
                    status: "expired".to_owned(),
                    message: Some("Device-link session expired.".to_owned()),
                    auth: None,
                });
            }
            (entry.nonce.clone(), entry.attempts)
        };

        let _ = attempts;
        let poll_res = self
            .supabase
            .rpc_poll_tv_login_session(&code, &nonce)
            .await;

        let item = match poll_res {
            Ok(items) => {
                if let Ok(mut sessions) = self.device_link_sessions.lock()
                    && let Some(entry) = sessions.get_mut(&code)
                {
                    entry.consecutive_failures = 0;
                }
                match items.into_iter().next() {
                    Some(i) => i,
                    None => {
                        self.auth_device_link_cancel(&code)?;
                        return Ok(DeviceLinkPollDto {
                            status: "failed".to_owned(),
                            message: Some("Empty poll response.".to_owned()),
                            auth: None,
                        });
                    }
                }
            }
            Err(err) => {
                let reached_limit = {
                    let mut sessions = self
                        .device_link_sessions
                        .lock()
                        .map_err(|_| AppError::Platform("device-link mutex poisoned".to_owned()))?;
                    if let Some(entry) = sessions.get_mut(&code) {
                        entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
                        if entry.consecutive_failures >= DEVICE_LINK_MAX_CONSECUTIVE_FAILURES {
                            sessions.remove(&code);
                            true
                        } else {
                            false
                        }
                    } else {
                        true
                    }
                };
                return Ok(DeviceLinkPollDto {
                    status: if reached_limit { "failed" } else { "pending" }.to_owned(),
                    message: Some(err.to_string()),
                    auth: None,
                });
            }
        };

        match item.status.trim().to_ascii_lowercase().as_str() {
            "pending" => Ok(DeviceLinkPollDto {
                status: "pending".to_owned(),
                message: None,
                auth: None,
            }),
            "approved" => {
                self.auth_device_link_cancel(&code)?;
                let exchanged = self
                    .supabase
                    .exchange_tv_login(&code, &nonce)
                    .await
                    .map_err(AppError::from)?;
                let expires_in = exchanged.expires_in.filter(|&e| e > 0).ok_or_else(|| {
                    AppError::Auth("Device-link exchange returned invalid expires_in.".to_owned())
                })?;
                let user = match exchanged.user {
                    Some(u) => u,
                    None => self
                        .supabase
                        .auth_get_user(Some(&exchanged.access_token))
                        .await
                        .map_err(AppError::from)?,
                };
                let session = nuvio_cloud::AuthSession {
                    access_token: exchanged.access_token,
                    refresh_token: exchanged.refresh_token,
                    token_type: exchanged
                        .token_type
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "bearer".to_owned()),
                    expires_in,
                    expires_at: None,
                    user,
                };
                self.auth_repo.import_session(session).await?;
                self.post_sign_in_refresh().await;
                let auth_dto = self.current_auth_dto().await;
                Ok(DeviceLinkPollDto {
                    status: "approved".to_owned(),
                    message: None,
                    auth: Some(auth_dto),
                })
            }
            "expired" => {
                self.auth_device_link_cancel(&code)?;
                Ok(DeviceLinkPollDto {
                    status: "expired".to_owned(),
                    message: Some("Device-link code expired.".to_owned()),
                    auth: None,
                })
            }
            _ => {
                self.auth_device_link_cancel(&code)?;
                Ok(DeviceLinkPollDto {
                    status: "failed".to_owned(),
                    message: Some("Device-link authorization failed.".to_owned()),
                    auth: None,
                })
            }
        }
    }

    pub fn auth_device_link_cancel(&self, device_code: &str) -> Result<(), AppError> {
        let mut sessions = self
            .device_link_sessions
            .lock()
            .map_err(|_| AppError::Platform("device-link mutex poisoned".to_owned()))?;
        sessions.remove(device_code.trim());
        Ok(())
    }

    pub async fn server_get_status(&self) -> ServerStatusDto {
        let cfg = self.supabase.server_config().await;
        server_status_dto(&cfg, self.server_store.official())
    }

    pub async fn server_discover(&self, url: &str) -> Result<DiscoveredServerDto, AppError> {
        if !AppFeaturePolicy::desktop().custom_server_connections_enabled {
            return Err(AppError::InvalidArgument(
                "custom server connections are disabled by policy".to_owned(),
            ));
        }
        let discovery_url =
            build_discovery_url(url).map_err(|e| AppError::InvalidArgument(e.message))?;
        nuvio_core::validate_url_for_ssrf(&discovery_url, false)?;
        let service = ServerDiscoveryService::new(&self.server_store.official().backend_url);
        let cfg = service
            .discover(url)
            .await
            .map_err(|e| AppError::InvalidArgument(e.message))?;
        let hint = mask_hint(&cfg.publishable_key).unwrap_or_default();
        let is_public_host = cfg.is_public_host();
        Ok(DiscoveredServerDto {
            version: 1,
            service: "nuvio".to_owned(),
            self_hosted: true,
            backend_url: cfg.backend_url,
            publishable_key: cfg.publishable_key,
            publishable_key_hint: hint,
            capabilities: ServerCapabilitiesDto {
                email_password_auth: cfg.capabilities.email_password_auth,
                tv_login: cfg.capabilities.tv_login,
                watch_party: cfg.capabilities.watch_party,
            },
            discovery_url: cfg.discovery_url.unwrap_or_default(),
            is_public_host,
        })
    }

    pub async fn server_use_custom(
        &self,
        config: DiscoveredServerDto,
    ) -> Result<ServerStatusDto, AppError> {
        if !AppFeaturePolicy::desktop().custom_server_connections_enabled {
            return Err(AppError::InvalidArgument(
                "custom server connections are disabled by policy".to_owned(),
            ));
        }
        let normalized_url = config.backend_url.trim().trim_end_matches('/').to_owned();
        if normalized_url.is_empty() || config.publishable_key.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "Custom server backend_url and publishable_key are required.".to_owned(),
            ));
        }
        if !config.capabilities.email_password_auth {
            return Err(AppError::InvalidArgument(
                "Custom server must support email_password_auth.".to_owned(),
            ));
        }
        // Re-validate URL cleanliness & prevent overriding official backend as custom.
        let _ = build_discovery_url(&normalized_url)
            .map_err(|e| AppError::InvalidArgument(e.message))?;
        nuvio_core::validate_url_for_ssrf(&normalized_url, false)?;
        if is_official_url(&normalized_url, &self.server_store.official().backend_url) {
            return Err(AppError::InvalidArgument(
                "Official Nuvio server cannot be saved as a custom server.".to_owned(),
            ));
        }
        let server_cfg = ServerConfiguration {
            backend_url: normalized_url,
            publishable_key: config.publishable_key.trim().to_owned(),
            capabilities: ServerCapabilities {
                email_password_auth: config.capabilities.email_password_auth,
                tv_login: config.capabilities.tv_login,
                watch_party: config.capabilities.watch_party,
            },
            is_custom: true,
            discovery_url: (!config.discovery_url.trim().is_empty())
                .then(|| config.discovery_url.trim().to_owned()),
            fallback_backend_url: None,
        };
        self.apply_server_switch(Some(server_cfg)).await
    }

    pub async fn server_use_official(&self) -> Result<ServerStatusDto, AppError> {
        self.apply_server_switch(None).await
    }

    async fn apply_server_switch(
        &self,
        custom: Option<ServerConfiguration>,
    ) -> Result<ServerStatusDto, AppError> {
        // Validate new server configuration BEFORE deleting any local state.
        if let Some(ref cfg) = custom {
            if cfg.backend_url.trim().is_empty() || cfg.publishable_key.trim().is_empty() {
                return Err(AppError::InvalidArgument(
                    "Custom server backend_url and publishable_key are required.".to_owned(),
                ));
            }
            if !cfg.capabilities.email_password_auth {
                return Err(AppError::InvalidArgument(
                    "Custom server must support email_password_auth.".to_owned(),
                ));
            }
            let _ = build_discovery_url(&cfg.backend_url)
                .map_err(|e| AppError::InvalidArgument(e.message))?;
            nuvio_core::validate_url_for_ssrf(&cfg.backend_url, false)?;
            if is_official_url(&cfg.backend_url, &self.server_store.official().backend_url) {
                return Err(AppError::InvalidArgument(
                    "Official Nuvio server cannot be saved as a custom server.".to_owned(),
                ));
            }
        }

        let _switch_guard = self.profile_switch_mutex.lock().await;
        let _ = self.party_leave().await;
        self.sync_manager.gate().cancel();
        self.sync_manager.stop_periodic_nuvio_sync_pull();

        // Switch server configuration first so failures leave local state intact.
        let next_cfg = self.auth_repo.switch_server(custom).await?;
        self.sync_manager.cancel_account_sync().await;
        let _ = self
            .profile_repo
            .switch_to_profile(DEFAULT_PROFILE_INDEX as i32)
            .await;
        let _ = self.member_access_repo.clear_local_state().await;
        let _ = self.avatar_repo.invalidate().await;
        let _ = self.profile_bg_repo.invalidate().await;

        let storage = self.storage.clone();
        let member_assets_dir = self.member_assets_cache_dir();
        let preserved_sound = run_blocking("server_switch_wipe", move || {
            storage.with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                tx.execute_batch(
                    "DELETE FROM profile_settings;
                     DELETE FROM addons;
                     DELETE FROM plugins;
                     DELETE FROM plugin_scrapers;
                     DELETE FROM library_items;
                     DELETE FROM watch_progress;
                     DELETE FROM watched_items;
                     DELETE FROM sync_cursors;
                     DELETE FROM collections;
                     DELETE FROM calendar_series;
                     DELETE FROM media_servers;
                     DELETE FROM local_caches;
                     DELETE FROM profiles;",
                )?;
                tx.execute(
                    "INSERT INTO profiles (profile_index, id, name, avatar_color_hex)
                     VALUES (?1, ?2, ?3, ?4)",
                    (
                        DEFAULT_PROFILE_INDEX,
                        DEFAULT_PROFILE_ID,
                        DEFAULT_PROFILE_NAME,
                        DEFAULT_PROFILE_COLOR_HEX,
                    ),
                )?;
                tx.execute(
                    "DELETE FROM kv_global
                     WHERE key NOT IN (
                         'server_configuration',
                         'window_state',
                         'app_icon',
                         'selected_app_language',
                         'desktop_tray',
                         'launch_intro_enabled',
                         'legacy_import_v1'
                     )
                     AND key NOT LIKE 'controller_%'",
                    [],
                )?;
                tx.commit()?;
                Ok(())
            })?;

            for key in storage.vault().list_keys()? {
                if is_account_or_profile_secret_key(&key) {
                    storage.vault().delete_secret(&key)?;
                }
            }

            if member_assets_dir.exists() {
                let _ = std::fs::remove_dir_all(&member_assets_dir);
            }

            Ok(load_shell_prefs_for_profile_sync(&storage, DEFAULT_PROFILE_INDEX)
                .map(|p| p.controller_sound)
                .unwrap_or(true))
        })
        .await?;

        self.clear_in_memory_caches_after_wipe();
        if let Some(ref sfx) = self.sfx {
            sfx.set_enabled(preserved_sound);
        }
        *self.startup_hydrated.lock().await = false;
        self.hydrate_local_startup_state().await;

        let auth_dto = self.current_auth_dto().await;
        self.emit_auth_changed(auth_dto);
        self.emit_profiles_changed().await;
        self.host.emit_event(AppEvent::ProfileSwitched {
            active_profile_index: DEFAULT_PROFILE_INDEX,
        });
        self.host.emit_event(AppEvent::ThemeChanged {
            theme: crate::DEFAULT_THEME_ID.to_owned(),
            amoled: false,
        });
        let net_cond = network_condition_to_str(self.network_status.condition()).to_owned();
        self.host.emit_event(AppEvent::NetworkChanged {
            condition: net_cond,
        });

        let status = server_status_dto(&next_cfg, self.server_store.official());
        Ok(status)
    }

    pub async fn network_refresh_status(&self, force: bool) -> String {
        let cfg = self.supabase.server_config().await;
        let cond = if cfg.backend_url.trim().is_empty() {
            NetworkCondition::Unknown
        } else {
            self.network_status
                .refresh(&cfg.endpoint_config(), &cfg.publishable_key, !force)
                .await
        };
        let cond_str = network_condition_to_str(cond).to_owned();
        if let Ok(mut slot) = self.last_sync_status.lock() {
            slot.network_condition = cond_str.clone();
        }
        self.host.emit_event(AppEvent::NetworkChanged {
            condition: cond_str.clone(),
        });
        cond_str
    }

    async fn post_sign_in_refresh(&self) {
        if let AuthState::Authenticated {
            user_id,
            is_anonymous: false,
            ..
        } = self.auth_repo.state()
        {
            let meta = DeviceClientMetadata::current_desktop();
            let _ = self
                .device_registration
                .register_if_authenticated(true, &meta)
                .await;
            let _ = self.profile_repo.pull_profiles().await;
            let access = self.member_access_repo.refresh(&user_id).await;
            if access
                .entitlements
                .includes(CosmeticEntitlement::ProfileBackgrounds)
            {
                let _ = self
                    .profile_bg_repo
                    .fetch_catalog(&access.entitlements)
                    .await;
            }
            let requested_active = self.profile_repo.active_profile_index() as i64;
            let storage = self.storage.clone();
            let resolved_active = run_blocking("reconcile_active_after_signin", move || {
                if profile_exists_sync(&storage, requested_active)? {
                    return Ok(requested_active);
                }
                let list = list_profiles_sync(&storage)?;
                Ok(list
                    .first()
                    .map(|p| p.profile_index)
                    .unwrap_or(DEFAULT_PROFILE_INDEX))
            })
            .await
            .unwrap_or(DEFAULT_PROFILE_INDEX);
            if resolved_active != requested_active {
                let _ = self
                    .profile_repo
                    .switch_to_profile(resolved_active as i32)
                    .await;
            }
            let storage = self.storage.clone();
            let _ = run_blocking("save_active_after_signin", move || {
                storage.set_kv(KV_ACTIVE_PROFILE_INDEX_KEY, &resolved_active.to_string())
            })
            .await;
            if let Ok(mut g) = self.state.lock() {
                g.active_profile_index = resolved_active;
            }
            self.emit_profiles_changed().await;
            let _ = self.sync_manager.pull_all_for_profile(resolved_active as i32);
        }
        let dto = self.current_auth_dto().await;
        self.emit_auth_changed(dto);
    }

    // ---- Profiles & PIN (12 commands + async switch/wipe) ----

    pub async fn profile_list(&self) -> Result<Vec<ProfileSummary>, AppError> {
        let storage = self.storage.clone();
        run_blocking("profile_list", move || list_profiles_sync(&storage)).await
    }

    pub async fn profile_create(
        &self,
        input: ProfileCreateInput,
    ) -> Result<ProfileSummary, AppError> {
        let name = validate_profile_name(&input.name)?;
        let color = validate_hex_rgb(&input.avatar_color_hex)?;
        let avatar_url = validate_optional_url(input.avatar_url.as_deref(), "avatar_url")?;
        let avatar_id = input.avatar_id.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());

        let existing_indices: Vec<i64> = self
            .profile_list()
            .await?
            .into_iter()
            .map(|p| p.profile_index)
            .collect();

        match self
            .profile_repo
            .create_profile(
                &name,
                &color,
                avatar_id,
                avatar_url,
                input.uses_primary_addons.unwrap_or(false),
                input.uses_primary_plugins.unwrap_or(false),
            )
            .await
        {
            ProfileCreationResult::Created => {
                let updated = self.profile_list().await?;
                let created = updated
                    .iter()
                    .find(|p| !existing_indices.contains(&p.profile_index))
                    .or_else(|| updated.last())
                    .cloned()
                    .ok_or_else(|| AppError::Platform("created profile missing from storage".to_owned()))?;
                self.host.emit_event(AppEvent::ProfilesChanged {
                    profiles: updated,
                    active_profile_index: self.active_profile_index(),
                });
                Ok(created)
            }
            ProfileCreationResult::LimitReached => Err(AppError::InvalidArgument(
                "Maximum of 6 profiles reached.".to_owned(),
            )),
            ProfileCreationResult::SignInRequired => Err(AppError::Auth(
                "Sign in or continue as guest to create profiles.".to_owned(),
            )),
            ProfileCreationResult::Failed => Err(AppError::Platform(
                "Failed to create profile.".to_owned(),
            )),
        }
    }

    pub async fn profile_update(
        &self,
        input: ProfileUpdateInput,
    ) -> Result<ProfileSummary, AppError> {
        if !(1..=6).contains(&input.profile_index) {
            return Err(AppError::InvalidArgument(format!(
                "profile_index must be 1..=6, got {}",
                input.profile_index
            )));
        }
        let name = validate_profile_name(&input.name)?;
        let color = validate_hex_rgb(&input.avatar_color_hex)?;
        let avatar_url = validate_optional_url(input.avatar_url.as_deref(), "avatar_url")?;
        let bg_url = validate_optional_url(
            input.profile_background_url.as_deref(),
            "profile_background_url",
        )?;
        let avatar_id = input.avatar_id.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        let bg_id = input
            .profile_background_id
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());

        let current_profiles = self.profile_list().await?;
        let current = current_profiles
            .iter()
            .find(|p| p.profile_index == input.profile_index)
            .cloned()
            .ok_or_else(|| {
                AppError::InvalidArgument(format!(
                    "profile index {} does not exist",
                    input.profile_index
                ))
            })?;

        if current.pin_enabled && !self.is_profile_unlocked(input.profile_index) {
            return Err(AppError::InvalidArgument(
                "PIN verification is required before editing a locked profile.".to_owned(),
            ));
        }

        if bg_id.is_some() || bg_url.is_some() {
            let changing_bg = bg_id != current.profile_background_id
                || bg_url != current.profile_background_url;
            if changing_bg {
                let access = self.member_access_repo.access().await;
                if !access
                    .entitlements
                    .includes(CosmeticEntitlement::ProfileBackgrounds)
                {
                    return Err(AppError::InvalidArgument(
                        "Profile backgrounds require a supporter entitlement.".to_owned(),
                    ));
                }
            }
        }

        // Ensure ProfileRepository in-memory list is hydrated before update_profile.
        if self.profile_repo.state().await.profiles.is_empty() {
            let _ = self.profile_repo.load_cached().await;
        }

        let prev_uses_primary = current.uses_primary_addons;
        let payload = ProfilePushPayload {
            profile_index: input.profile_index as i32,
            name,
            avatar_color_hex: color,
            uses_primary_addons: input
                .uses_primary_addons
                .unwrap_or(current.uses_primary_addons),
            uses_primary_plugins: input
                .uses_primary_plugins
                .unwrap_or(current.uses_primary_plugins),
            avatar_id,
            avatar_url,
            profile_background_id: bg_id,
            profile_background_url: bg_url,
        };
        let next_uses_primary = payload.uses_primary_addons;
        self.profile_repo
            .update_profile(payload)
            .await
            .map_err(AppError::from)?;
        if prev_uses_primary != next_uses_primary {
            self.invalidate_cw_enrichment_cache();
            self.invalidate_home_cache();
        }

        let updated = self.profile_list().await?;
        let found = updated
            .iter()
            .find(|p| p.profile_index == input.profile_index)
            .cloned()
            .ok_or_else(|| AppError::Platform("updated profile missing from storage".to_owned()))?;
        self.host.emit_event(AppEvent::ProfilesChanged {
            profiles: updated,
            active_profile_index: self.active_profile_index(),
        });
        Ok(found)
    }

    pub async fn profile_delete(
        self: &std::sync::Arc<Self>,
        index: i64,
    ) -> Result<Vec<ProfileSummary>, AppError> {
        if index == DEFAULT_PROFILE_INDEX {
            return Err(AppError::InvalidArgument(
                "Primary profile (1) cannot be deleted.".to_owned(),
            ));
        }
        let current = self.profile_list().await?;
        let target = current.iter().find(|p| p.profile_index == index);
        if current.len() <= 1 || target.is_none() {
            return Err(AppError::InvalidArgument(format!(
                "profile index {index} cannot be deleted"
            )));
        }
        if target.is_some_and(|p| p.pin_enabled) && !self.is_profile_unlocked(index) {
            return Err(AppError::InvalidArgument(
                "PIN verification is required before deleting a locked profile.".to_owned(),
            ));
        }
        if self.active_profile_index() == index
            && let Some(fallback) = current
                .iter()
                .filter(|p| p.profile_index != index)
                .find(|p| !p.pin_enabled || self.is_profile_unlocked(p.profile_index))
                .or_else(|| current.iter().find(|p| p.profile_index != index))
            && fallback.pin_enabled
            && !self.is_profile_unlocked(fallback.profile_index)
        {
            return Err(AppError::Auth(format!(
                "PIN verification is required for fallback profile {}.",
                fallback.profile_index
            )));
        }
        if self.profile_repo.state().await.profiles.is_empty() {
            let _ = self.profile_repo.load_cached().await;
        }

        self.profile_repo
            .delete_profile(index as i32)
            .await
            .map_err(AppError::from)?;

        let updated = self.profile_list().await?;
        if self.active_profile_index() == index
            && let Some(fallback) = updated
                .iter()
                .find(|p| !p.pin_enabled || self.is_profile_unlocked(p.profile_index))
                .or_else(|| updated.first())
        {
            if fallback.pin_enabled && !self.is_profile_unlocked(fallback.profile_index) {
                self.host.emit_event(AppEvent::ProfilesChanged {
                    profiles: updated.clone(),
                    active_profile_index: self.active_profile_index(),
                });
                return Err(AppError::Auth(format!(
                    "PIN verification is required for fallback profile {}.",
                    fallback.profile_index
                )));
            }
            let _ = self.switch_profile_async(fallback.profile_index).await;
        }
        self.host.emit_event(AppEvent::ProfilesChanged {
            profiles: updated.clone(),
            active_profile_index: self.active_profile_index(),
        });
        Ok(updated)
    }

    pub async fn profile_preload(&self, index: i64) -> Result<(), AppError> {
        if !(1..=6).contains(&index) {
            return Err(AppError::InvalidArgument(format!(
                "profile_index must be 1..=6, got {index}"
            )));
        }
        let storage = self.storage.clone();
        let warm = run_blocking("profile_preload", move || {
            Ok(ProfileWarmData {
                theme: load_theme_for_profile_sync(&storage, index)?,
                shell_prefs: load_shell_prefs_for_profile_sync(&storage, index)?,
                tmdb_settings: TmdbSettings::load(&storage, index).unwrap_or_default(),
            })
        })
        .await?;
        self.profile_preload.put(index as i32, warm);
        Ok(())
    }

    pub async fn profile_set_remember_last(&self, enabled: bool) -> Result<bool, AppError> {
        if self.profile_repo.state().await.profiles.is_empty() {
            let _ = self.profile_repo.load_cached().await;
        }
        self.profile_repo
            .set_remember_last_profile_enabled(enabled)
            .await?;
        Ok(enabled)
    }

    pub async fn profile_verify_pin(
        &self,
        index: i64,
        pin: &str,
    ) -> Result<PinVerifyResultDto, AppError> {
        let valid_pin = validate_pin_format(pin)?;
        if self.profile_repo.state().await.profiles.is_empty() {
            let _ = self.profile_repo.load_cached().await;
        }
        if !self.auth_repo.state().is_registered_authenticated() {
            if let Some(locked) = self.offline_pin_lockout(index).await {
                self.set_profile_unlocked(index, false);
                return Ok(locked);
            }
            let res = self
                .profile_repo
                .verify_pin_locally(index as i32, &valid_pin)
                .await;
            self.set_profile_unlocked(index, res.unlocked);
            return Ok(PinVerifyResultDto {
                unlocked: res.unlocked,
                retry_after_seconds: res.retry_after_seconds.max(0) as u64,
                message: res.message,
                verified_offline: true,
            });
        }

        match self
            .supabase
            .rpc_verify_profile_pin(index as i32, &valid_pin)
            .await
        {
            Ok(res) => {
                self.set_profile_unlocked(index, res.unlocked);
                if res.unlocked {
                    let _ = self.profile_repo.pull_profiles().await;
                    let _ = self
                        .profile_repo
                        .remember_verified_pin(index as i32, &valid_pin)
                        .await;
                }
                Ok(PinVerifyResultDto {
                    unlocked: res.unlocked,
                    retry_after_seconds: res.retry_after_seconds.max(0) as u64,
                    message: res.message,
                    verified_offline: false,
                })
            }
            // Fall back to offline PIN verification ONLY on network/transport errors,
            // never on HTTP 4xx/5xx/401/403/429 server rejections.
            Err(SupabaseError::Network { .. }) => {
                if let Some(locked) = self.offline_pin_lockout(index).await {
                    self.set_profile_unlocked(index, false);
                    return Ok(locked);
                }
                let res = self
                    .profile_repo
                    .verify_pin_locally(index as i32, &valid_pin)
                    .await;
                self.set_profile_unlocked(index, res.unlocked);
                Ok(PinVerifyResultDto {
                    unlocked: res.unlocked,
                    retry_after_seconds: res.retry_after_seconds.max(0) as u64,
                    message: res.message,
                    verified_offline: true,
                })
            }
            Err(err) => {
                self.set_profile_unlocked(index, false);
                Err(AppError::from(err))
            }
        }
    }

    pub async fn profile_set_pin(
        &self,
        index: i64,
        pin: &str,
        current_pin: Option<&str>,
    ) -> Result<PinVerifyResultDto, AppError> {
        let valid_pin = validate_pin_format(pin)?;
        let valid_current = match current_pin.map(str::trim).filter(|s| !s.is_empty()) {
            Some(cp) => Some(validate_pin_format(cp)?),
            None => None,
        };
        let res = self
            .profile_repo
            .set_pin(index as i32, &valid_pin, valid_current.as_deref())
            .await;
        if res.unlocked {
            // Keep the current edit session unlocked so Save/Delete right after setting a PIN succeeds.
            self.set_profile_unlocked(index, true);
            self.emit_profiles_changed().await;
        }
        Ok(PinVerifyResultDto {
            unlocked: res.unlocked,
            retry_after_seconds: res.retry_after_seconds.max(0) as u64,
            message: res.message,
            verified_offline: false,
        })
    }

    pub async fn profile_clear_pin(
        &self,
        index: i64,
        current_pin: Option<&str>,
    ) -> Result<PinVerifyResultDto, AppError> {
        let valid_current = match current_pin.map(str::trim).filter(|s| !s.is_empty()) {
            Some(cp) => Some(validate_pin_format(cp)?),
            None => None,
        };
        let res = self
            .profile_repo
            .clear_pin(index as i32, valid_current.as_deref())
            .await;
        if res.unlocked {
            self.set_profile_unlocked(index, false);
            self.emit_profiles_changed().await;
        }
        Ok(PinVerifyResultDto {
            unlocked: res.unlocked,
            retry_after_seconds: res.retry_after_seconds.max(0) as u64,
            message: res.message,
            verified_offline: false,
        })
    }

    pub async fn profile_clear_pin_with_password(
        &self,
        index: i64,
        account_password: &str,
    ) -> Result<PinVerifyResultDto, AppError> {
        if account_password.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "Account password must not be empty.".to_owned(),
            ));
        }
        self.profile_repo
            .clear_pin_with_password(index as i32, account_password)
            .await
            .map_err(AppError::from)?;
        self.set_profile_unlocked(index, false);
        self.emit_profiles_changed().await;
        Ok(PinVerifyResultDto {
            unlocked: true,
            retry_after_seconds: 0,
            message: None,
            verified_offline: false,
        })
    }

    pub async fn profile_list_avatars(&self) -> Result<Vec<AvatarCatalogItemDto>, AppError> {
        let is_registered = self.auth_repo.state().is_registered_authenticated();
        let entitlements = if is_registered {
            self.member_access_repo.access().await.entitlements
        } else {
            nuvio_cloud::CosmeticEntitlements::default()
        };
        let items = match self
            .avatar_repo
            .refresh_avatars(&entitlements, false, is_registered)
            .await
        {
            Ok(list) => list,
            Err(err) => {
                let cached = self.avatar_repo.avatars().await;
                if !cached.is_empty() {
                    cached
                } else {
                    return Err(AppError::Network(err.to_string()));
                }
            }
        };
        Ok(items
            .into_iter()
            .map(|item| {
                let image_url = if item.member_only {
                    format!(
                        "membership-profile-avatars/{}",
                        item.storage_path.trim_start_matches('/')
                    )
                } else if item.storage_path.starts_with("https://")
                    || item.storage_path.starts_with("http://")
                {
                    item.storage_path
                } else {
                    format!(
                        "avatars/{}",
                        item.storage_path.trim_start_matches('/')
                    )
                };
                AvatarCatalogItemDto {
                    id: item.id,
                    display_name: item.display_name,
                    category: item.category,
                    image_url,
                    bg_color: item.bg_color,
                    is_member: item.member_only,
                }
            })
            .collect())
    }

    pub async fn profile_list_backgrounds(
        &self,
    ) -> Result<Vec<ProfileBackgroundItemDto>, AppError> {
        let access = self.member_access_repo.access().await;
        if !access
            .entitlements
            .includes(CosmeticEntitlement::ProfileBackgrounds)
        {
            return Ok(Vec::new());
        }
        let _ = self.profile_bg_repo.hydrate_from_cache().await;
        if self.auth_repo.state().is_registered_authenticated()
            && self.profile_bg_repo.catalog().await.is_empty()
        {
            let _ = self
                .profile_bg_repo
                .fetch_catalog(&access.entitlements)
                .await;
        }
        let items = self.profile_bg_repo.catalog().await;
        Ok(items
            .into_iter()
            .map(|item| ProfileBackgroundItemDto {
                id: item.id,
                display_name: item.display_name,
                asset_path: format!(
                    "membership-profile-backgrounds/{}",
                    item.storage_path.trim_start_matches('/')
                ),
                portrait_asset_path: item.portrait_storage_path.map(|p| {
                    format!(
                        "membership-profile-backgrounds/{}",
                        p.trim_start_matches('/')
                    )
                }),
            })
            .collect())
    }

    /// Full ordered `a5` §3.6 profile-switch cascade under `profile_switch_mutex`:
    /// cancels prior sync, bumps `profile_epoch`, resets profile-scoped caches,
    /// calls `ProfileSettingsSync::on_profile_changed` + `ProviderCredentialSync::on_profile_changed`
    /// (suppressing echo pushes!), emits `app:profile` + `app:theme`, and triggers background `Full` sync.
    pub async fn switch_profile_async(
        self: &std::sync::Arc<Self>,
        index: i64,
    ) -> Result<ProfileSwitchResult, AppError> {
        let (result, should_pull) = {
            let _switch_guard = self.profile_switch_mutex.lock().await;

            let storage = self.storage.clone();
            let pin_enabled = run_blocking("profile_check_pin", move || {
                storage.with_conn(|conn| {
                    let mut stmt = conn
                        .prepare("SELECT pin_enabled FROM profiles WHERE profile_index = ?1")?;
                    let mut rows = stmt.query([index])?;
                    match rows.next()? {
                        Some(r) => Ok(Some(r.get::<_, i64>(0)? != 0)),
                        None => Ok(None),
                    }
                })
            })
            .await?;
            let Some(pin_enabled) = pin_enabled else {
                return Err(AppError::InvalidArgument(format!(
                    "profile index {index} does not exist"
                )));
            };
            if pin_enabled && !self.is_profile_unlocked(index) {
                return Err(AppError::Auth("profile PIN required".to_owned()));
            }

            // Cancel active sync tasks BEFORE updating active profile / epoch.
            self.sync_manager.gate().cancel();
            self.sync_manager.stop_periodic_nuvio_sync_pull();

            // Ensure ProfileRepository list is loaded so `has_ever_selected_profile` updates properly.
            if self.profile_repo.state().await.profiles.is_empty() {
                let _ = self.profile_repo.load_cached().await;
            }
            let _epoch = self.profile_repo.switch_to_profile(index as i32).await?;

            // Persist legacy active_profile_index kv and update in-memory slot.
            let storage = self.storage.clone();
            run_blocking("save_active_profile_index", move || {
                storage.set_kv(KV_ACTIVE_PROFILE_INDEX_KEY, &index.to_string())
            })
            .await?;
            if let Ok(mut g) = self.state.lock() {
                g.active_profile_index = index;
            }

            // Consume single-slot warm preload if matching target profile.
            let warm = self.profile_preload.take(index as i32);

            // Reset profile-scoped in-memory metadata/ratings/discovery/stream caches (zero cross-profile bleed!).
            self.mdblist_ratings.clear_cache();
            self.clear_phase34_caches();
            self.clear_phase56_caches_on_profile_switch();
            let (theme, prefs, tmdb_settings) = if let Some(w) = warm {
                (w.theme, w.shell_prefs, w.tmdb_settings)
            } else {
                let storage = self.storage.clone();
                run_blocking("load_switched_profile_prefs", move || {
                    Ok((
                        load_theme_for_profile_sync(&storage, index)?,
                        load_shell_prefs_for_profile_sync(&storage, index)?,
                        TmdbSettings::load(&storage, index).unwrap_or_default(),
                    ))
                })
                .await?
            };
            self.tmdb_client.update_settings(tmdb_settings);

            // Step 9 (`a5` §3.6): suppress echo push across ProfileSettingsSync + ProviderCredentialSync.
            self.sync_manager
                .services()
                .profile_settings
                .on_profile_changed(index as i32)
                .await;

            let registered = self.auth_repo.state().is_registered_authenticated();
            (
                ProfileSwitchResult {
                    active_profile_index: index,
                    theme,
                    nav_bar_style: prefs.nav_bar_style,
                    layout_mode: prefs.layout_mode,
                },
                registered,
            )
        };

        self.host.emit_event(AppEvent::ProfileSwitched {
            active_profile_index: result.active_profile_index,
        });
        self.host.emit_event(AppEvent::ThemeChanged {
            theme: result.theme.theme_id.clone(),
            amoled: result.theme.amoled,
        });

        if should_pull {
            let _ = self.sync_manager.pull_all_for_profile(index as i32);
        }

        Ok(result)
    }

    /// Async full wipe clearing SQLite, Vault, SyncManager tasks + baselines,
    /// AuthRepository, ProfileRepository, MemberAccess, ProfileBackgrounds, and metadata caches.
    pub async fn wipe_local_data_async(&self) -> Result<(), AppError> {
        self.sync_manager.cancel_account_sync().await;
        self.pause_and_stop_engines().await;
        let _ = self.member_access_repo.clear_local_state().await;
        let _ = self.avatar_repo.invalidate().await;
        let _ = self.profile_bg_repo.invalidate().await;
        self.supabase.set_access_token(None).await;
        self.supabase.clear_cached_origin_client_id().await;

        let storage = self.storage.clone();
        run_blocking("wipe_local_data", move || storage.wipe()).await?;
        self.supabase
            .reset_for_server_switch(self.server_store.official().clone())
            .await;

        self.clear_in_memory_caches_after_wipe();
        self.auth_repo.clear_error();
        *self.startup_hydrated.lock().await = false;
        self.hydrate_local_startup_state().await;
        self.emit_post_wipe_events();
        Ok(())
    }

    // ---- Cloud Sync (2 commands) ----

    pub fn sync_get_status(&self) -> SyncStatusDto {
        let net = network_condition_to_str(self.network_status.condition()).to_owned();
        let mut status = self
            .last_sync_status
            .lock()
            .map(|g| g.clone())
            .unwrap_or(SyncStatusDto {
                scope: "full".to_owned(),
                profile_index: self.active_profile_index(),
                refreshing: false,
                last_ok: true,
                last_synced_ms: None,
                error: None,
                network_condition: net.clone(),
            });
        status.network_condition = net;
        status
    }

    pub async fn sync_pull_now(&self, scope: Option<&str>) -> Result<SyncStatusDto, AppError> {
        let parsed_scope = match scope.unwrap_or("full").trim().to_ascii_lowercase().as_str() {
            "full" | "" => SyncScope::Full,
            "activity" => SyncScope::Activity,
            other => {
                return Err(AppError::InvalidArgument(format!(
                    "unsupported sync scope: '{other}'"
                )));
            }
        };
        let profile_index = self.active_profile_index();
        if !self.auth_repo.state().is_registered_authenticated() {
            let status = self.sync_get_status();
            return Ok(status);
        }

        let handle = match parsed_scope {
            SyncScope::Full => self.sync_manager.pull_all_for_profile(profile_index as i32).1,
            SyncScope::Activity => {
                self.sync_manager
                    .request_activity_pull(profile_index as i32, true, true)
                    .1
            }
        };
        if let Some(h) = handle {
            let _ = h.await;
        }
        Ok(self.sync_get_status())
    }

    // ---- Metadata Settings (9 commands) ----

    pub async fn metadata_get_tmdb_settings(&self) -> Result<TmdbSettingsDto, AppError> {
        let idx = self.active_profile_index();
        let storage = self.storage.clone();
        run_blocking("get_tmdb_settings", move || load_tmdb_dto_sync(&storage, idx)).await
    }

    pub async fn metadata_set_tmdb_settings(
        &self,
        patch: TmdbSettingsPatch,
    ) -> Result<TmdbSettingsDto, AppError> {
        let idx = self.active_profile_index();
        let storage = self.storage.clone();
        let (updated_settings, dto) = run_blocking("set_tmdb_settings", move || {
            let mut s = TmdbSettings::load(&storage, idx)?;
            if let Some(v) = patch.enabled {
                s.enabled = v;
            }
            if let Some(lang) = patch.language {
                s.language = normalize_tmdb_language(Some(&lang));
            }
            if let Some(v) = patch.use_trailers {
                s.use_trailers = v;
            }
            if let Some(v) = patch.use_artwork {
                s.use_artwork = v;
            }
            if let Some(v) = patch.use_basic_info {
                s.use_basic_info = v;
            }
            if let Some(v) = patch.use_details {
                s.use_details = v;
            }
            if let Some(v) = patch.use_credits {
                s.use_credits = v;
            }
            if let Some(v) = patch.use_productions {
                s.use_productions = v;
            }
            if let Some(v) = patch.use_networks {
                s.use_networks = v;
            }
            if let Some(v) = patch.use_episodes {
                s.use_episodes = v;
            }
            if let Some(v) = patch.use_season_posters {
                s.use_season_posters = v;
            }
            if let Some(v) = patch.use_more_like_this {
                s.use_more_like_this = v;
            }
            if let Some(v) = patch.use_collections {
                s.use_collections = v;
            }
            s.save(&storage, idx)?;
            let dto = load_tmdb_dto_sync(&storage, idx)?;
            Ok((s, dto))
        })
        .await?;
        self.tmdb_client.update_settings(updated_settings);
        if self.auth_repo.state().is_registered_authenticated() {
            let _ = self
                .sync_manager
                .services()
                .profile_settings
                .schedule_push(idx as i32)
                .await;
        }
        Ok(dto)
    }

    pub async fn metadata_set_tmdb_api_key(&self, api_key: &str) -> Result<TmdbSettingsDto, AppError> {
        let idx = self.active_profile_index();
        let trimmed = api_key.trim().to_owned();
        self.sync_manager
            .services()
            .provider_credentials
            .set_local_credential(idx as i32, PROVIDER_TMDB, &trimmed)
            .await?;
        self.tmdb_client.set_api_key(&trimmed);
        if self.auth_repo.state().is_registered_authenticated() {
            let _ = self
                .sync_manager
                .services()
                .provider_credentials
                .schedule_push(idx as i32)
                .await;
        }
        let storage = self.storage.clone();
        run_blocking("get_tmdb_after_key", move || load_tmdb_dto_sync(&storage, idx)).await
    }

    pub async fn metadata_get_mdblist_settings(&self) -> Result<MdbListSettingsDto, AppError> {
        let idx = self.active_profile_index();
        let storage = self.storage.clone();
        run_blocking("get_mdblist_settings", move || {
            load_mdblist_dto_sync(&storage, idx)
        })
        .await
    }

    pub async fn metadata_set_mdblist_settings(
        &self,
        patch: MdbListSettingsPatch,
    ) -> Result<MdbListSettingsDto, AppError> {
        let idx = self.active_profile_index();
        let storage = self.storage.clone();
        let dto = run_blocking("set_mdblist_settings", move || {
            let mut s = MdbListSettings::load(&storage, idx)?;
            if let Some(v) = patch.enabled {
                s.enabled = v;
            }
            if let Some(v) = patch.show_on_hero {
                s.show_on_hero = v;
            }
            if let Some(order) = patch.rating_order {
                s.rating_order = normalize_mdblist_rating_order(&order);
            }
            if let Some(providers) = patch.enabled_providers {
                let normalized: Vec<String> = providers
                    .into_iter()
                    .map(|p| p.trim().to_ascii_lowercase())
                    .filter(|p| ALL_MDBLIST_PROVIDERS.contains(&p.as_str()))
                    .collect();
                s.use_imdb = normalized.iter().any(|p| p == "imdb");
                s.use_tmdb = normalized.iter().any(|p| p == "tmdb");
                s.use_tomatoes = normalized.iter().any(|p| p == "tomatoes");
                s.use_metacritic = normalized.iter().any(|p| p == "metacritic");
                s.use_trakt = normalized.iter().any(|p| p == "trakt");
                s.use_letterboxd = normalized.iter().any(|p| p == "letterboxd");
                s.use_audience = normalized.iter().any(|p| p == "audience");
                s.use_mal = normalized.iter().any(|p| p == "mal");
            }
            if let Some(thresh) = patch.watched_threshold_percent {
                if !(1..=100).contains(&thresh) {
                    return Err(AppError::InvalidArgument(
                        "watched_threshold_percent must be between 1 and 100".to_owned(),
                    ));
                }
                s.watched_threshold_percent = thresh;
            }
            s.save(&storage, idx)?;
            load_mdblist_dto_sync(&storage, idx)
        })
        .await?;
        self.mdblist_ratings.clear_cache();
        if self.auth_repo.state().is_registered_authenticated() {
            let _ = self
                .sync_manager
                .services()
                .profile_settings
                .schedule_push(idx as i32)
                .await;
        }
        Ok(dto)
    }

    pub async fn metadata_set_mdblist_api_key(
        &self,
        api_key: &str,
    ) -> Result<MdbListSettingsDto, AppError> {
        let idx = self.active_profile_index();
        let trimmed = api_key.trim().to_owned();
        self.sync_manager
            .services()
            .provider_credentials
            .set_local_credential(idx as i32, PROVIDER_MDBLIST, &trimmed)
            .await?;
        self.mdblist_ratings.clear_cache();
        if self.auth_repo.state().is_registered_authenticated() {
            let _ = self
                .sync_manager
                .services()
                .provider_credentials
                .schedule_push(idx as i32)
                .await;
        }
        let storage = self.storage.clone();
        run_blocking("get_mdblist_after_key", move || {
            load_mdblist_dto_sync(&storage, idx)
        })
        .await
    }

    pub async fn metadata_mdblist_oauth_start(&self) -> Result<MdbListDeviceAuthDto, AppError> {
        if !self.mdblist_auth.has_client_id() {
            return Err(AppError::Auth(
                "MDBList OAuth client_id is not configured.".to_owned(),
            ));
        }
        let client_id = self.runtime_config.mdblist_client_id.trim().to_owned();
        let idx = self.active_profile_index();
        let req = MdbListHttpRequest::post_form(
            "/oauth/device-authorization/",
            vec![
                ("scope".to_owned(), "write".to_owned()),
                ("client_id".to_owned(), client_id),
            ],
            format!("oauth:{idx}"),
        );
        let resp = self.mdblist_http.execute(&req).await?;
        if !(200..=299).contains(&resp.status) {
            return Err(AppError::Http {
                status: resp.status,
                message: resp
                    .error_code()
                    .unwrap_or_else(|| "MDBList device authorization failed".to_owned()),
            });
        }

        #[derive(serde::Deserialize)]
        struct DeviceResp {
            device_code: Option<String>,
            user_code: Option<String>,
            verification_uri: Option<String>,
            verification_uri_complete: Option<String>,
            expires_in: Option<i64>,
            #[serde(default = "default_mdblist_interval")]
            interval: i64,
        }
        fn default_mdblist_interval() -> i64 {
            5
        }

        let payload: DeviceResp = serde_json::from_str(&resp.body)?;
        let device_code = payload
            .device_code
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| AppError::Auth("missing device_code in MDBList response".to_owned()))?;
        let user_code = payload
            .user_code
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| AppError::Auth("missing user_code in MDBList response".to_owned()))?;
        let verification_uri = payload
            .verification_uri
            .as_deref()
            .ok_or_else(|| AppError::Auth("missing verification_uri in MDBList response".to_owned()))
            .and_then(validate_verification_url)?;
        let verification_uri_complete = match payload.verification_uri_complete.as_deref() {
            Some(raw) => Some(validate_verification_url(raw)?.to_string()),
            None => None,
        };
        if !(1..=MDBLIST_OAUTH_MAX_INTERVAL_SECS as i64).contains(&payload.interval) {
            return Err(AppError::Auth("invalid polling interval from MDBList".to_owned()));
        }
        let interval = payload.interval as u64;
        let expires_in = payload
            .expires_in
            .filter(|&s| s > 0)
            .ok_or_else(|| AppError::Auth("invalid expires_in in MDBList response".to_owned()))?
            as u64;
        let now = now_epoch_ms();
        let complete_for_qr = verification_uri_complete
            .as_deref()
            .unwrap_or(verification_uri.as_str());
        let qr_svg = render_qr_svg(complete_for_qr)?;

        let session = MdbListDeviceSession {
            user_code: user_code.clone(),
            verification_uri: verification_uri.to_string(),
            verification_uri_complete: complete_for_qr.to_owned(),
            expires_at_epoch_ms: now.saturating_add(saturating_secs_to_ms(expires_in)),
            interval_seconds: interval,
            next_poll_at_epoch_ms: now.saturating_add(saturating_secs_to_ms(interval)),
        };

        let storage = self.storage.clone();
        let dc_save = device_code.clone();
        let sess_save = session.clone();
        run_blocking("save_mdblist_oauth_session", move || {
            let mut stored = load_stored_auth(storage.vault(), idx).unwrap_or_default();
            stored.session = Some(sess_save);
            stored.device_code = Some(dc_save);
            save_stored_auth(storage.vault(), idx, &stored)
        })
        .await?;

        self.insert_mdblist_oauth_session(
            device_code.clone(),
            MdbListOAuthPending {
                profile_index: idx,
                session,
            },
            now_epoch_ms(),
        )?;

        Ok(MdbListDeviceAuthDto {
            device_code,
            user_code,
            verification_uri: verification_uri.to_string(),
            verification_uri_complete,
            qr_svg,
            expires_in,
            interval,
        })
    }

    pub async fn metadata_mdblist_oauth_poll(
        &self,
        device_code: &str,
    ) -> Result<MdbListDevicePollDto, AppError> {
        let code = device_code.trim().to_owned();
        let active_idx = self.active_profile_index();
        let now = now_epoch_ms();

        enum PollLookup {
            Early(MdbListDevicePollDto),
            Mismatch(i64, u64),
            Expired(u64),
            Ready(i64, MdbListDeviceSession),
        }

        let lookup = {
            let mut map = self
                .mdblist_oauth_sessions
                .lock()
                .map_err(|_| AppError::Platform("mdblist oauth mutex poisoned".to_owned()))?;
            let Some(pending) = map.get_mut(&code) else {
                return Ok(MdbListDevicePollDto {
                    status: "expired".to_owned(),
                    interval_seconds: 5,
                    settings: None,
                });
            };
            if pending.profile_index != active_idx {
                let interval = pending.session.interval_seconds;
                let owner_idx = pending.profile_index;
                map.remove(&code);
                PollLookup::Mismatch(owner_idx, interval)
            } else if now >= pending.session.expires_at_epoch_ms {
                let interval = pending.session.interval_seconds;
                map.remove(&code);
                PollLookup::Expired(interval)
            } else if now < pending.session.next_poll_at_epoch_ms {
                PollLookup::Early(MdbListDevicePollDto {
                    status: "pending".to_owned(),
                    interval_seconds: pending.session.interval_seconds,
                    settings: None,
                })
            } else {
                pending.session.next_poll_at_epoch_ms =
                    now.saturating_add((pending.session.interval_seconds * 1_000) as i64);
                PollLookup::Ready(pending.profile_index, pending.session.clone())
            }
        };

        let (profile_index, mut session) = match lookup {
            PollLookup::Early(dto) => return Ok(dto),
            PollLookup::Mismatch(owner_idx, interval) => {
                self.remove_mdblist_pending(&code, owner_idx).await;
                return Ok(MdbListDevicePollDto {
                    status: "expired".to_owned(),
                    interval_seconds: interval,
                    settings: None,
                });
            }
            PollLookup::Expired(interval) => {
                let storage = self.storage.clone();
                let _ = run_blocking("clear_expired_mdblist", move || {
                    let mut stored =
                        load_stored_auth(storage.vault(), active_idx).unwrap_or_default();
                    stored.session = None;
                    stored.device_code = None;
                    save_stored_auth(storage.vault(), active_idx, &stored)
                })
                .await;
                return Ok(MdbListDevicePollDto {
                    status: "expired".to_owned(),
                    interval_seconds: interval,
                    settings: None,
                });
            }
            PollLookup::Ready(profile_index, session) => (profile_index, session),
        };

        let client_id = self.runtime_config.mdblist_client_id.trim().to_owned();
        let req = MdbListHttpRequest::post_form(
            "/oauth/token/",
            vec![
                (
                    "grant_type".to_owned(),
                    "urn:ietf:params:oauth:grant-type:device_code".to_owned(),
                ),
                ("device_code".to_owned(), code.clone()),
                ("scope".to_owned(), "write".to_owned()),
                ("client_id".to_owned(), client_id),
            ],
            format!("oauth:{profile_index}"),
        );
        let resp = self.mdblist_http.execute(&req).await?;

        if (200..=299).contains(&resp.status) {
            let tokens = parse_mdblist_tokens(&resp.body, now)?;
            let user_req = MdbListHttpRequest::get("/user", format!("oauth:{profile_index}"))
                .with_bearer(&tokens.access_token);
            let fetched_user = match self.mdblist_http.execute(&user_req).await {
                Ok(user_resp) if (200..=299).contains(&user_resp.status) => {
                    serde_json::from_str::<MdbListUser>(&user_resp.body).ok()
                }
                _ => None,
            };
            if let Ok(mut map) = self.mdblist_oauth_sessions.lock() {
                map.remove(&code);
            }
            let storage = self.storage.clone();
            let settings = run_blocking("save_mdblist_tokens", move || {
                let mut stored =
                    load_stored_auth(storage.vault(), profile_index).unwrap_or_default();
                stored.tokens = Some(tokens);
                stored.user = fetched_user;
                stored.session = None;
                stored.device_code = None;
                save_stored_auth(storage.vault(), profile_index, &stored)?;
                load_mdblist_dto_sync(&storage, profile_index)
            })
            .await?;
            self.mdblist_ratings.clear_cache();
            return Ok(MdbListDevicePollDto {
                status: "authorized".to_owned(),
                interval_seconds: session.interval_seconds,
                settings: Some(settings),
            });
        }

        match resp.error_code().as_deref() {
            Some("authorization_pending") => Ok(MdbListDevicePollDto {
                status: "pending".to_owned(),
                interval_seconds: session.interval_seconds,
                settings: None,
            }),
            Some("slow_down") => {
                let next_interval = (session.interval_seconds + MDBLIST_OAUTH_SLOW_DOWN_SECS)
                    .min(MDBLIST_OAUTH_MAX_INTERVAL_SECS);
                session.interval_seconds = next_interval;
                session.next_poll_at_epoch_ms =
                    now_epoch_ms().saturating_add(saturating_secs_to_ms(next_interval));
                let still_active = self
                    .mdblist_oauth_sessions
                    .lock()
                    .ok()
                    .and_then(|mut map| {
                        map.get_mut(&code).map(|pending| {
                            pending.session = session.clone();
                        })
                    })
                    .is_some();
                if !still_active {
                    return Ok(MdbListDevicePollDto {
                        status: "expired".to_owned(),
                        interval_seconds: next_interval,
                        settings: None,
                    });
                }
                let storage = self.storage.clone();
                run_blocking("update_mdblist_slowdown", move || {
                    let mut stored =
                        load_stored_auth(storage.vault(), profile_index).unwrap_or_default();
                    stored.session = Some(session);
                    save_stored_auth(storage.vault(), profile_index, &stored)
                })
                .await?;
                Ok(MdbListDevicePollDto {
                    status: "slow_down".to_owned(),
                    interval_seconds: next_interval,
                    settings: None,
                })
            }
            Some("access_denied") => {
                self.remove_mdblist_pending(&code, profile_index).await;
                Ok(MdbListDevicePollDto {
                    status: "denied".to_owned(),
                    interval_seconds: session.interval_seconds,
                    settings: None,
                })
            }
            Some("expired_token") => {
                self.remove_mdblist_pending(&code, profile_index).await;
                Ok(MdbListDevicePollDto {
                    status: "expired".to_owned(),
                    interval_seconds: session.interval_seconds,
                    settings: None,
                })
            }
            other => Err(AppError::Http {
                status: resp.status,
                message: other.unwrap_or("MDBList token polling failed").to_owned(),
            }),
        }
    }

    pub async fn metadata_mdblist_oauth_disconnect(&self) -> Result<MdbListSettingsDto, AppError> {
        let idx = self.active_profile_index();
        let storage = self.storage.clone();
        let previous = run_blocking("load_clear_mdblist_auth", move || {
            let prev = load_stored_auth(storage.vault(), idx).unwrap_or_default();
            clear_stored_auth(storage.vault(), idx)?;
            Ok(prev)
        })
        .await?;

        if let Ok(mut map) = self.mdblist_oauth_sessions.lock() {
            map.retain(|_, v| v.profile_index != idx);
        }

        let client_id = self.runtime_config.mdblist_client_id.trim().to_owned();
        if !client_id.is_empty()
            && let Some(tokens) = previous.tokens
        {
            let req = MdbListHttpRequest::post_form(
                "/oauth/revoke_token/",
                vec![
                    ("client_id".to_owned(), client_id),
                    ("token".to_owned(), tokens.refresh_token),
                    ("token_type_hint".to_owned(), "refresh_token".to_owned()),
                ],
                format!("oauth:{idx}"),
            );
            let _ = self.mdblist_http.execute(&req).await;
        }

        self.mdblist_ratings.clear_cache();
        let storage = self.storage.clone();
        run_blocking("get_mdblist_after_disconnect", move || {
            load_mdblist_dto_sync(&storage, idx)
        })
        .await
    }

    async fn remove_mdblist_pending(&self, code: &str, profile_index: i64) {
        if let Ok(mut map) = self.mdblist_oauth_sessions.lock() {
            map.remove(code);
        }
        let storage = self.storage.clone();
        let _ = run_blocking("clear_mdblist_pending", move || {
            let mut stored = load_stored_auth(storage.vault(), profile_index).unwrap_or_default();
            stored.session = None;
            stored.device_code = None;
            save_stored_auth(storage.vault(), profile_index, &stored)
        })
        .await;
    }

    // ---- Custom protocol asset fetch ----

    pub async fn fetch_storage_asset(
        &self,
        target: &AssetTarget,
    ) -> Result<(Vec<u8>, &'static str), AssetError> {
        let auth_state = self.auth_repo.state();
        if target.is_member_bucket() {
            if !auth_state.is_registered_authenticated() {
                return Err(AssetError::Unauthorized);
            }
            let access = self.member_access_repo.access().await;
            let required = match target.bucket {
                StorageBucket::MemberProfileAvatars => CosmeticEntitlement::ProfileAvatars,
                StorageBucket::MemberProfileBackgrounds => {
                    CosmeticEntitlement::ProfileBackgrounds
                }
                StorageBucket::Avatars => unreachable!("checked is_member_bucket"),
            };
            if !access.entitlements.includes(required) {
                return Err(AssetError::Unauthorized);
            }
        }
        let user_id = auth_state.user_id().unwrap_or("");
        let dir = self.member_assets_cache_dir();
        fetch_storage_asset(&self.supabase, &self.asset_http, user_id, &dir, target).await
    }

    fn is_profile_unlocked(&self, profile_index: i64) -> bool {
        self.unlocked_profiles
            .lock()
            .map(|set| set.contains(&profile_index))
            .unwrap_or(false)
    }

    fn set_profile_unlocked(&self, profile_index: i64, unlocked: bool) {
        if let Ok(mut set) = self.unlocked_profiles.lock() {
            if unlocked {
                set.insert(profile_index);
            } else {
                set.remove(&profile_index);
            }
        }
    }

    async fn offline_pin_lockout(&self, index: i64) -> Option<PinVerifyResultDto> {
        let locked_until = self
            .profile_repo
            .state()
            .await
            .profiles
            .into_iter()
            .find(|p| p.profile_index == index as i32)
            .and_then(|p| p.pin_locked_until)?;
        let until_ms = parse_zoned_iso_to_epoch_ms(&locked_until)?;
        let now = now_epoch_ms();
        if until_ms <= now {
            return None;
        }
        let retry_after_seconds = ((until_ms - now).saturating_add(999) / 1_000).max(1) as u64;
        Some(PinVerifyResultDto {
            unlocked: false,
            retry_after_seconds,
            message: Some("Profile PIN is temporarily locked.".to_owned()),
            verified_offline: true,
        })
    }

    /// Test/diagnostic helper returning whether a vault API key currently exists.
    pub fn debug_load_tmdb_key(&self, profile_index: i64) -> Result<String, AppError> {
        load_tmdb_api_key(self.storage.vault(), profile_index)
    }

    /// Test/diagnostic helper returning whether an MDBList vault API key currently exists.
    pub fn debug_load_mdblist_key(&self, profile_index: i64) -> Result<String, AppError> {
        load_mdblist_api_key(self.storage.vault(), profile_index)
    }

    /// Test/diagnostic helper inserting a custom server config for mock HTTP testing.
    pub async fn set_server_config_for_test(&self, cfg: ServerConfiguration) -> Result<(), AppError> {
        let serialized = serde_json::to_string(&cfg)?;
        let storage = self.storage.clone();
        run_blocking("save_test_server_cfg", move || {
            storage.set_kv(SERVER_CONFIGURATION_KV_KEY, &serialized)
        })
        .await?;
        self.supabase.reset_for_server_switch(cfg).await;
        Ok(())
    }

    /// Test/diagnostic helper returning current active device-link session count.
    pub fn active_device_link_count(&self) -> usize {
        self.device_link_sessions
            .lock()
            .map(|m| m.len())
            .unwrap_or(0)
    }
}

fn validate_profile_name(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::InvalidArgument(
            "Profile name must not be empty.".to_owned(),
        ));
    }
    if trimmed.chars().count() > MAX_PROFILE_NAME_CHARS {
        return Err(AppError::InvalidArgument(format!(
            "Profile name must be at most {MAX_PROFILE_NAME_CHARS} characters."
        )));
    }
    Ok(trimmed.to_owned())
}

fn validate_optional_url(raw: Option<&str>, field: &str) -> Result<Option<String>, AppError> {
    let Some(val) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if !is_valid_avatar_url(val) {
        return Err(AppError::InvalidArgument(format!(
            "{field} must be a valid http(s) URL without whitespace (max 2048 chars)."
        )));
    }
    Ok(Some(val.to_owned()))
}

fn is_account_or_profile_secret_key(key: &str) -> bool {
    if key == "introdb:api_key"
        || key.starts_with("supabase:session:")
        || key.ends_with(":profile_pin_cache")
    {
        return true;
    }
    key.strip_prefix('p')
        .and_then(|rest| rest.split_once(':'))
        .is_some_and(|(idx, _)| !idx.is_empty() && idx.bytes().all(|b| b.is_ascii_digit()))
}

fn saturating_secs_to_ms(secs: u64) -> i64 {
    secs.min(MDBLIST_OAUTH_MAX_EXPIRES_IN_SECS)
        .saturating_mul(1_000) as i64
}

fn parse_mdblist_tokens(body: &str, now_ms: i64) -> Result<MdbListTokens, AppError> {
    #[derive(serde::Deserialize)]
    struct TokenResp {
        access_token: Option<String>,
        refresh_token: Option<String>,
        token_type: Option<String>,
        expires_in: Option<i64>,
        scope: Option<String>,
    }
    let payload: TokenResp = serde_json::from_str(body)?;
    let access_token = payload
        .access_token
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| AppError::Auth("missing access_token in MDBList response".to_owned()))?;
    let refresh_token = payload
        .refresh_token
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| AppError::Auth("missing refresh_token in MDBList response".to_owned()))?;
    if !payload
        .token_type
        .as_deref()
        .is_some_and(|t| t.eq_ignore_ascii_case("Bearer"))
    {
        return Err(AppError::Auth("MDBList token_type must be Bearer".to_owned()));
    }
    if let Some(ref scope) = payload.scope
        && !scope.split_whitespace().any(|s| s == "write")
    {
        return Err(AppError::Auth(
            "MDBList token missing required write scope".to_owned(),
        ));
    }
    let raw_secs = payload
        .expires_in
        .filter(|&s| s > 0)
        .ok_or_else(|| AppError::Auth("invalid expires_in in MDBList response".to_owned()))?
        as u64;
    Ok(MdbListTokens {
        access_token,
        refresh_token,
        expires_at_epoch_ms: now_ms.saturating_add(saturating_secs_to_ms(raw_secs)),
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use nuvio_core::{AppPaths, AppStorage, MasterKeyProvider, RuntimeConfig};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::host::{BoxFuture, FileDialogSpec, PlayerTelemetry, TrailerFrame, UiHost, WindowAction};
    use crate::ipc::{ALL_THEMES, RememberedStartupDto};

    struct MemoryKeyProvider(Mutex<Option<[u8; 32]>>);
    impl MasterKeyProvider for MemoryKeyProvider {
        fn get_key(&self) -> Result<Option<[u8; 32]>, AppError> {
            Ok(*self.0.lock().unwrap())
        }
        fn set_key(&self, key: &[u8; 32]) -> Result<(), AppError> {
            *self.0.lock().unwrap() = Some(*key);
            Ok(())
        }
        fn delete_key(&self) -> Result<(), AppError> {
            *self.0.lock().unwrap() = None;
            Ok(())
        }
    }

    #[derive(Default)]
    struct RecordingHost {
        events: Mutex<Vec<AppEvent>>,
    }
    impl UiHost for RecordingHost {
        fn emit_event(&self, event: AppEvent) {
            self.events.lock().unwrap().push(event);
        }
        fn push_telemetry(&self, _frame: PlayerTelemetry) {}
        fn push_trailer_frame(&self, _frame: TrailerFrame) {}
        fn request_window_action(&self, _action: WindowAction) {}
        fn open_file_dialog(&self, _spec: FileDialogSpec) -> BoxFuture<'static, Option<std::path::PathBuf>> {
            Box::pin(async { None })
        }
        fn open_external_url(&self, _url: String) -> Result<(), AppError> {
            Ok(())
        }
        fn clipboard_write(&self, _text: String) -> Result<(), AppError> {
            Ok(())
        }
        fn locale_changed(&self, _tag: String, _is_rtl: bool) {}
    }

    struct TempDir(std::path::PathBuf);
    impl TempDir {
        fn new(name: &str) -> Self {
            static N: AtomicUsize = AtomicUsize::new(0);
            let p = std::env::temp_dir().join(format!(
                "nuvio_phase2_{name}_{}_{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    async fn spawn_mock_http<F>(handler: F) -> (String, tokio::task::JoinHandle<()>)
    where
        F: Fn(&str, &str, &str) -> (u16, String) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handler = Arc::new(handler);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut buf = Vec::with_capacity(4096);
                    let mut tmp = [0u8; 2048];
                    let header_end = loop {
                        let Ok(n) = socket.read(&mut tmp).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
                    let content_len = head
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    while buf.len() < header_end + content_len {
                        let Ok(n) = socket.read(&mut tmp).await else {
                            return;
                        };
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                    }
                    let req_line = head.lines().next().unwrap_or_default();
                    let mut parts = req_line.split_whitespace();
                    let method = parts.next().unwrap_or("GET");
                    let path = parts.next().unwrap_or("/");
                    let body = String::from_utf8_lossy(&buf[header_end..]).to_string();
                    let (status, resp_body) = handler(method, path, &body);
                    let reason = match status {
                        200 => "OK",
                        400 => "Bad Request",
                        401 => "Unauthorized",
                        404 => "Not Found",
                        _ => "Status",
                    };
                    let resp = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                        resp_body.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                });
            }
        });
        (format!("http://{addr}"), task)
    }

    fn setup_facade(label: &str, base_url: &str) -> (TempDir, Arc<RecordingHost>, Arc<AppFacade>) {
        let dir = TempDir::new(label);
        let paths = AppPaths::from_roots(dir.0.join("data"), dir.0.join("cache"), None);
        let storage = AppStorage::open_with_key_provider(
            paths,
            Arc::new(MemoryKeyProvider(Mutex::new(None))),
        )
        .unwrap();
        let host = Arc::new(RecordingHost::default());
        let cfg = RuntimeConfig {
            supabase_url: base_url.to_owned(),
            supabase_anon_key: "anon-test-key-1234".to_owned(),
            mdblist_client_id: "mdblist-client-test".to_owned(),
            ..Default::default()
        };
        let facade = Arc::new(
            AppFacade::from_storage_with_config(
                storage,
                host.clone(),
                cfg,
                nuvio_cloud::NetworkProbeConfig {
                    primary_internet_url: format!("{base_url}/probe"),
                    fallback_internet_url: format!("{base_url}/probe"),
                    request_timeout: Duration::from_secs(2),
                    confirm_failure_delay: Duration::from_millis(10),
                },
                base_url,
                base_url,
            )
            .unwrap(),
        );
        (dir, host, facade)
    }

    #[tokio::test]
    async fn offline_guest_profile_crud_switch_no_echo_and_wipe() {
        let (_dir, host, facade) = setup_facade("guest_profiles", "");
        let guest = facade.auth_sign_in_offline_guest().await.unwrap();
        assert!(matches!(
            guest,
            AuthStateDto::Authenticated {
                is_anonymous: true,
                ..
            }
        ));

        let created = facade
            .profile_create(ProfileCreateInput {
                name: "Movie Night".to_owned(),
                avatar_color_hex: "#42a5f5".to_owned(),
                avatar_id: None,
                avatar_url: Some("https://example.com/pic.png".to_owned()),
                uses_primary_addons: Some(true),
                uses_primary_plugins: Some(false),
            })
            .await
            .unwrap();
        assert_eq!(created.profile_index, 2);
        assert_eq!(created.avatar_color_hex, "#42A5F5");
        assert!(created.uses_primary_addons);

        let updated = facade
            .profile_update(ProfileUpdateInput {
                profile_index: 2,
                name: "Kids".to_owned(),
                avatar_color_hex: "#43A047".to_owned(),
                avatar_id: None,
                avatar_url: None,
                profile_background_id: None,
                profile_background_url: None,
                uses_primary_addons: Some(false),
                uses_primary_plugins: Some(true),
            })
            .await
            .unwrap();
        assert_eq!(updated.name, "Kids");
        assert!(updated.uses_primary_plugins);

        // Background rejected without entitlement.
        assert!(
            facade
                .profile_update(ProfileUpdateInput {
                    profile_index: 2,
                    name: "Kids".to_owned(),
                    avatar_color_hex: "#43A047".to_owned(),
                    avatar_id: None,
                    avatar_url: None,
                    profile_background_id: Some("bg-1".to_owned()),
                    profile_background_url: None,
                    uses_primary_addons: None,
                    uses_primary_plugins: None,
                })
                .await
                .is_err()
        );

        facade.profile_set_remember_last(true).await.unwrap();
        facade.profile_preload(2).await.unwrap();

        // Populate TMDB key on profile 1 only -> switch to profile 2 must NOT leak key!
        facade
            .metadata_set_tmdb_api_key("TMDB_PROFILE_ONE_KEY")
            .await
            .unwrap();
        let switched = facade.switch_profile_async(2).await.unwrap();
        assert_eq!(switched.active_profile_index, 2);
        assert!(!facade.metadata_get_tmdb_settings().await.unwrap().has_custom_api_key);
        assert_eq!(facade.debug_load_tmdb_key(2).unwrap(), "");
        assert!(
            facade
                .sync_manager
                .services()
                .profile_settings
                .skip_next_push_signature()
                .is_some(),
            "switch_profile_async must set skip_next_push_signature to prevent echo push"
        );

        let boot = facade
            .bootstrap(
                10.0,
                crate::state::RuntimeInfo::collect("same-hwnd".to_owned(), Some(10.0), None),
            )
            .unwrap();
        assert_eq!(
            boot.startup_routing,
            RememberedStartupDto::Enter { profile_index: 2 }
        );
        assert!(boot.remember_last_profile);
        assert!(boot.has_ever_selected_profile);

        // Cannot delete primary profile 1.
        assert!(facade.profile_delete(1).await.is_err());

        // Full async wipe clears auth, profiles, vault keys, and emits AuthChanged + ProfilesChanged.
        facade.wipe_local_data_async().await.unwrap();
        assert!(matches!(
            facade.auth_get_state().await,
            AuthStateDto::Unauthenticated { .. }
        ));
        assert_eq!(facade.profile_list().await.unwrap().len(), 1);
        assert_eq!(facade.debug_load_tmdb_key(1).unwrap(), "");
        let events = host.events.lock().unwrap();
        assert!(events.iter().any(|e| matches!(
            e,
            AppEvent::AuthChanged { state: AuthStateDto::Unauthenticated { .. } }
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            AppEvent::ProfilesChanged { active_profile_index: 1, .. }
        )));
        let _ = ALL_THEMES;
    }

    #[tokio::test]
    async fn email_auth_device_link_qr_and_server_switch_work() {
        let poll_count = Arc::new(AtomicUsize::new(0));
        let push_settings_count = Arc::new(AtomicUsize::new(0));
        let poll_ref = Arc::clone(&poll_count);
        let push_ref = Arc::clone(&push_settings_count);

        let (base_url, server_task) = spawn_mock_http(move |method, path, _body| {
            if path.starts_with("/auth/v1/token") && method == "POST" {
                (
                    200,
                    serde_json::json!({
                        "access_token": "tok-access-1234",
                        "refresh_token": "tok-refresh-5678",
                        "token_type": "bearer",
                        "expires_in": 3600,
                        "user": { "id": "user-1", "email": "dev@nuvio.tv" }
                    })
                    .to_string(),
                )
            } else if path.contains("start_device_login_session") {
                (
                    200,
                    serde_json::json!([{
                        "device_code": "dc-xyz",
                        "user_code": "ab12cd",
                        "verification_uri_complete": "https://nuvio.tv/link?code=AB12CD",
                        "poll_interval_seconds": 2
                    }])
                    .to_string(),
                )
            } else if path.contains("poll_tv_login_session") {
                let n = poll_ref.fetch_add(1, Ordering::Relaxed);
                let status = if n == 0 { "pending" } else { "approved" };
                (200, serde_json::json!([{ "status": status }]).to_string())
            } else if path.contains("tv-logins-exchange") {
                (
                    200,
                    serde_json::json!({
                        "access_token": "tv-access-9999",
                        "refresh_token": "tv-refresh-8888",
                        "token_type": "bearer",
                        "expires_in": 3600,
                        "user": { "id": "user-tv", "email": "tv@nuvio.tv" }
                    })
                    .to_string(),
                )
            } else if path.contains("sync_push_profile_settings_blob") {
                push_ref.fetch_add(1, Ordering::Relaxed);
                (200, "{}".to_owned())
            } else if path.contains("sync_pull_profiles") {
                (
                    200,
                    serde_json::json!([
                        { "id": "p1", "user_id": "user-1", "profile_index": 1, "name": "Primary", "avatar_color_hex": "#1E88E5", "pin_enabled": false },
                        { "id": "p2", "user_id": "user-1", "profile_index": 2, "name": "Guest", "avatar_color_hex": "#E53935", "pin_enabled": false }
                    ])
                    .to_string(),
                )
            } else if path.contains("get_my_member_access") {
                (
                    200,
                    serde_json::json!([{ "tier": "SUPPORTER", "entitlements": ["GOLD_THEME", "PROFILE_BACKGROUNDS"] }])
                        .to_string(),
                )
            } else if path.contains("sync_pull_addons")
                || path.contains("sync_pull_plugins")
                || path.contains("sync_pull_profile_settings_blob")
                || path.contains("sync_pull_provider_credentials")
                || path.contains("sync_pull_media_servers")
                || path.contains("sync_pull_collections")
                || path.contains("sync_pull_home_catalog_settings")
            {
                (200, "[]".to_owned())
            } else if path.contains("sync_pull_library")
                || path.contains("sync_pull_watch_progress")
                || path.contains("sync_pull_watched_items")
                || path.contains("get_") && path.contains("cursor")
            {
                (200, "[]".to_owned())
            } else {
                (200, "{}".to_owned())
            }
        })
        .await;

        let (_dir, _host, facade) = setup_facade("email_dl", &base_url);

        // Email sign-in
        let auth = facade
            .auth_sign_in_email("dev@nuvio.tv", "password123")
            .await
            .unwrap();
        assert!(matches!(
            auth,
            AuthStateDto::Authenticated {
                is_anonymous: false,
                ..
            }
        ));
        assert_eq!(
            facade.member_access_repo.access().await.tier,
            Some(MemberTier::Supporter)
        );
        // Switching profiles must never push settings back to Supabase.
        let _ = facade.switch_profile_async(2).await.unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(push_settings_count.load(Ordering::Relaxed), 0);

        // Device link start -> pending -> approved
        let session = facade.auth_device_link_start().await.unwrap();
        assert_eq!(session.formatted_code, "AB1-2CD");
        assert!(session.qr_svg.starts_with("<svg "));
        assert_eq!(facade.active_device_link_count(), 1);

        let p1 = facade.auth_device_link_poll(&session.device_code).await.unwrap();
        assert_eq!(p1.status, "pending");
        let p2 = facade.auth_device_link_poll(&session.device_code).await.unwrap();
        assert_eq!(p2.status, "approved");
        assert_eq!(facade.active_device_link_count(), 0);
        assert!(matches!(
            p2.auth,
            Some(AuthStateDto::Authenticated { ref user_id, .. }) if user_id == "user-tv"
        ));

        // Cancel removes pending session
        let s2 = facade.auth_device_link_start().await.unwrap();
        facade.auth_device_link_cancel(&s2.device_code).unwrap();
        assert_eq!(facade.active_device_link_count(), 0);

        // Server switch resets auth/sync cleanly
        let switched = facade
            .server_use_custom(DiscoveredServerDto {
                version: 1,
                service: "nuvio".to_owned(),
                self_hosted: true,
                backend_url: "https://selfhosted.example.com".to_owned(),
                publishable_key: "custom-pub-key-7788".to_owned(),
                publishable_key_hint: "••••7788".to_owned(),
                capabilities: ServerCapabilitiesDto {
                    email_password_auth: true,
                    tv_login: false,
                    watch_party: false,
                },
                discovery_url: "https://selfhosted.example.com/.well-known/nuvio".to_owned(),
                is_public_host: false,
            })
            .await
            .unwrap();
        assert!(switched.is_custom);
        assert_eq!(switched.label, "selfhosted.example.com");
        assert!(matches!(
            facade.auth_get_state().await,
            AuthStateDto::Unauthenticated { .. }
        ));
        // Device link disabled on custom server without tv_login capability.
        assert!(facade.auth_device_link_start().await.is_err());

        let official = facade.server_use_official().await.unwrap();
        assert!(!official.is_custom);

        server_task.abort();
    }

    #[tokio::test]
    async fn tmdb_and_mdblist_settings_and_keys_never_leak_to_sqlite_or_dtos() {
        let (_dir, _host, facade) = setup_facade("metadata", "http://127.0.0.1:9");

        let tmdb_secret = "TMDB_ULTRA_SECRET_4455";
        let tmdb = facade
            .metadata_set_tmdb_settings(TmdbSettingsPatch {
                enabled: Some(true),
                language: Some("es_419".to_owned()),
                use_credits: Some(false),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(tmdb.enabled);
        assert_eq!(tmdb.language, "es-MX");
        assert!(!tmdb.use_credits);
        assert!(!tmdb.has_custom_api_key);

        let tmdb_with_key = facade.metadata_set_tmdb_api_key(tmdb_secret).await.unwrap();
        assert!(tmdb_with_key.has_custom_api_key);
        assert_eq!(tmdb_with_key.custom_api_key_hint.as_deref(), Some("••••4455"));
        let tmdb_json = serde_json::to_string(&tmdb_with_key).unwrap();
        assert!(!tmdb_json.contains(tmdb_secret));

        let mdb_secret = "MDBLIST_SECRET_8899";
        let mdb = facade
            .metadata_set_mdblist_settings(MdbListSettingsPatch {
                enabled: Some(true),
                show_on_hero: Some(true),
                enabled_providers: Some(vec!["imdb".to_owned(), "tomatoes".to_owned()]),
                rating_order: Some(vec!["tomatoes".to_owned(), "imdb".to_owned()]),
                watched_threshold_percent: Some(85),
            })
            .await
            .unwrap();
        assert!(mdb.enabled);
        assert!(mdb.show_on_hero);
        assert_eq!(mdb.enabled_providers, vec!["tomatoes", "imdb"]);
        assert_eq!(mdb.watched_threshold_percent, 85);

        let mdb_with_key = facade
            .metadata_set_mdblist_api_key(mdb_secret)
            .await
            .unwrap();
        assert!(mdb_with_key.has_api_key);
        assert_eq!(mdb_with_key.api_key_hint.as_deref(), Some("••••8899"));
        let mdb_json = serde_json::to_string(&mdb_with_key).unwrap();
        assert!(!mdb_json.contains(mdb_secret));

        // Verify neither secret appears in plaintext inside SQLite.
        let db_bytes = fs::read(facade.storage().paths().db_path()).unwrap();
        assert!(!db_bytes.windows(tmdb_secret.len()).any(|w| w == tmdb_secret.as_bytes()));
        assert!(!db_bytes.windows(mdb_secret.len()).any(|w| w == mdb_secret.as_bytes()));

        // Reject invalid threshold.
        assert!(
            facade
                .metadata_set_mdblist_settings(MdbListSettingsPatch {
                    watched_threshold_percent: Some(0),
                    ..Default::default()
                })
                .await
                .is_err()
        );

        // Delete account is policy-disabled on desktop and does NOT wipe local data.
        assert!(facade.auth_delete_account().await.is_err());
        assert!(facade.metadata_get_tmdb_settings().await.unwrap().has_custom_api_key);
    }

    #[tokio::test]
    async fn offline_pin_verification_uses_vault_only() {
        let (_dir, _host, facade) = setup_facade("pin", "");
        facade.auth_sign_in_offline_guest().await.unwrap();
        facade
            .storage()
            .with_conn(|conn| {
                conn.execute(
                    "UPDATE profiles SET pin_enabled = 1, updated_at = '2026-01-01T00:00:00Z' WHERE profile_index = 1",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        facade.profile_repo.load_cached().await.unwrap();
        facade
            .profile_repo
            .remember_verified_pin(1, "4242")
            .await
            .unwrap();

        let bad = facade.profile_verify_pin(1, "9999").await.unwrap();
        assert!(!bad.unlocked);
        assert!(bad.verified_offline);

        let ok = facade.profile_verify_pin(1, "4242").await.unwrap();
        assert!(ok.unlocked);
        assert!(ok.verified_offline);

        // Verify PIN never enters plaintext SQLite.
        let db_bytes = fs::read(facade.storage().paths().db_path()).unwrap();
        assert!(!db_bytes.windows(4).any(|w| w == b"4242"));
    }

    #[tokio::test]
    async fn pin_http_rejection_does_not_fallback_and_switch_requires_unlock() {
        let verify_status = Arc::new(std::sync::atomic::AtomicU16::new(401));
        let status_ref = Arc::clone(&verify_status);
        let (base_url, server_task) = spawn_mock_http(move |method, path, _body| {
            if path.starts_with("/auth/v1/token") && method == "POST" {
                (
                    200,
                    serde_json::json!({
                        "access_token": "tok-a",
                        "refresh_token": "tok-r",
                        "token_type": "bearer",
                        "expires_in": 3600,
                        "user": { "id": "u-pin", "email": "pin@nuvio.tv" }
                    })
                    .to_string(),
                )
            } else if path.contains("verify_profile_pin") {
                let st = status_ref.load(Ordering::Relaxed);
                if st == 200 {
                    (200, serde_json::json!({ "unlocked": true, "retry_after_seconds": 0 }).to_string())
                } else {
                    (st, serde_json::json!({ "message": "rejected" }).to_string())
                }
            } else if path.contains("sync_pull_profiles") {
                (
                    200,
                    serde_json::json!([
                        { "id": "p1", "user_id": "u-pin", "profile_index": 1, "name": "Main", "avatar_color_hex": "#1E88E5", "pin_enabled": false },
                        { "id": "p2", "user_id": "u-pin", "profile_index": 2, "name": "Locked", "avatar_color_hex": "#E53935", "pin_enabled": true, "updated_at": "2026-01-01T00:00:00Z" }
                    ])
                    .to_string(),
                )
            } else if path.contains("sync_pull_") || path.contains("get_") {
                (200, "[]".to_owned())
            } else {
                (200, "{}".to_owned())
            }
        })
        .await;

        let (_dir, _host, facade) = setup_facade("pin_bypass", &base_url);
        facade.auth_sign_in_email("pin@nuvio.tv", "password123").await.unwrap();
        facade.profile_repo.remember_verified_pin(2, "4242").await.unwrap();

        // Locked profile cannot be switched to without unlock.
        let blocked = facade.switch_profile_async(2).await;
        assert!(matches!(blocked, Err(AppError::Auth(ref msg)) if msg == "profile PIN required"));

        // HTTP 401/403/429/500 must NEVER fall back to cached offline PIN.
        for code in [401u16, 403, 429, 500] {
            verify_status.store(code, Ordering::Relaxed);
            assert!(
                facade.profile_verify_pin(2, "4242").await.is_err(),
                "expected error on HTTP {code}"
            );
            assert!(facade.switch_profile_async(2).await.is_err());
        }

        // Valid online unlock enables switch_profile_async(2).
        verify_status.store(200, Ordering::Relaxed);
        let unlocked = facade.profile_verify_pin(2, "4242").await.unwrap();
        assert!(unlocked.unlocked);
        assert!(!unlocked.verified_offline);
        assert_eq!(facade.switch_profile_async(2).await.unwrap().active_profile_index, 2);

        // Sign-out clears unlocked_profiles.
        facade.auth_sign_out().await.unwrap();
        facade
            .storage()
            .with_conn(|conn| {
                conn.execute(
                    "UPDATE profiles SET pin_enabled = 1, pin_locked_until = '2099-01-01T00:00:00Z' WHERE profile_index = 1",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        facade.profile_repo.load_cached().await.unwrap();
        facade.profile_repo.remember_verified_pin(1, "4242").await.unwrap();

        // Active pin_locked_until blocks offline PIN verification.
        let locked_out = facade.profile_verify_pin(1, "4242").await.unwrap();
        assert!(!locked_out.unlocked);
        assert!(locked_out.verified_offline);
        assert!(locked_out.retry_after_seconds > 0);
        assert!(facade.switch_profile_async(1).await.is_err());

        server_task.abort();
    }

    #[tokio::test]
    async fn server_switch_validates_first_wipes_account_state_and_preserves_device_prefs() {
        let (_dir, host, facade) = setup_facade("server_wipe", "https://official.example.com");

        // Seed preserved device prefs + account/profile state + vault keys + member asset file.
        facade.storage().set_kv("window_state", "{\"x\":10}").unwrap();
        facade.storage().set_kv("app_icon", "\"gold\"").unwrap();
        facade.storage().set_kv("selected_app_language", "\"ar\"").unwrap();
        facade.storage().set_kv("desktop_tray", "true").unwrap();
        facade.storage().set_kv("launch_intro_enabled", "false").unwrap();
        facade.storage().set_kv("controller_input", "false").unwrap();
        facade.storage().set_kv("controller_sound", "false").unwrap();
        facade.storage().set_kv("legacy_import_v1", "{\"done\":true}").unwrap();
        facade.storage().set_kv("auth_flags", "{\"had_account_session\":true}").unwrap();
        facade
            .storage()
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO profiles (profile_index, id, name, avatar_color_hex, pin_enabled)
                     VALUES (2, 'p2', 'Second', '#E53935', 1)",
                    [],
                )?;
                conn.execute(
                    "INSERT INTO addons (profile_index, manifest_url, enabled, sort_order)
                     VALUES (1, 'https://addon.example/manifest.json', 1, 0)",
                    [],
                )?;
                conn.execute(
                    "INSERT INTO local_caches (namespace, cache_key, value_json)
                     VALUES ('provider_cred_baseline', 'k1', '{}')",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        facade.storage().vault().set_secret("p1:provider:tmdb_api_key", "secret-tmdb").unwrap();
        facade.storage().vault().set_secret("supabase:session:old", "secret-sess").unwrap();
        facade.storage().vault().set_secret("srvhash:user1:p2:profile_pin_cache", "secret-pin").unwrap();
        facade.storage().vault().set_secret("device_keep_key", "keep-me").unwrap();
        facade.set_profile_unlocked(2, true);
        facade.tmdb_caches.imdb_to_tmdb_cache.insert("tt1".to_owned(), "100".to_owned());

        let asset_dir = facade.member_assets_cache_dir();
        fs::create_dir_all(&asset_dir).unwrap();
        fs::write(asset_dir.join("cached"), b"png").unwrap();

        // Invalid custom server config MUST fail before deleting anything.
        assert!(
            facade
                .server_use_custom(DiscoveredServerDto {
                    version: 1,
                    service: "nuvio".to_owned(),
                    self_hosted: true,
                    backend_url: "https://selfhosted.example.com".to_owned(),
                    publishable_key: "".to_owned(),
                    publishable_key_hint: "".to_owned(),
                    capabilities: ServerCapabilitiesDto {
                        email_password_auth: true,
                        tv_login: false,
                        watch_party: false,
                    },
                    discovery_url: "".to_owned(),
                    is_public_host: false,
                })
                .await
                .is_err()
        );
        assert_eq!(facade.profile_list().await.unwrap().len(), 2);
        assert!(facade.storage().vault().has_secret("p1:provider:tmdb_api_key").unwrap());

        // Valid custom switch wipes account/profile state while preserving device prefs.
        host.events.lock().unwrap().clear();
        let next = facade
            .server_use_custom(DiscoveredServerDto {
                version: 1,
                service: "nuvio".to_owned(),
                self_hosted: true,
                backend_url: "https://selfhosted.example.com".to_owned(),
                publishable_key: "pub-key-1234".to_owned(),
                publishable_key_hint: "••••1234".to_owned(),
                capabilities: ServerCapabilitiesDto {
                    email_password_auth: true,
                    tv_login: false,
                    watch_party: false,
                },
                discovery_url: "https://selfhosted.example.com/.well-known/nuvio".to_owned(),
                is_public_host: false,
            })
            .await
            .unwrap();
        assert!(next.is_custom);
        assert_eq!(facade.profile_list().await.unwrap().len(), 1);
        let addon_count: i64 = facade
            .storage()
            .with_conn(|c| Ok(c.query_row("SELECT COUNT(*) FROM addons", [], |r| r.get(0))?))
            .unwrap();
        let cache_count: i64 = facade
            .storage()
            .with_conn(|c| Ok(c.query_row("SELECT COUNT(*) FROM local_caches", [], |r| r.get(0))?))
            .unwrap();
        assert_eq!(addon_count, 0);
        assert_eq!(cache_count, 0);
        assert!(!facade.storage().vault().has_secret("p1:provider:tmdb_api_key").unwrap());
        assert!(!facade.storage().vault().has_secret("supabase:session:old").unwrap());
        assert!(!facade.storage().vault().has_secret("srvhash:user1:p2:profile_pin_cache").unwrap());
        assert!(facade.storage().vault().has_secret("device_keep_key").unwrap());
        assert!(!asset_dir.exists());
        assert!(facade.tmdb_caches.imdb_to_tmdb_cache.is_empty());
        assert!(!facade.is_profile_unlocked(2));
        assert!(facade.storage().get_kv("auth_flags").unwrap().is_none());

        for preserved in [
            "server_configuration",
            "window_state",
            "app_icon",
            "selected_app_language",
            "desktop_tray",
            "launch_intro_enabled",
            "controller_input",
            "controller_sound",
            "legacy_import_v1",
        ] {
            assert!(
                facade.storage().get_kv(preserved).unwrap().is_some(),
                "expected preserved kv key {preserved}"
            );
        }

        let events = host.events.lock().unwrap();
        assert!(events.iter().any(|e| matches!(e, AppEvent::AuthChanged { .. })));
        assert!(events.iter().any(|e| matches!(e, AppEvent::ProfilesChanged { .. })));
        assert!(events.iter().any(|e| matches!(e, AppEvent::NetworkChanged { .. })));
    }

    #[tokio::test]
    async fn member_assets_require_auth_and_entitlement_even_when_cached() {
        let (_dir, _host, facade) = setup_facade("asset_acl", "https://api.example.com");
        let target = crate::assets::parse_asset_path("/membership-profile-avatars/hero.png").unwrap();
        let server_hash = nuvio_cloud::server_hash_for_url("https://api.example.com");
        let key = crate::assets::asset_cache_key(&server_hash, "user-1", &target);
        let dir = facade.member_assets_cache_dir();
        fs::create_dir_all(&dir).unwrap();
        // Minimal valid PNG signature + IHDR bytes.
        fs::write(dir.join(&key), b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR").unwrap();

        let err = facade.fetch_storage_asset(&target).await.unwrap_err();
        assert_eq!(err, AssetError::Unauthorized);
    }

    #[tokio::test]
    async fn mdblist_oauth_populates_username_and_guards_huge_expires_in() {
        let (base_url, server_task) = spawn_mock_http(move |_method, path, _body| {
            if path.starts_with("/oauth/device-authorization") {
                (
                    200,
                    serde_json::json!({
                        "device_code": "mdb-dc",
                        "user_code": "CODE-9",
                        "verification_uri": "https://mdblist.com/link",
                        "expires_in": i64::MAX,
                        "interval": 1
                    })
                    .to_string(),
                )
            } else if path.starts_with("/oauth/token") {
                (
                    200,
                    serde_json::json!({
                        "access_token": "mdb-acc",
                        "refresh_token": "mdb-ref",
                        "token_type": "Bearer",
                        "expires_in": i64::MAX,
                        "scope": "write"
                    })
                    .to_string(),
                )
            } else if path.starts_with("/user") {
                (
                    200,
                    serde_json::json!({ "user_id": 7, "username": "cinephile" }).to_string(),
                )
            } else {
                (404, "{}".to_owned())
            }
        })
        .await;

        let (_dir, _host, facade) = setup_facade("mdblist_oauth", &base_url);
        let started = facade.metadata_mdblist_oauth_start().await.unwrap();
        assert_eq!(started.user_code, "CODE-9");
        // Advance next_poll_at so test does not wait 1s.
        {
            let mut map = facade.mdblist_oauth_sessions.lock().unwrap();
            map.get_mut("mdb-dc").unwrap().session.next_poll_at_epoch_ms = 0;
        }
        let polled = facade.metadata_mdblist_oauth_poll("mdb-dc").await.unwrap();
        assert_eq!(polled.status, "authorized");
        let settings = polled.settings.unwrap();
        assert!(settings.oauth_connected);
        assert_eq!(settings.oauth_username.as_deref(), Some("cinephile"));

        // Verify stored expiry didn't wrap negative.
        let stored = load_stored_auth(facade.storage().vault(), 1).unwrap();
        assert!(stored.tokens.unwrap().expires_at_epoch_ms > now_epoch_ms());

        server_task.abort();
    }

    #[tokio::test]
    async fn metadata_and_theme_edits_trigger_sync_pushes_when_authenticated() {
        let settings_pushes = Arc::new(AtomicUsize::new(0));
        let cred_pushes = Arc::new(AtomicUsize::new(0));
        let sp = Arc::clone(&settings_pushes);
        let cp = Arc::clone(&cred_pushes);

        let (base_url, server_task) = spawn_mock_http(move |method, path, _body| {
            if path.starts_with("/auth/v1/token") && method == "POST" {
                (
                    200,
                    serde_json::json!({
                        "access_token": "tok-sync",
                        "refresh_token": "ref-sync",
                        "token_type": "bearer",
                        "expires_in": 3600,
                        "user": { "id": "u-sync", "email": "sync@nuvio.tv" }
                    })
                    .to_string(),
                )
            } else if path.contains("sync_push_profile_settings_blob") {
                sp.fetch_add(1, Ordering::Relaxed);
                (200, "{}".to_owned())
            } else if path.contains("sync_push_provider_credentials") {
                cp.fetch_add(1, Ordering::Relaxed);
                (200, "{}".to_owned())
            } else if path.contains("sync_pull_profiles") {
                (
                    200,
                    serde_json::json!([
                        { "id": "p1", "user_id": "u-sync", "profile_index": 1, "name": "Main", "avatar_color_hex": "#1E88E5", "pin_enabled": false }
                    ])
                    .to_string(),
                )
            } else if path.contains("sync_pull_") || path.contains("get_") {
                (200, "[]".to_owned())
            } else {
                (200, "{}".to_owned())
            }
        })
        .await;

        let (_dir, _host, facade) = setup_facade("sync_push_edits", &base_url);
        facade.auth_sign_in_email("sync@nuvio.tv", "password123").await.unwrap();
        // Wait for initial pull_all_for_profile triggered by sign-in to settle.
        tokio::time::sleep(Duration::from_millis(120)).await;

        facade
            .metadata_set_tmdb_settings(TmdbSettingsPatch {
                enabled: Some(true),
                ..Default::default()
            })
            .await
            .unwrap();
        facade.metadata_set_tmdb_api_key("TMDB_TEST_KEY").await.unwrap();
        tokio::time::sleep(Duration::from_millis(750)).await;
        assert!(settings_pushes.load(Ordering::Relaxed) >= 1);
        assert!(cred_pushes.load(Ordering::Relaxed) >= 1);

        let before = settings_pushes.load(Ordering::Relaxed);
        facade
            .metadata_set_mdblist_settings(MdbListSettingsPatch {
                enabled: Some(true),
                ..Default::default()
            })
            .await
            .unwrap();
        facade.set_theme("ocean").unwrap();
        tokio::time::sleep(Duration::from_millis(750)).await;
        assert!(settings_pushes.load(Ordering::Relaxed) > before);

        server_task.abort();
    }

    #[tokio::test]
    async fn startup_requires_auth_then_respects_remember_last_default_off() {
        let (_dir, _host, facade) = setup_facade("startup_auto_enter", "http://127.0.0.1:9");
        let rt = crate::state::RuntimeInfo::collect("same-hwnd".to_owned(), Some(10.0), None);

        // 0. Unauthenticated / loading startup ALWAYS returns RequireAuth (never Enter).
        let boot_unauth = facade.bootstrap(9.0, rt.clone()).unwrap();
        assert_eq!(boot_unauth.startup_routing, RememberedStartupDto::RequireAuth);

        facade.auth_sign_in_offline_guest().await.unwrap();

        // 1. Fresh install defaults to remember_last_profile = false; single unlocked profile enters directly.
        let boot = facade.bootstrap(10.0, rt.clone()).unwrap();
        assert!(!boot.remember_last_profile);
        assert_eq!(
            boot.startup_routing,
            RememberedStartupDto::Enter { profile_index: 1 }
        );

        // 2. Legacy row with remember_last_profile_enabled=false stays false (upstream parity).
        facade
            .storage()
            .set_kv(
                nuvio_cloud::PROFILE_META_KV_KEY,
                r#"{"user_id":"u1","active_profile_index":1,"has_ever_selected_profile":false,"remember_last_profile_enabled":false}"#,
            )
            .unwrap();
        let boot_legacy = facade.bootstrap(11.0, rt.clone()).unwrap();
        assert!(!boot_legacy.remember_last_profile);
        assert_eq!(
            boot_legacy.startup_routing,
            RememberedStartupDto::Enter { profile_index: 1 }
        );

        // 3. Explicit remember_last = true with multi-profile & has_ever_selected_profile = false asks once.
        facade.profile_set_remember_last(true).await.unwrap();
        facade
            .profile_create(ProfileCreateInput {
                name: "Second".to_owned(),
                avatar_color_hex: "#43A047".to_owned(),
                avatar_id: None,
                avatar_url: None,
                uses_primary_addons: Some(false),
                uses_primary_plugins: Some(false),
            })
            .await
            .unwrap();
        let guest_uid = facade.auth_repo.state().user_id().unwrap_or_default().to_owned();
        facade
            .storage()
            .set_kv(
                nuvio_cloud::PROFILE_META_KV_KEY,
                &format!(
                    r#"{{"user_id":"{guest_uid}","active_profile_index":1,"has_ever_selected_profile":false,"remember_last_profile_enabled":true,"remember_last_profile_explicit":true}}"#
                ),
            )
            .unwrap();
        let _ = facade.profile_repo.load_cached().await;
        let boot_multi = facade.bootstrap(13.0, rt.clone()).unwrap();
        assert_eq!(boot_multi.startup_routing, RememberedStartupDto::ChooseProfile);

        facade.switch_profile_async(1).await.unwrap();
        let boot_after_same_select = facade.bootstrap(14.0, rt.clone()).unwrap();
        assert!(boot_after_same_select.has_ever_selected_profile);
        assert_eq!(
            boot_after_same_select.startup_routing,
            RememberedStartupDto::Enter { profile_index: 1 }
        );

        // 4. Explicit opt-out on multi-profile returns ChooseProfile.
        facade.profile_set_remember_last(false).await.unwrap();
        let _ = facade.profile_repo.load_cached().await;
        let boot_off = facade.bootstrap(14.5, rt.clone()).unwrap();
        assert!(!boot_off.remember_last_profile);
        assert_eq!(boot_off.startup_routing, RememberedStartupDto::ChooseProfile);

        // 5. PIN-enabled profile still requires Unlock (never bypassed).
        facade.profile_set_remember_last(true).await.unwrap();
        facade
            .storage()
            .with_conn(|conn| {
                conn.execute(
                    "UPDATE profiles SET pin_enabled = 1 WHERE profile_index = 1",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        let boot_locked = facade.bootstrap(15.0, rt).unwrap();
        assert_eq!(
            boot_locked.startup_routing,
            RememberedStartupDto::Unlock { profile_index: 1 }
        );
    }

    #[tokio::test]
    async fn guest_profile_list_avatars_uses_public_rpc_and_set_pin_stays_unlocked() {
        let seen_mem_rpc = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen_mem_srv = std::sync::Arc::clone(&seen_mem_rpc);
        let pushed_name = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let pushed_srv = std::sync::Arc::clone(&pushed_name);
        let (base_url, srv) = spawn_mock_http(move |method, path, _body| {
            if path.starts_with("/auth/v1/token") && method == "POST" {
                (
                    200,
                    serde_json::json!({
                        "access_token": "tok-access-1",
                        "refresh_token": "tok-refresh-1",
                        "token_type": "bearer",
                        "expires_in": 3600,
                        "user": { "id": "user-1", "email": "dev@nuvio.tv" }
                    })
                    .to_string(),
                )
            } else if path.contains("get_avatar_catalog") {
                (
                    200,
                    serde_json::json!([
                        {
                            "id": "av-1",
                            "display_name": "Hero",
                            "storage_path": "core/hero.png",
                            "category": "core",
                            "sort_order": 1,
                            "is_active": true,
                            "bg_color": "#1E88E5"
                        }
                    ])
                    .to_string(),
                )
            } else if path.contains("get_member_profile_avatar_catalog") {
                seen_mem_srv.store(true, std::sync::atomic::Ordering::SeqCst);
                (
                    401,
                    serde_json::json!({ "message": "should not call member rpc" }).to_string(),
                )
            } else if path.contains("sync_pull_profiles") {
                let name = if pushed_srv.load(std::sync::atomic::Ordering::SeqCst) {
                    "Primary Updated"
                } else {
                    "Primary"
                };
                (
                    200,
                    serde_json::json!([
                        { "id": "p1", "user_id": "user-1", "profile_index": 1, "name": name, "avatar_color_hex": "#1E88E5", "pin_enabled": false }
                    ])
                    .to_string(),
                )
            } else if path.contains("sync_push_profiles") {
                pushed_srv.store(true, std::sync::atomic::Ordering::SeqCst);
                (200, serde_json::json!({ "ok": true }).to_string())
            } else if path.contains("set_profile_pin") {
                (200, serde_json::json!({ "ok": true }).to_string())
            } else {
                (200, serde_json::json!({}).to_string())
            }
        })
        .await;
        let (_dir, _host, facade) = setup_facade("guest_avatars_pin", &base_url);
        facade.auth_sign_in_offline_guest().await.unwrap();

        let avatars = facade.profile_list_avatars().await.unwrap();
        assert_eq!(avatars.len(), 1);
        assert_eq!(avatars[0].id, "av-1");
        assert_eq!(avatars[0].image_url, "avatars/core/hero.png");
        assert!(!seen_mem_rpc.load(std::sync::atomic::Ordering::SeqCst));

        // Registered account: setting a PIN keeps the session unlocked for immediate edit/save.
        facade
            .auth_sign_in_email("dev@nuvio.tv", "secret123")
            .await
            .unwrap();
        let pin_res = facade.profile_set_pin(1, "1234", None).await.unwrap();
        assert!(pin_res.unlocked);
        assert!(facade.is_profile_unlocked(1));
        let updated = facade
            .profile_update(ProfileUpdateInput {
                profile_index: 1,
                name: "Primary Updated".to_owned(),
                avatar_color_hex: "#1E88E5".to_owned(),
                avatar_id: None,
                avatar_url: None,
                profile_background_id: None,
                profile_background_url: None,
                uses_primary_addons: Some(false),
                uses_primary_plugins: Some(false),
            })
            .await
            .unwrap();
        assert_eq!(updated.name, "Primary Updated");
        srv.abort();
    }

    #[tokio::test]
    async fn profile_delete_rejects_active_delete_when_all_remaining_profiles_pin_locked() {
        let (_dir, host, facade) = setup_facade("delete_locked_fallback", "");
        facade.auth_sign_in_offline_guest().await.unwrap();
        let created = facade
            .profile_create(ProfileCreateInput {
                name: "Secondary".to_owned(),
                avatar_color_hex: "#42A5F5".to_owned(),
                avatar_id: None,
                avatar_url: None,
                uses_primary_addons: Some(true),
                uses_primary_plugins: Some(false),
            })
            .await
            .unwrap();
        assert_eq!(created.profile_index, 2);

        facade.switch_profile_async(2).await.unwrap();
        assert_eq!(facade.active_profile_index(), 2);

        facade
            .storage()
            .with_conn(|conn| {
                conn.execute(
                    "UPDATE profiles SET pin_enabled = 1 WHERE profile_index = 1",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        facade.set_profile_unlocked(1, false);
        host.events.lock().unwrap().clear();

        let err = facade.profile_delete(2).await.unwrap_err();
        assert!(matches!(err, AppError::Auth(_)), "unexpected error: {err:?}");
        assert_eq!(facade.active_profile_index(), 2);
        let remaining = facade.profile_list().await.unwrap();
        assert_eq!(remaining.len(), 2);
        assert!(
            host.events
                .lock()
                .unwrap()
                .iter()
                .all(|e| !matches!(e, AppEvent::ProfilesChanged { .. })),
            "failed profile_delete must not emit ProfilesChanged"
        );

        facade.set_profile_unlocked(1, true);
        let after = facade.profile_delete(2).await.unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].profile_index, 1);
        assert_eq!(facade.active_profile_index(), 1);
    }

    #[tokio::test]
    async fn server_discover_and_use_custom_block_ssrf_before_connecting() {
        use std::sync::atomic::AtomicUsize;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let accepted = Arc::new(AtomicUsize::new(0));
        let accepted_srv = Arc::clone(&accepted);
        let srv = tokio::spawn(async move {
            loop {
                if listener.accept().await.is_ok() {
                    accepted_srv.fetch_add(1, Ordering::Release);
                }
            }
        });

        let (_dir, _host, facade) = setup_facade("server_ssrf", "http://127.0.0.1:9");

        let blocked_discover_urls = [
            format!("http://{addr}"),
            "http://10.0.0.1".to_owned(),
            "http://192.168.1.1".to_owned(),
            "http://169.254.169.254".to_owned(),
            format!("http://localhost:{}", addr.port()),
        ];
        for url in &blocked_discover_urls {
            let err = facade.server_discover(url).await.unwrap_err();
            assert!(
                matches!(err, AppError::InvalidArgument(_)),
                "expected InvalidArgument for {url}, got {err:?}"
            );
        }

        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            accepted.load(Ordering::Acquire),
            0,
            "server_discover must reject private/loopback hosts before connecting"
        );

        for bad_custom in [
            "http://127.0.0.1:54321",
            "http://169.254.169.254",
            "http://localhost:8080",
            "http://10.0.0.1",
            "http://192.168.1.1",
            "http://box.local",
            "http://box.internal",
            "ftp://selfhosted.example.com",
            "https://user:pass@selfhosted.example.com",
        ] {
            let err = facade
                .server_use_custom(DiscoveredServerDto {
                    version: 1,
                    service: "nuvio".to_owned(),
                    self_hosted: true,
                    backend_url: bad_custom.to_owned(),
                    publishable_key: "pub-key-1234".to_owned(),
                    publishable_key_hint: "••••1234".to_owned(),
                    capabilities: ServerCapabilitiesDto {
                        email_password_auth: true,
                        tv_login: false,
                        watch_party: false,
                    },
                    discovery_url: String::new(),
                    is_public_host: false,
                })
                .await
                .unwrap_err();
            assert!(
                matches!(err, AppError::InvalidArgument(_)),
                "expected InvalidArgument for custom server {bad_custom}, got {err:?}"
            );
        }

        srv.abort();
    }
}
