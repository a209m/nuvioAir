# NuvioDesktop 0.1.45-beta — Accounts, Auth, Local Storage, Profiles, Cloud Sync, Trackers, Watch Progress, Membership & Notifications

> **Audit scope**: Reference source `NuvioDesktop@0.1.45-beta` (`composeApp/Configuration/DesktopVersion.properties`: `VERSION_NAME=0.1.45-beta`, `VERSION_CODE=45`).
> **Note on VCS history**: The extracted reference directory has no `.git` repository, so commit `5e5ed53cd` cannot be read via `git show`. Versioned cache payload pruning is documented directly from `DesktopCache.kt` and all its callers in the snapshot.
> **Note on paths**: All source citations are relative to `composeApp/src/` unless stated otherwise. All details were read directly from source.

---

## 1. Auth & Supabase Integration

### 1.1 Dependencies & Compile-Time Configuration

Declared in `gradle/libs.versions.toml` and generated into `build/generated/runtime-config/kotlin` by `composeApp/build.gradle.kts:42-228`:

| Library / Config | Version / Keys | Source |
|---|---|---|
| `supabase-kt` (`postgrest-kt`, `auth-kt`, `functions-kt`, `storage-kt`, `realtime-kt`) | `3.4.1` | `gradle/libs.versions.toml:34,101-105` |
| `ktor` (`ktor-client-cio` on desktop, `ktor-client-okhttp`, `ktor-client-darwin`) | `3.4.1` | `gradle/libs.versions.toml:30,83-86` |
| `kotlinx-serialization-json` | `1.10.0` | `gradle/libs.versions.toml:27,79` |
| `kotlinx-atomicfu` | `0.32.1` | `gradle/libs.versions.toml:28,81` |
| `SupabaseConfig` (generated) | `URL`, `ANON_KEY`, `FALLBACK_URL` (from Gradle prop / env / `local.properties`) | `composeApp/build.gradle.kts:54-89,424-435` |
| `TraktConfig` (generated) | `CLIENT_ID`, `CLIENT_SECRET`, `REDIRECT_URI` (default `"nuvio://auth/trakt"`) | `composeApp/build.gradle.kts:123-132` |
| `SimklConfig` (generated) | `CLIENT_ID`, `REDIRECT_URI` (default `"nuvio://auth/simkl"`), `APP_NAME` (default `"nuvio"`) | `composeApp/build.gradle.kts:138-147` |
| `MdbListConfig` (generated) | `CLIENT_ID` | `composeApp/build.gradle.kts:166-173` |
| `TmdbConfig` (generated) | `API_KEY` | `composeApp/build.gradle.kts:110-117` |
| `AppVersionConfig` (generated) | `VERSION_NAME`, `VERSION_CODE`, `DESKTOP_VERSION_NAME`, `DESKTOP_VERSION_CODE` | `composeApp/build.gradle.kts:220-228` |
| User-Agent | `NuvioDesktop/0.1.45-beta` (`AppVersionPolicy.userAgentAppName` + `displayVersionName`) | `desktopMain/.../core/build/AppVersionPolicy.desktop.kt:3-8`, `commonMain/.../core/build/AppUserAgent.kt:3-4` |

### 1.2 Desktop Feature Flags Affecting Auth / Accounts / Notifications

From `desktopMain/kotlin/com/nuvio/app/core/build/AppFeaturePolicy.desktop.kt:7-27`:

- `pluginsEnabled = true`
- `downloadsEnabled = true`
- `notificationsEnabled = false`
- `supportersContributorsPageEnabled = true`
- `donationActionsEnabled = true`, `donationProgressEnabled = false`
- `accountDeletionEnabled = false` (note: `AuthRepository.deleteAccount()` exists in `commonMain`, disabled in desktop UI policy)
- `personalMediaAddonCopyEnabled = false`
- `p2pEnabled = true`, `usenetEnabled = true`
- `externalPlayerSupported = true`
- `inAppUpdaterEnabled = true`
- `customServerConnectionsEnabled = true`

### 1.3 Supported Auth Methods

Verified in `commonMain/kotlin/com/nuvio/app/core/auth/AuthRepository.kt`, `DeviceLinkAuthRepository.kt`, and `features/auth/AuthScreen.kt`:

| Method | Supported? | Exact Implementation |
|---|---|---|
| Email + Password Sign-Up | Yes | `AuthRepository.signUpWithEmail(email, password)` calls `SupabaseProvider.client.auth.signUpWith(Email)`. UI enforces `password.length >= 6` (`AuthScreen.kt:206`). |
| Email + Password Sign-In | Yes | `AuthRepository.signInWithEmail(email, password)` calls `SupabaseProvider.client.auth.signInWith(Email)`. |
| Device-Link / QR / TV Code Sign-In | Yes | `DeviceLinkAuthRepository.start()` (gated on `activeServer.capabilities.tvLogin`). Displays 6-char formatted code `XXX-XXX` (`formatDeviceLinkCode`), button to open `verification_uri_complete` in browser (`LocalUriHandler.openUri`). **No QR bitmap renderer** — desktop shows text code + "Open link" button (`DeviceLinkAuthSection.kt:75-120`). |
| Guest / Offline (Anonymous) Mode | Yes (Local-only) | `AuthRepository.signInAnonymously()` generates a local random UUID via `Uuid.random().toString()` and stores it in `nuvio_auth.properties` (`anonymous_user_id`). **Does NOT call Supabase anonymous auth.** All cloud sync RPCs check `!state.isAnonymous` and skip remote calls. |
| OAuth Social Providers (Google/Apple/GitHub/Discord) | **No** | Not present in `AuthRepository.kt` or `AuthScreen.kt`. |
| Magic Link / Email OTP / Password Reset | **No** | Not present in `AuthRepository.kt` or `AuthScreen.kt`. |
| Account Deletion | Exists in `commonMain`, disabled on desktop | `AuthRepository.deleteAccount()` invokes Edge Function `"delete-account"`, calls `auth.signOut()`, wipes local state. Desktop sets `AppFeaturePolicy.accountDeletionEnabled = false`. |
| Custom Self-Hosted Server Connection | Yes | `ServerDiscoveryService.discover(input)` fetches `/.well-known/nuvio` (HTTPS enforced if input was HTTPS, max 64 KB, 15 s timeout, refuses official hosts `SupabaseConfig.URL` & `https://api.nuvio.tv`). |

#### Device-Link Auth Flow (Exact Protocol)
Source: `commonMain/kotlin/com/nuvio/app/core/auth/DeviceLinkAuthRepository.kt:52-229`:
1. Generate random `nonce = Uuid.random().toString()`.
2. Determine `redirect_base_url`:
   - Official server: `"https://nuvio.tv/link"`
   - Custom server: `"${backendUrl.trimEnd('/')}/link"`
3. Call RPC `start_device_login_session`:
   ```json
   {
     "p_device_nonce": "<uuid>",
     "p_redirect_base_url": "https://nuvio.tv/link",
     "p_device_name": "<COMPUTERNAME|HOSTNAME|InetAddress.localHost.hostName>",
     "p_device_type": "mobile"
   }
   ```
   *(Note: Desktop sends `"p_device_type": "mobile"` verbatim because the function lives in shared `commonMain`.)*
   Response list item: `{ "device_code": String, "user_code": String, "verification_uri_complete": String, "poll_interval_seconds": Int (default 3) }`.
4. Poll every `poll_interval_seconds.coerceIn(2, 10) * 1000L` ms, max `120` attempts, abort on `3` consecutive failures:
   RPC `poll_tv_login_session`:
   ```json
   { "p_code": "<device_code>", "p_device_nonce": "<uuid>" }
   ```
   Response list item: `{ "status": "pending" | "approved" | ... }`. Any value other than `"pending"` / `"approved"` fails with `DeviceLinkAuthFailure.Expired`.
5. On `"approved"`, invoke Edge Function `tv-logins-exchange`:
   ```json
   { "code": "<device_code>", "device_nonce": "<nonce>" }
   ```
   Response: `{ "access_token": String, "refresh_token": String, "token_type": String?, "expires_in": Long?, "user": UserInfo? }`.
   If `user` is null, fetches via `auth.retrieveUser(result.accessToken)`. Imports session via `auth.importSession(UserSession(...))` with `tokenType` defaulting to `"bearer"`.

#### Self-Hosted Server Discovery Schema (`/.well-known/nuvio`)
Source: `commonMain/kotlin/com/nuvio/app/core/network/ServerDiscovery.kt:32-113`:
```json
{
  "version": 1,
  "service": "nuvio",
  "self_hosted": true,
  "backend_url": "https://example.com",
  "publishable_key": "<anon-or-publishable-key>",
  "capabilities": {
    "email_password_auth": true,
    "tv_login": false,
    "watch_party": false
  }
}
```
Validation rules: `version == 1`; `service.equals("nuvio", ignoreCase = true)`; `self_hosted == true`; `backend_url` is HTTP(S) without userinfo (`@`), query params, or fragment; `publishable_key` non-blank; `capabilities.email_password_auth == true`. Rejects hosts matching `SupabaseConfig.URL` or `https://api.nuvio.tv`.

Server switch flow (`features/auth/ServerConnectionController.kt:101-127`):
1. `AuthRepository.prepareForServerSwitch()` (clears anonymous ID, `had_account_session`, calls `auth.clearSession()`).
2. `ServerConfigurationRepository.saveCustom()` or `useOfficial()`.
3. `SupabaseProvider.reset()` (closes cached client, clears rate-limit cooldown).
4. `AuthRepository.reinitialize()`.
5. `NetworkStatusRepository.requestRefresh(force = true)`.

### 1.4 Fallback URL, Retry & Rate-Limit Logic

Sources: `commonMain/kotlin/com/nuvio/app/core/network/SupabaseEndpointConfig.kt`, `SupabaseProvider.kt`, `BackendRateLimit.kt`.

- **Client setup (`SupabaseProvider.kt:40-124`)**:
  - Installs `BackendRateLimitPlugin`, `HttpRequestRetry`, `defaultRequest` (`User-Agent`), `WebSockets` (`KotlinxWebsocketSerializationConverter(supabaseJson)`).
  - Installs Supabase modules: `Auth`, `Postgrest`, `Functions`, `Storage`, `Realtime`.
  - Realtime `customUrl`: converts `https://` → `wss://`, `http://` → `ws://`, appends `/realtime/v1?nuvio_realtime=1`, `reconnectDelay = 3.seconds`, custom `RealtimeSocketFactory` (`RealtimeSocketFactory.kt:11-39`) that replays an unanswered Phoenix `"heartbeat"` frame (same `ref`) after websocket reconnect.
- **Fallback URL (`SupabaseEndpointConfig.kt:3-75`)**:
  - Only active when `fallbackBackendUrl` (`SupabaseConfig.FALLBACK_URL` for official; `null` for custom servers) is non-blank and differs from `backendUrl`.
  - Prefix-replaces `primaryBaseUrl` with `fallbackBaseUrl` preserving path and query.
  - Eligible HTTP statuses: `502`, `503`, `504`, `520..526`.
  - Eligible exception text markers (case-insensitive across cause chain): `"ssl"`, `"tls"`, `"certificate"`, `"certpath"`, `"handshake"`, `"timeout"`, `"timed out"`, `"connection reset"`, `"failed to connect"`, `"unable to resolve host"`, `"network is unreachable"`, `"closed"`.
- **Safe retry whitelist (`BackendRateLimit.kt:71-136`)**:
  - Max retries: `1` (both exception retry and HTTP retry).
  - Allowed methods: `GET`, `HEAD`, or `POST` to `/rpc/<name>` where `<name>` starts with `"sync_pull_"` or `"sync_get_"`, OR is in:
    `get_avatar_catalog`, `get_member_profile_avatar_catalog`, `get_member_profile_background_catalog`, `get_my_member_access`, `get_my_membership_overview`, `get_sync_code`, `get_sync_overview`, `get_sync_owner`.
  - Non-read RPCs (pushes, deletes, auth writes) are **never** retried automatically.
- **Global cooldown (`BackendRateLimitCoordinator`, `BackendRateLimit.kt:15-119`)**:
  - Triggered by HTTP `429` or HTTP `503` with non-blank `Retry-After`.
  - Parses `Retry-After` as integer seconds or HTTP GMT date; fallback `1_000L` ms.
  - Exponential retry delay (when status is 429 or 503): `(1_000L shl retryCount.coerceIn(0, 5)).coerceAtMost(30_000L)` ms, overridden by `Retry-After` if present, plus random jitter `0..1_000L` ms.
  - Fallback URL rewrite is **suppressed** when `shouldApplyBackendCooldown` is true (so a 429/503+Retry-After respects cooldown rather than hammering the fallback origin).
- **Generic API HTTP client (`core/network/ApiHttpClient.kt`, `desktopMain/.../ApiHttpClient.desktop.kt`)**:
  - Ktor `CIO` engine, `followRedirects = false`, `expectSuccess = false`, `requestTimeoutMillis = 30_000`, `connectTimeoutMillis = 15_000`, `socketTimeoutMillis = 30_000`, bounded response cap `API_RESPONSE_MAX_BYTES = 16 * 1024 * 1024` (16 MB).
  - `DesktopIPv4FirstDns.kt`: OkHttp `Dns` decorator sorting `Inet4Address` before IPv6.
- **Network reachability probe (`core/network/NetworkStatusRepository.kt:59-174`)**:
  - `REQUEST_TIMEOUT_MS = 4_500L`, `FOREGROUND_REFRESH_DELAY_MS = 6_000L`, `FOREGROUND_FAILURE_CONFIRM_DELAY_MS = 2_000L`.
  - Stage 1 (internet): GET `https://www.gstatic.com/generate_204`, fallback GET `https://cloudflare.com/cdn-cgi/trace`. Any HTTP `100..599` counts as reachable.
  - Stage 2 (backend): GET each URL in `SupabaseEndpointConfig.restEndpointUrls()` (`/rest/v1/` on primary + fallback) with header `apikey: <publishableKey>`.
  - Conditions: `Unknown`, `Checking`, `Online`, `NoInternet`, `ServersUnreachable`.

### 1.5 Token Refresh, Session Validation & Desktop Session Storage

- **Auth state machine (`core/auth/AuthModels.kt`, `AuthRepository.kt:46-260`)**:
  - States: `Loading`, `Unauthenticated`, `Authenticated(userId, email, isAnonymous)`.
  - `initialize()` loads `anonymous_user_id` from `nuvio_auth.properties`. If present, immediately emits `Authenticated(savedAnonId, null, isAnonymous = true)` and ignores Supabase `sessionStatus`.
  - Otherwise collects `SupabaseProvider.client.auth.sessionStatus`:
    - `Initializing` → `Loading`
    - `RefreshFailure` → ignored (keeps current cached state)
    - `NotAuthenticated` → if `had_account_session == true`, calls `resetAfterLostSession()` (wipes local data, sets `signed_out_notice = true`, sets `_error`, emits `Unauthenticated`); else emits `Unauthenticated`.
    - `Authenticated` → runs `validateRemoteSession(userId)` once per `userId` via `auth.retrieveUserForCurrentSession(false)`.
      - If error contains `"jwt expired"` (`AuthSessionErrors.kt:35`), attempts `refreshCurrentSession()` under `refreshMutex`.
      - Clears local session ONLY on confirmed invalid refresh (HTTP `400/401/403` + markers: `"invalid refresh token"`, `"refresh token is not valid"`, `"refresh token not found"`, `"refresh_token_not_found"`, `"invalid_grant"`, `"session not found"`, `"session_not_found"`, `"invalid session"`) OR `isInvalidSessionError()` (HTTP `401`, markers `"invalid token"`, `"invalid jwt"`, `"user not found"`, `"user does not exist"`, or deleted-account / FK error markers in `AuthSessionErrors.kt:5-58`).
      - Transient/network errors keep cached auth state.
- **Session storage on desktop — Critical finding**:
  - `SupabaseProvider.kt:113` calls `install(Auth)` with **default settings** (no custom `sessionManager` configured anywhere in the repo).
  - On JVM/Desktop, `io.github.jan-tennert.supabase:auth-kt:3.4.1` defaults to `SettingsSessionManager` backed by `multiplatform-settings` JVM (`java.util.prefs.Preferences`, i.e., Windows Registry `HKCU\Software\JavaSoft\Prefs`, macOS `~/Library/Preferences`, Linux `~/.java/.userPrefs`) — **plaintext/unencrypted**, NOT OS Keychain, Windows DPAPI, or libsecret/SecretService!
  - App-level auth flags (`anonymous_user_id`, `had_account_session`, `signed_out_notice`) live in plaintext `DesktopStorage.store("nuvio_auth")` (`nuvio_auth.properties`).
  - **Rebuild note**: Because `LocalAccountDataCleaner.wipe()` calls `DesktopStorage.wipe()` plus `auth.signOut()`/`clearSession()`, be sure to clear the Supabase auth session store explicitly on sign-out/wipe as Nuvio does (a plain file-dir delete won't clear `java.util.prefs`!).

### 1.6 Device Session Registration

Source: `commonMain/kotlin/com/nuvio/app/core/auth/DeviceSessionRegistration.kt`, `desktopMain/.../DeviceSessionRegistration.desktop.kt`.
- Called on startup (`AppGate.kt:179`, `force = true`) and foreground (`MainAppContent.kt:728`, throttled by `REGISTRATION_INTERVAL = 15.minutes` monotonic clock).
- Skips anonymous users.
- Calls RPC `register_current_device`:
  ```json
  {
    "p_installation_id": "<SyncClientIdentity.currentClientId()>",
    "p_client_name": "Nuvio Desktop",
    "p_client_version": "<AppVersionConfig.VERSION_NAME>",
    "p_platform": "<os.name> <os.version>",
    "p_device_name": "<COMPUTERNAME | HOSTNAME | InetAddress.localHost.hostName>"
  }
  ```

### 1.7 Complete Supabase Surface Inventory (100% Cloud Compatibility)

Scanned across all `.kt` files in `commonMain`, `fullCommonMain`, and `desktopMain`.

#### Direct PostgREST Tables
| Table | Operation | Filter / Order | Source |
|---|---|---|---|
| `addons` | `SELECT *` | `eq("profile_id", currentProfileId)`, `order("sort_order", ASC)` | `features/addons/AddonRepository.kt:127-132` |
| `plugins` | `SELECT *` | `eq("profile_id", currentProfileId)`, `order("sort_order", ASC)` | `fullCommonMain/.../features/plugins/PluginRepository.kt:139-144` |

*(Every other entity uses RPCs exclusively.)*

#### Edge Functions
| Function | Payload | Response | Source |
|---|---|---|---|
| `tv-logins-exchange` | `{ "code": String, "device_nonce": String }` | `{ "access_token", "refresh_token", "token_type"?, "expires_in"?, "user"? }` | `core/auth/DeviceLinkAuthRepository.kt:175` |
| `delete-account` | (empty, auth bearer header) | (status only) | `core/auth/AuthRepository.kt:264` *(UI disabled on desktop)* |

#### Storage Buckets
| Bucket | Access | Usage & Cache Key | Source |
|---|---|---|---|
| `avatars` | Public | `GET /storage/v1/object/public/avatars/<storagePath>` | `features/profiles/ProfileModels.kt:99` |
| `membership-profile-backgrounds` | Authenticated (`downloadAuthenticated`) | Landscape `<id>-v<assetVersion>.png`, Portrait `<id>-portrait-v<assetVersion>.png` | `features/membership/ProfileBackgroundRepository.kt:24,218-221` |
| `membership-profile-avatars` | Authenticated (`downloadAuthenticated`) + `createSignedUrl(path, 1.days)` for Watch Party sharing | `<id>-v<assetVersion>.<ext>` | `features/profiles/AvatarRepository.kt:33,86,214` |

#### Realtime Channels
| Channel | Mode | Events | Source |
|---|---|---|---|
| `watch-party:<partyId>` | Private (`isPrivate = true`), `receiveOwnBroadcasts = false`, `acknowledgeBroadcasts = false`, presence `key = memberId` | `PARTY_EVENTS`: `state`, `state_request`, `status`, `control`, `member_joined`, `member_left`, `ended`, `media`, `stream`, `chat`; `COMPANION_EVENTS`: `chat`, `media`, `member_left`, `ended` | `features/party/PartyChannel.kt:33-84` |

#### All RPC Functions & Payload Schemas

| Domain | RPC Name | Request Parameters | Response Schema | Source |
|---|---|---|---|---|
| **Auth / Device** | `start_device_login_session` | `p_device_nonce`, `p_redirect_base_url`, `p_device_name`, `p_device_type` | `List<{ device_code, user_code, verification_uri_complete, poll_interval_seconds }>` | `core/auth/DeviceLinkAuthRepository.kt:113` |
| **Auth / Device** | `poll_tv_login_session` | `p_code`, `p_device_nonce` | `List<{ status }>` | `core/auth/DeviceLinkAuthRepository.kt:138` |
| **Auth / Device** | `register_current_device` | `p_installation_id`, `p_client_name`, `p_client_version`, `p_platform`, `p_device_name` | void | `core/auth/DeviceSessionRegistration.kt:51` |
| **Profiles** | `sync_pull_profiles` | (none) | `List<NuvioProfile>` | `features/profiles/ProfileRepository.kt:141` |
| **Profiles** | `sync_push_profiles` | `p_client_max_profiles` (`6`), `p_profiles` (`List<ProfilePushPayload>`), `p_origin_client_id` | void | `features/profiles/ProfileRepository.kt:242` |
| **Profiles** | `sync_delete_profile_data` | `p_profile_id`, `p_origin_client_id` | void | `features/profiles/ProfileRepository.kt:364` |
| **Profiles / PIN** | `verify_profile_pin` | `p_profile_id`, `p_pin` | `{ unlocked, retry_after_seconds, message? }` | `features/profiles/ProfileRepository.kt:384` |
| **Profiles / PIN** | `set_profile_pin` | `p_profile_id`, `p_pin`, `p_current_pin`? | void | `features/profiles/ProfileRepository.kt:408` |
| **Profiles / PIN** | `clear_profile_pin` | `p_profile_id`, `p_current_pin`? | void | `features/profiles/ProfileRepository.kt:429` |
| **Profiles / PIN** | `clear_profile_pin_with_account_password` | `p_account_password`, `p_profile_id` | void | `features/profiles/ProfileRepository.kt:446` |
| **Profiles / PIN** | `sync_pull_profile_locks` | (none) | `List<{ profile_index, pin_enabled, pin_locked_until? }>` | `features/profiles/ProfileRepository.kt:456` |
| **Avatars / Assets** | `get_avatar_catalog` | (none) | `List<{ id, display_name, storage_path, category, sort_order, is_active, bg_color? }>` | `features/profiles/AvatarRepository.kt:167` |
| **Avatars / Assets** | `get_member_profile_avatar_catalog` | (none) | `List<{ id, display_name, storage_path, category, sort_order, bg_color?, asset_version }>` | `features/profiles/AvatarRepository.kt:190` |
| **Avatars / Assets** | `get_member_profile_background_catalog` | (none) | `List<{ id, display_name, storage_path, portrait_storage_path?, asset_version }>` | `features/membership/ProfileBackgroundRepository.kt:53` |
| **Membership** | `get_my_member_access` | (none) | `List<{ tier, entitlements: List<String> }>` | `features/membership/MemberAccessRemoteDataSource.kt:10` |
| **Membership** | `get_my_membership_overview` | (none) | `List<MembershipOverviewResponse>` (22 fields, see §7.1) | `features/membership/MembershipOverviewRemoteDataSource.kt:11` |
| **Settings** | `sync_pull_profile_settings_blob` | `p_profile_id`, `p_platform` (`"desktop"` or `"mobile"`) | `List<{ profile_id, settings_json, updated_at? }>` | `core/sync/ProfileSettingsSync.kt:128` |
| **Settings** | `sync_push_profile_settings_blob` | `p_profile_id`, `p_platform`, `p_settings_json` (`MobileProfileSettingsBlob`), `p_origin_client_id` | void | `core/sync/ProfileSettingsSync.kt:240` |
| **Credentials** | `sync_pull_provider_credentials` | `p_profile_id` | `List<{ provider, credential_json, updated_at? }>` | `core/sync/ProviderCredentialSync.kt:136` |
| **Credentials** | `sync_push_provider_credentials` | `p_profile_id`, `p_credentials` (`List<{ provider, credential_json }>`), `p_origin_client_id` | void | `core/sync/ProviderCredentialSync.kt:124` |
| **Addons / Plugins** | `sync_push_addons` | `p_profile_id`, `p_addons` (`List<{ url, name, enabled, sort_order }>`), `p_origin_client_id` | void | `features/addons/AddonRepository.kt:407` |
| **Addons / Plugins** | `sync_push_plugins` | `p_profile_id`, `p_plugins` (`List<{ url, name, enabled, sort_order }>`) *(no origin client id)* | void | `fullCommonMain/.../plugins/PluginRepository.kt:536` |
| **Media Servers** | `sync_pull_media_servers` | `p_profile_id` | `List<{ servers_json: List<SyncedServer> }>` | `core/sync/MediaServerSync.kt:109` |
| **Media Servers** | `sync_push_media_servers` | `p_profile_id`, `p_servers`, `p_origin_client_id` | void | `core/sync/MediaServerSync.kt:117` |
| **Library** | `sync_pull_library` | `p_profile_id`, `p_limit` (`500`), `p_offset` | `List<LibrarySyncItem>` | `features/library/sync/SupabaseLibrarySyncAdapter.kt:34` |
| **Library** | `sync_get_library_delta_cursor` | `p_profile_id` | `Long` | `SupabaseLibrarySyncAdapter.kt:44` |
| **Library** | `sync_pull_library_delta` | `p_profile_id`, `p_since_event_id`, `p_limit` (`500`) | `List<LibraryDeltaSyncItem>` | `SupabaseLibrarySyncAdapter.kt:59` |
| **Library** | `sync_push_library_items` | `p_profile_id`, `p_items` (`List<LibrarySyncItem>`), `p_origin_client_id` | void (batched by 500) | `SupabaseLibrarySyncAdapter.kt:80` |
| **Library** | `sync_delete_library_items` | `p_profile_id`, `p_keys` (`List<{ content_id, content_type }>`), `p_origin_client_id` | void (batched by 500) | `SupabaseLibrarySyncAdapter.kt:94` |
| **Watch Progress** | `sync_get_watch_progress_delta_cursor` | `p_profile_id` | `Long` | `features/watching/sync/SupabaseProgressSyncAdapter.kt:27` |
| **Watch Progress** | `sync_pull_watch_progress_delta` | `p_profile_id`, `p_since_event_id`, `p_limit` (`900`) | `List<WatchProgressDeltaSyncEntry>` | `SupabaseProgressSyncAdapter.kt:41` |
| **Watch Progress** | `sync_pull_watch_progress` | `p_profile_id`, `p_since_last_watched`?, `p_limit`? | `List<WatchProgressSyncEntry>` | `SupabaseProgressSyncAdapter.kt:73` |
| **Watch Progress** | `sync_push_watch_progress` | `p_profile_id`, `p_entries` (`List<WatchProgressSyncEntry>`), `p_origin_client_id` | void | `SupabaseProgressSyncAdapter.kt:112` |
| **Watch Progress** | `sync_delete_watch_progress` | `p_profile_id`, `p_keys` (`List<String>` `progress_key`), `p_origin_client_id` | void | `SupabaseProgressSyncAdapter.kt:125` |
| **Watched** | `sync_get_watched_items_delta_cursor` | `p_profile_id` | `Long` | `features/watching/sync/SupabaseWatchedSyncAdapter.kt:27` |
| **Watched** | `sync_pull_watched_items_delta` | `p_profile_id`, `p_since_event_id`, `p_limit` (`900`) | `List<WatchedDeltaSyncItem>` | `SupabaseWatchedSyncAdapter.kt:41` |
| **Watched** | `sync_pull_watched_items` | `p_profile_id`, `p_page` (1-indexed), `p_page_size` (`900`) | `List<WatchedSyncItem>` | `SupabaseWatchedSyncAdapter.kt:69` |
| **Watched** | `sync_push_watched_items` | `p_profile_id`, `p_items` (`List<WatchedSyncItem>`), `p_origin_client_id` | void | `SupabaseWatchedSyncAdapter.kt:108` |
| **Watched** | `sync_delete_watched_items` | `p_profile_id`, `p_keys` (`List<{ content_id, season?, episode? }>`), `p_origin_client_id` | void | `SupabaseWatchedSyncAdapter.kt:127` |
| **Collections** | `sync_pull_collections` | `p_profile_id` | `List<{ collections_json }>` | `features/collection/CollectionSyncService.kt:53` |
| **Collections** | `sync_push_collections` | `p_profile_id`, `p_collections_json`, `p_origin_client_id` | void | `CollectionSyncService.kt:123` |
| **Home Catalog** | `sync_pull_home_catalog_settings` | `p_profile_id`, `p_platform` (`"home_catalog_shared"`) | `List<{ profile_id, settings_json }>` | `features/home/HomeCatalogSettingsSyncService.kt:202` |
| **Home Catalog** | `sync_push_home_catalog_settings` | `p_profile_id`, `p_platform` (`"home_catalog_shared"`), `p_settings_json`, `p_origin_client_id` | void | `HomeCatalogSettingsSyncService.kt:160` |
| **Calendar** | `sync_pull_calendar_series` | `p_profile_id`, `p_since`? | `List<CalendarRemoteSeries>` | `features/calendar/CalendarSync.kt:56` |
| **Calendar** | `sync_push_calendar_series` | `p_profile_id`, `p_series` (chunked by `100`) | void | `CalendarSync.kt:66` |
| **Watch Party** | `watch_party_create`, `watch_party_join`, `watch_party_link_profile`, `watch_party_preview`, `watch_party_heartbeat`, `watch_party_update`, `watch_party_leave`, `watch_party_end`, `watch_party_set_host_only`, `watch_party_remove_member`, `watch_party_send_message`, `watch_party_list_messages`, `watch_party_clock`, `watch_party_enabled` | See `features/party/PartyApi.kt:30-137` (falls back if `PGRST202` missing `p_profile_index`) | `PartySnapshot` / `PartyPreview` / `PartyChat*` / `Long` / `Boolean` | `features/party/PartyApi.kt:30-146` |

*(Also referenced in `BackendRateLimit.kt:132-135` safe-read allowlist: `get_sync_code`, `get_sync_overview`, `get_sync_owner` — no callers in desktop Kotlin source.)*

#### Exact Wire DTO Schemas (Core Sync Entities)

```json
// LibrarySyncItem (SupabaseLibrarySyncAdapter.kt:101-118)
{
  "content_id": "tt1234567",
  "content_type": "movie|series",
  "name": "Title",
  "poster": "https://...|null",
  "poster_shape": "POSTER|SQUARE|LANDSCAPE",
  "background": "https://...|null",
  "logo": "https://...|null",
  "description": "...|null",
  "release_info": "2024|null",
  "imdb_rating": 8.2,
  "genres": ["Drama"],
  "addon_base_url": "https://...|null",
  "added_at": 1700000000000,
  "status": "watching|plantowatch|hold|completed|dropped|null",
  "status_updated_at": 1700000000000
}
// LibraryDeltaSyncItem adds: "event_id": Long, "operation": "upsert"|"delete"

// WatchProgressSyncEntry (SupabaseProgressSyncAdapter.kt:130-140)
{
  "content_id": "tt1234567",
  "content_type": "series",
  "video_id": "tt1234567:1:2",
  "season": 1,
  "episode": 2,
  "position": 120000,
  "duration": 2700000,
  "last_watched": 1700000000000,
  "progress_key": "tt1234567_s1e2"
}
// WatchProgressDeltaSyncEntry adds: "event_id": Long, "operation": "upsert"|"delete"

// WatchedSyncItem (SupabaseWatchedSyncAdapter.kt:131-138)
{
  "content_id": "tt1234567",
  "content_type": "series",
  "title": "Episode Title",
  "season": 1,
  "episode": 2,
  "watched_at": 1700000000000
}
// WatchedDeltaSyncItem adds: "event_id": Long, "operation": "upsert"|"delete"
// WatchedDeleteKey: { "content_id": String, "season": Int?, "episode": Int? }

// MobileProfileSettingsBlob v4 (core/sync/ProfileSettingsSync.kt:405-446)
{
  "version": 4,
  "features": {
    "theme_settings": { "<key>": { "type": "string|boolean|int|float|string_set", "value": ... } },
    "poster_card_style_settings_payload": "<raw JSON string>",
    "custom_poster_url_pattern": "",
    "custom_poster_enabled_screens": "comma,separated,keys",
    "card_depth_style_settings_payload": "<raw JSON string>",
    "player_settings": { "<typed envelope map, credentials stripped>" },
    "stream_badge_settings": { "<typed envelope map>" },
    "debrid_settings": { "<typed envelope map, credentials stripped>" },
    "tmdb_settings": { "<typed envelope map, credentials stripped>" },
    "mdblist_settings": { "<typed envelope map, credentials stripped>" },
    "meta_screen_settings_payload": "<raw JSON string>",
    "collection_mobile_settings_payload": "<raw JSON string>",
    "continue_watching_settings_payload": "<raw JSON string>",
    "trakt_settings_payload": "<raw JSON string>",
    "trakt_comments_settings": { "trakt_comments_enabled": { "type": "boolean", "value": true } },
    "notifications_settings": { "episode_release_alerts_enabled": false }
  }
}

// SyncHomeCatalogPayload (features/home/HomeCatalogSettingsSyncService.kt:29-45)
{
  "show_catalog_type": true,
  "hide_unreleased_content": false,
  "items": [{
    "addon_id": "...", "type": "movie", "catalog_id": "top",
    "enabled": true, "order": 0, "custom_title": "",
    "is_collection": false, "collection_id": "", "key": ""
  }]
}

// Provider credentials payload (core/sync/ProviderCredentialSync.kt:140-150)
// provider IDs: "debrid:<providerId>", "tmdb", "mdblist", "animeskip", "introdb"
// field: "client_id" for "animeskip", "api_key" for all others
{
  "p_profile_id": 1,
  "p_credentials": [{ "provider": "tmdb", "credential_json": { "api_key": "..." } }],
  "p_origin_client_id": "nuvio-mobile-<32 alnum>"
}
```

---

## 2. Local Storage & Cache Architecture (Desktop)

### 2.1 OS Directory Paths

Source: `desktopMain/kotlin/com/nuvio/app/core/storage/DesktopStorage.kt:49-79`:

| OS | App Data / Config Dir (`DesktopStorage.rootDir`) | Cache Dir (`DesktopStorage.cacheDir`) |
|---|---|---|
| **Windows** | `%APPDATA%\Nuvio` (fallback `~/AppData/Roaming/Nuvio`) | `%LOCALAPPDATA%\Nuvio\Cache` (fallback `~/AppData/Local/Nuvio/Cache`) |
| **macOS** | `~/Library/Application Support/Nuvio` | `~/Library/Caches/Nuvio` |
| **Linux / other** | `$XDG_CONFIG_HOME/nuvio` (fallback `~/.config/nuvio`) | `$XDG_CACHE_HOME/nuvio` (fallback `~/.cache/nuvio`) |
| **Cache fallback** | — | `${java.io.tmpdir}/nuvio-cache` (if `resolveCacheDir()` throws) |

### 2.2 Storage Format, Atomicity & Encryption

- **Format**: Each named store `DesktopStorage.store(name)` maps to `<rootDir>/<name>.properties` using standard JVM `java.util.Properties` (ISO-8859-1 with `\uXXXX` escapes, comment `"Nuvio desktop preferences"`). Complex objects are stored as serialized `kotlinx.serialization.json` strings inside property values; string sets are JSON string arrays (`DesktopStorage.kt:132-139`).
- **Atomicity**: Writes go through `DesktopCache.writeAtomically(file)` (`DesktopCache.kt:83-101`): creates temp file `<filename>*.part` in parent dir, writes contents, attempts `Files.move(..., ATOMIC_MOVE, REPLACE_EXISTING)`, falls back to non-atomic `REPLACE_EXISTING`, deletes `.part` in `finally`.
- **In-memory caching**: Each `Store` lazily loads once (`loaded` flag), synchronized per `Store`. `DesktopStorage.wipe()` clears all cached stores in memory and recursively deletes everything inside `rootDir` (note: does NOT wipe `cacheDir` or JVM `java.util.prefs`).
- **Encryption / obfuscation**: **NONE** in `DesktopStorage` on desktop. All `.properties` files are plaintext, including:
  - Debrid API keys (`nuvio_debrid_settings.properties`)
  - TMDB / MDBList / IntroDB / AnimeSkip keys
  - Trakt OAuth tokens (`nuvio_trakt_auth.properties`)
  - Simkl OAuth tokens & PKCE verifier (`nuvio_simkl_auth.properties`)
  - MDBList OAuth tokens (`nuvio_mdblist_auth.properties`)
  - Usenet source credentials/passwords (`nuvio_usenet_sources.properties` — note the comment in `UsenetRepository.kt:21` mentioning encrypted keystore storage applies to mobile, whereas `DesktopUsenetSourceStorage` at `UsenetStorage.desktop.kt:6-30` stores plain JSON in `DesktopStorage`!).
  - Media server credentials (`server_credentials.properties`)
  - Profile PIN offline cache (`nuvio_profile_pin_cache.properties`): stores `{ salt, digest, profileUpdatedAt }` using SHA-256 hex of `"profile:<profileIndex>:<salt>:<pin>"` (`ProfilePinCache.kt:14-16`, `ProfilePinCrypto.desktop.kt:6-10`).

### 2.3 Complete Desktop Store File Inventory

Every `DesktopStorage.store("<name>")` call found in `desktopMain`:

- **Auth / Network / Sync**: `nuvio_auth`, `server_configuration`, `nuvio_sync_client_identity`, `nuvio_member_access`
- **Profiles**: `nuvio_profiles`, `nuvio_avatars`, `nuvio_profile_pin_cache`
- **Core Content & Tracking**: `nuvio_addons`, `nuvio_plugins`, `nuvio_library`, `nuvio_library_display_settings`, `nuvio_collections`, `nuvio_collection_mobile_settings`, `nuvio_watched`, `nuvio_watch_progress`, `nuvio_continue_watching_enrichment`, `nuvio_continue_watching_preferences`, `nuvio_resume_prompt`, `nuvio_calendar`, `nuvio_episode_release_notifications`, `nuvio_downloads`, `server_credentials`
- **Trackers**: `nuvio_trakt_auth`, `nuvio_trakt_library`, `nuvio_trakt_settings`, `nuvio_trakt_sync`, `nuvio_trakt_episode_mappings`, `nuvio_trakt_comments`, `nuvio_simkl_auth`, `nuvio_simkl_sync`, `nuvio_mdblist_auth`, `nuvio_mdblist_settings`, `nuvio_mdblist_sync`
- **Settings / UI / Caches**: `nuvio_theme_settings`, `nuvio_custom_poster_url`, `nuvio_card_depth_style`, `nuvio_poster_card_style`, `nuvio_home_catalog_settings`, `nuvio_meta_screen_settings`, `nuvio_season_view_mode`, `nuvio_debrid_settings`, `nuvio_tmdb_settings`, `nuvio_player_settings`, `nuvio_player_track_preferences`, `nuvio_player_runtime`, `nuvio_window_state`, `nuvio_stream_badge_settings`, `nuvio_binge_group_cache`, `nuvio_stream_link_cache`, `nuvio_discover_selection`, `nuvio_search_history`, `episode_shuffle`, `audio_sync_settings`, `nuvio_autosync_settings`, `torrent_settings`, `nuvio_controller_input`, `nuvio_controller_sound`, `nuvio_app_icon`, `nuvio_desktop_renderer`, `nuvio_desktop_tray_settings`, `nuvio_discord_rich_presence`, `nuvio_sentry_settings`, desktop updater store (`AppUpdaterPlatform.desktop.kt:39`)
- **Usenet**: `nuvio_usenet_sources`, `nuvio_usenet_performance`, `nuvio_usenet_indexer_state`, `nuvio_usenet_unplayable_releases`, `nuvio_usenet_source_stats` (+ dynamic `DesktopUsenetPreferences(name)`)

### 2.4 Versioned Cache Payload Pruning (`DesktopCache.kt`)

Source: `desktopMain/kotlin/com/nuvio/app/core/storage/DesktopCache.kt:10-117`:
- Content-addressed layout: `<cacheDir>/<namespace>/<sha256-first-24-hex-chars>/...`.
- Hash input (`versionedDirectory`): sorted map of `(relativePath UTF-8) + 0x00 + contentBytes` (for `installVersionedResources`, content stamp is `"${jarEntry.size}:${jarEntry.crc}"` for JAR URLs or `"${contentLengthLong}:${lastModified}"` otherwise).
- Traversal protection: normalizes paths and enforces `startsWith(DesktopStorage.cacheDir)` / `startsWith(directory)`.
- **Pruning (`pruneOtherVersions` / `pruneVersionDirectories`)**: after installing files/resources into `keep`, deletes every sibling directory under `<cacheDir>/<namespace>/` whose name `!= keep.fileName`. Runs best-effort (`runCatching { entry.toFile().deleteRecursively() }`) so files locked by another running instance are skipped and cleaned on next launch. (Comment explicitly notes preventing stale ~110 MB native player payloads accumulating across desktop updates.)
- Callers:
  - `DesktopJnaBootstrap.kt:18` → `jna/${Platform.RESOURCE_PREFIX}` (Windows only, sets `jna.boot.library.path`)
  - `DesktopEngineLibrary.kt:58` → `nuvio-engine/$directory`
  - `NativePlayerBridge.kt:221` → `native-player-bridge/$platformDir`
  - `NativePlayerBridge.kt:341` → `player-ui`
  - `DesktopQuickJsLibrary.kt:35` → QuickJS runtime files
  - `UsenetEngineHost.desktop.kt:55` → `nuvio-usenet/$directory`
- Other `cacheDir` subdirectories (not version-pruned):
  - `member_profile_backgrounds/<safeKey>.png` (`MemberAssetStorage.desktop.kt:11-13,52-53`)
  - `member_profile_avatars/<safeKey>` (`MemberAssetStorage.desktop.kt:14-16,55`)

### 2.5 Backup / Export / Import

- **No user-facing backup/export/import feature exists in `0.1.45-beta`** (no JSON backup exporter, importer, or restore flow in settings/UI).
- Only `ProfileSettingsSync.exportSettingsBlob()` exists internally for cloud sync (`MobileProfileSettingsBlob`, version `4`).
- `java.awt.FileDialog` is used exclusively for selecting an external player executable (`ExternalPlayerPlatform.desktop.kt:39`) and importing subtitle fonts (`SubtitleFonts.desktop.kt:60`).

---

## 3. Multi-Profile System

Sources: `features/profiles/ProfileModels.kt`, `ProfileRepository.kt`, `AvatarRepository.kt`, `ProfilePinCache.kt`, `ProfileSelectionRouting.kt`, `desktopMain/.../profiles/*`.

### 3.1 Model & Limits

- `MAX_PROFILES = 6` (`ProfileModels.kt:8`), 1-indexed `profileIndex` in `1..6`.
- `NuvioProfile` (`ProfileModels.kt:17-34`): `id`, `user_id`, `profile_index`, `name`, `avatar_color_hex` (default `"#1E88E5"`, 16 presets in `PROFILE_COLORS`), `avatar_id?`, `avatar_url?`, `profile_background_id?`, `profile_background_url?`, `uses_primary_addons`, `uses_primary_plugins`, `pin_enabled`, `pin_locked_until?`, `created_at`, `updated_at`.
- `StoredProfilePayload` (`ProfileRepository.kt:67-73`): `{ userId, activeProfileIndex, hasEverSelectedProfile, rememberLastProfileEnabled, profiles }` saved under `nuvio_profiles.properties` key `"profiles"`.
- `Main.kt:94` calls `ProfileRepository.loadCachedProfiles()` synchronously before first Compose frame so active profile colors/theme are available immediately.
- Creation (`createProfile`): serialized by `profileCreationMutex`, pulls latest remote profiles first (when signed in), picks first free slot in `1..6`, pushes **entire** `List<ProfilePushPayload>` via `sync_push_profiles`, then pulls back.
- Deletion (`deleteProfile`): calls `sync_delete_profile_data`, removes profile-scoped `ServerRepository` and `UsenetRepository` data (and `ProfilePinCacheStorage` in anonymous mode), pulls remaining profiles.
- Addon/plugin sharing: when `profileIndex != 1 && usesPrimaryAddons`, `AddonRepository` reads/uses profile `1`'s addons (`AddonRepository.kt:458-463`); same pattern for `usesPrimaryPlugins` in `PluginRepository.kt:686`.

### 3.2 Avatars & Backgrounds

- `AvatarRepository.kt`:
  - Refresh interval: `15.minutes` (`AvatarCatalogRefreshInterval`).
  - Standard catalog via RPC `get_avatar_catalog`, public URL `<backendUrl>/storage/v1/object/public/avatars/<storagePath>`.
  - Supporter catalog via RPC `get_member_profile_avatar_catalog` (only when `PROFILE_AVATARS` entitlement active), downloaded authenticated from bucket `membership-profile-avatars`, cached as `<id>-v<assetVersion>.<ext>`.
  - Custom `avatarUrl`: must be `http://` or `https://`, `<= 2048` chars, no whitespace (`String.isValidAvatarUrl()`). Precedence: `avatarUrl` → catalog `avatarId` → `avatarColorHex` initial badge.
  - Cached metadata in `nuvio_avatars.properties` key `"avatars"`.
- `ProfileBackgroundRepository.kt`:
  - Gated on `CosmeticEntitlement.PROFILE_BACKGROUNDS`; disabled when creating a brand-new profile (`!isNew` in `ProfileEditScreen.kt:94`).
  - Catalog via RPC `get_member_profile_background_catalog`; assets downloaded authenticated from bucket `membership-profile-backgrounds`, cached by `<id>-v<assetVersion>.png` and `<id>-portrait-v<assetVersion>.png`.

### 3.3 PIN / Lock

- 4-digit PIN UI (`InlinePinEntry` / `PinEntryDialog`).
- Online flows (require `AuthState.Authenticated`): `verify_profile_pin`, `set_profile_pin` (accepts optional `p_current_pin`), `clear_profile_pin`, `clear_profile_pin_with_account_password`, `sync_pull_profile_locks`.
- Brute-force lockout returned via `PinVerifyResult.retry_after_seconds` and profile field `pin_locked_until`.
- Offline cache (`ProfilePinCache.kt`, `ProfilePinCacheStorage.desktop.kt`): on successful online verify/set, generates random hex salt and stores `{ salt, digest, profileUpdatedAt }` in `nuvio_profile_pin_cache.properties` key `profile_pin_<index>` with `digest = sha256Hex("profile:$profileIndex:$salt:$pin")`. Invalidated if `profile.pinEnabled == false` or `profile.updatedAt` changes.
- Startup behavior (`ProfileSelectionRouting.kt:15-24`): if `rememberLastProfileEnabled && hasEverSelectedProfile`, enters active profile directly unless `pinEnabled == true` (returns `RememberedStartup.Unlock(profile)`).

### 3.4 Kid / Content Restrictions

- **NOT implemented in `0.1.45-beta`.** Neither `NuvioProfile`, `ProfilePushPayload`, `ProfileEditScreen`, nor `LibraryRepository` has any `isKid`, `kidsMode`, age limit, maturity filter, or parental-lock restriction field.
- Only informational `ageRating` metadata badges and an in-player `ParentalGuideRepository` overlay (fetches `https://api.tiffara.com/titles/<imdbId>/parentsGuide`) exist.

### 3.5 Per-Profile vs Global Data Matrix

Key convention: `ProfileScopedKey.of(base, profileId)` → `"${base}_${profileId}"` (`core/storage/ProfileScopedKey.kt:6-8`).

| Scope | Entities / Stores |
|---|---|
| **Per-Profile** | Watch progress (`nuvio_watch_progress`: `watch_progress_<id>`), watched history (`nuvio_watched`: `watched_<id>`), CW enrichment cache, CW preferences, library, library display settings, collections, collection mobile settings, addons (unless `usesPrimaryAddons`), plugins (unless `usesPrimaryPlugins`), calendar, episode release notifications toggle, downloads, search history, episode shuffle, theme/poster/card-depth/custom-poster/meta-screen/season-view settings, player settings, stream badge settings, debrid/TMDB/MDBList settings & keys, media server credentials, Usenet sources, Trakt (auth/library/settings/sync/mappings/comments), Simkl (auth/sync), MDBList (auth/settings/sync), profile PIN cache |
| **Global (Account / Device)** | Supabase auth session, `nuvio_auth`, `server_configuration`, `nuvio_sync_client_identity`, `nuvio_profiles` (list + `activeProfileIndex` + `rememberLastProfileEnabled`), `nuvio_avatars`, `nuvio_member_access`, `nuvio_resume_prompt` (`was_in_player`, `last_player_video_id`), `nuvio_player_runtime` (volume), `nuvio_window_state`, `nuvio_desktop_renderer`, `nuvio_desktop_tray_settings`, `nuvio_app_icon`, `nuvio_discord_rich_presence`, `nuvio_sentry_settings`, `nuvio_usenet_performance`, `nuvio_usenet_indexer_state`, `nuvio_usenet_unplayable_releases`, `nuvio_usenet_source_stats`, `audio_sync_settings`, `nuvio_autosync_settings`, `torrent_settings`, controller settings, desktop updater |

### 3.6 Switching Lifecycle & Reactive State Resets

`ProfileRepository.switchToProfile(profileIndex)` (`ProfileRepository.kt:180-232`) acquires `profileSwitchMutex` on `Dispatchers.Default`, updates `activeProfileIndex`, persists, and synchronously notifies repositories in this exact order:
1. `CustomPosterUrlRepository.onProfileChanged()` (before updating `_state`!)
2. Update `_state` (`activeProfile`, `hasEverSelectedProfile`), `persist()`
3. `WatchedRepository.onProfileChanged(profileIndex)` (consumes `ProfilePreload` if warm)
4. `TrackingSettingsRepository.onProfileChanged()` → `ensureTrackingProvidersRegistered()` → `TrackingProviderRegistry.onProfileChanged()` (resets Trakt/Simkl/MDBList auth, sync, library, clears `SimklRewatchConsentRepository`)
5. `LibraryRepository.onProfileChanged(profileIndex)`, `LibraryDisplaySettingsRepository.onProfileChanged()`
6. `WatchProgressRepository.onProfileChanged(profileIndex)` (consumes `ProfilePreload` if warm)
7. `AddonRepository.onProfileChanged(profileIndex)`, `PluginRepository.onProfileChanged(profileIndex)` (if `pluginsEnabled`)
8. UI/settings: `ThemeSettings`, `PosterCardStyle`, `CardDepthStyle`, `PlayerSettings`, `StreamBadgeSettings`, `P2pSettings`, `Usenet`, `HomeCatalogSettings`, `HomeRepository.clear()`, `MetaScreenSettings`, `EpisodeShuffle`, `ContinueWatchingPreferences`, `ContinueWatchingEnrichmentCache`, `EpisodeReleaseNotifications`, `TmdbSettings`, `MdbListSettings`, `SearchHistory`, `SearchRepository.reset()`, `Collection`, `CollectionMobileSettings`, `Downloads`, `ServerRepository`
9. `ProfileSettingsSync.onProfileChanged()` (sets `skipNextPushSignature` + notifies `ProviderCredentialSync.onProfileChanged()` so loading the new profile does NOT trigger a spurious push back to Supabase!)
- Callers (`AppGate.kt:254`, `MainAppContent.kt:1747`) then trigger `SyncManager.pullAllForProfile(profile.profileIndex)`.
- Preloading (`ProfileRepository.preload(profileIndex)`): concurrently warms `WatchedRepository`, `WatchProgressRepository`, and `PluginRepository` via lock-free atomic single-slot `ProfilePreload<T>`.

---

## 4. Cloud Sync Engine (`core/sync` + Entity Services + `features/cloud`)

> **Important disambiguation**: `composeApp/src/commonMain/kotlin/com/nuvio/app/features/cloud/` is **NOT** Nuvio cloud sync — it is the **Debrid Cloud Library** (Torbox & Premiumize personal cloud torrents/usenet/web downloads/files). See §4.6.

### 4.1 `SyncManager` Orchestration & Timings

Source: `commonMain/kotlin/com/nuvio/app/core/sync/SyncManager.kt:34-569`.

- **Client identity (`SyncClientIdentity.kt:7-45`)**: generates `"nuvio-mobile-" + 32 random [a-z0-9]` stored in `nuvio_sync_client_identity.properties` (`client_instance_id`). *(Desktop uses the `"nuvio-mobile-"` prefix too!)* Sent as `p_origin_client_id` on push/delete RPCs to prevent self-echo.
- **Desktop foreground monitor (`AppForegroundMonitor.desktop.kt:11-28`)**: listens to AWT `KeyboardFocusManager.addPropertyChangeListener("activeWindow")` emitting `Foreground` when `newValue is Window`, else `Background`.
- **Execution order (`runOrderedProfileSync`, `SyncManager.kt:99-151`)**:
  - Serial Phase 1: `ProfileSettings` → `ProviderCredentials` → `Addons` → `Plugins` (only if `AppFeaturePolicy.pluginsEnabled`).
  - Parallel Phase 2 (`coroutineScope`): `Library`, `ActiveWatchSource`, `Collections`, `HomeCatalogSettings`, `MediaServers`.
  - Automatic watch-source transitions are paused (`WatchProgressSourceCoordinator.pauseAutomaticTransitions()`) around full sync and resumed in `finally`.
- **Activity sync (`runActivityProfileSync`)**: runs `Library` and `ActiveWatchSource` in parallel.
- **Request gating (`ProfileSyncRequestGate`)**:
  - Same profile + active `Full` → coalesce any new request.
  - Same profile + active `Activity` + new `Activity` → coalesce.
  - New `Full` over `Activity`, or different profile → cancel previous job and replace.
- **Cadence / Freshness constants**:
  - `FOREGROUND_PULL_DELAY_MS = 2_500L`
  - `FOREGROUND_ACTIVITY_PULL_MIN_INTERVAL_MS = 2 * 60_000L` (2 min)
  - `FULL_PULL_MIN_INTERVAL_MS = 10_000L` (10 s)
  - `PERIODIC_NUVIO_SYNC_PULL_INTERVAL_MS = 15 * 60_000L` (15 min; only runs when effective library mode is `LOCAL` or effective watch progress source is `NUVIO_SYNC`)
- **Lifecycle triggers**:
  - `AppGate.kt:98-99` starts `CollectionSyncService.startObserving()` and `ProfileSettingsSync.startObserving()` (which also starts `ProviderCredentialSync` & `MediaServerSync`).
  - `AppGate.kt:254`, `MainAppContent.kt:719,1747` call `SyncManager.pullAllForProfile(...)`.
  - `MainAppContent.kt:723-732` collects `AppForegroundMonitor.events()` → registers device, starts periodic Nuvio pull, requests foreground pull.

### 4.2 Entity Sync Matrix

| Entity | Pull Mechanism | Push Mechanism | Debounce / Batch | Conflict Resolution & Special Rules |
|---|---|---|---|---|
| **Profile Settings** (`ProfileSettingsSync.kt`) | `sync_pull_profile_settings_blob` (`p_platform="desktop"`) | `sync_push_profile_settings_blob` (full `MobileProfileSettingsBlob` v4) | `500 ms` debounce on combined StateFlow signature | Remote replaces local if serialized JSON signature differs; `skipNextPushSignature` suppresses echo; **strips API keys** via `ProfileSettingsCredentialPolicy` (`animeskip_client_id`, `introdb_api_key`, `debrid_*_api_key`, `tmdb_api_key`, `mdblist_api_key`) and preserves local keys on pull. |
| **Provider Credentials** (`ProviderCredentialSync.kt`) | `sync_pull_provider_credentials` | `sync_push_provider_credentials` (all providers sent together) | `500 ms` debounce | Syncs `debrid:<id>`, `tmdb`, `mdblist`, `animeskip` (`client_id`), `introdb`. Remote wins on pull (empty/missing remote clears local value for that provider!). Push skipped until snapshot differs from baseline. |
| **Addons** (`AddonRepository.kt`) | `from("addons").select()` ordered by `sort_order` | `sync_push_addons` (full list) | `500 ms` debounce | Last-write-wins full replacement; respects `usesPrimaryAddons` (maps to profile `1`). |
| **Plugins** (`PluginRepository.kt`) | `from("plugins").select()` ordered by `sort_order` | `sync_push_plugins` (full list) | Immediate (no debounce, no `p_origin_client_id`) | Last-write-wins full replacement; respects `usesPrimaryPlugins` (maps to profile `1`). |
| **Media Servers** (`MediaServerSync.kt`) | `sync_pull_media_servers` | `sync_push_media_servers` | `500 ms` debounce | Keyed merge `mergeSyncedServers(local, remote, syncedKeys)`. Tracks `RefusedServerTypes` so backend-rejected server types stay local without infinite retry. |
| **Library** (`LibraryRepository.kt` + `SupabaseLibrarySyncAdapter.kt`) | Bootstrap `getDeltaCursor` + `sync_pull_library` (offset pages of `500`), then `sync_pull_library_delta` (limit `500`) | `sync_push_library_items` / `sync_delete_library_items` (batched by `500`) | `500 ms` push debounce | Preserves dirty local changes on bootstrap and delta pull. |
| **Watch Progress** (`WatchProgressRepository.kt` + `SupabaseProgressSyncAdapter.kt`) | Bootstrap `getDeltaCursor` + `sync_pull_watch_progress`, then `sync_pull_watch_progress_delta` (limit `900`) | `sync_push_watch_progress` / `sync_delete_watch_progress` | Immediate async push; `5_000 ms` write deduplicator | See §6.4 for full merge/conflict rules (`dirtyProgressKeys`, `1_000 ms` conflict tolerance). Skips `ServerItemRef` IDs. |
| **Watched History** (`WatchedRepository.kt` + `SupabaseWatchedSyncAdapter.kt`) | Bootstrap `getDeltaCursor` + `sync_pull_watched_items` (1-indexed pages of `900`), then `sync_pull_watched_items_delta` (limit `900`) | `sync_push_watched_items` / `sync_delete_watched_items` | Immediate async push | See §6.4 (`dirtyWatchedKeys`, timestamp LWW, fallback key match on delete). Mirrors to Plex/Jellyfin via `ServerWatched`. |
| **Collections** (`CollectionSyncService.kt`) | `sync_pull_collections` | `sync_push_collections` | `1_500 ms` event debounce; `500 ms` manual `triggerPush()` | Whole-array replacement if raw JSON string differs. |
| **Home Catalog Settings** (`HomeCatalogSettingsSyncService.kt`) | `sync_pull_home_catalog_settings` (`p_platform="home_catalog_shared"`) | `sync_push_home_catalog_settings` | `500 ms` delay | Push blocked until initial pull completes for `(userId, profileId)`. Merges unknown remote keys with local keys (`mergeHomeCatalogSettingsJson`). Empty remote `items` preserves local order. |
| **Calendar** (`CalendarSync.kt`) | `sync_pull_calendar_series` (`p_since` optional) | `sync_push_calendar_series` | Chunked by `100` | Incremental by `updated_at` (`p_since`). |
| **Profiles** (`ProfileRepository.kt`) | `sync_pull_profiles` | `sync_push_profiles` (full list) / `sync_delete_profile_data` | Immediate | Server pull-before-create; whole-list replace on push. |

**NOT synced to Nuvio Cloud**: Trakt/Simkl/MDBList OAuth tokens & snapshots, Usenet sources/passwords/indexers/stats, downloads, search history, episode shuffle, player track prefs, CW enrichment cache, resume prompt state, profile PIN offline cache, all desktop-specific settings (window, renderer, tray, icon, Discord RPC, Sentry, updater, audio/autosync, controller, P2P).

### 4.3 Typed Preference JSON Envelope (`SyncPreferenceJson.kt`)

Settings maps (`theme_settings`, `player_settings`, `stream_badge_settings`, `debrid_settings`, `tmdb_settings`, `mdblist_settings`, `trakt_comments_settings`) use typed wrapper objects for cross-platform fidelity:
```json
{
  "some_string": { "type": "string", "value": "abc" },
  "some_bool":   { "type": "boolean", "value": true },
  "some_int":    { "type": "int", "value": 42 },
  "some_float":  { "type": "float", "value": 1.5 },
  "some_set":    { "type": "string_set", "value": ["a", "b"] }
}
```
(`string_set` values are sorted, trimmed, blank-filtered.)

### 4.4 Offline Queue & Failure Handling

- **Delta dirty-key persistence** (persisted inside each profile's JSON payload):
  - `WatchProgressRepository`: `dirtyProgressKeys`, `deltaCursorEventId`, `deltaInitialized`, `lastSuccessfulPushEpochMs`.
  - `WatchedRepository`: `dirtyWatchedKeys`, `deltaCursorEventId`, `deltaInitialized`, `lastSuccessfulPushEpochMs` (plus per-provider `dirtyWatchedKeys`).
  - `LibraryRepository`: delta cursor + pending dirty items.
- **Settings outbox (`WatchProgressSourceSettingsOutbox.kt`)**: persists a single `PendingWatchProgressSourceChange(accountId, profileId, source)` in `nuvio_trakt_settings.properties` (`pending_watch_progress_source_<profileId>`).
- **No general offline mutation queue** exists for `ProfileSettingsSync`, `ProviderCredentialSync`, `AddonRepository`, `PluginRepository`, `CollectionSyncService`, or `HomeCatalogSettingsSyncService` — failed pushes are logged (and trigger `AuthRepository.signOutIfSessionInvalid` where checked) and wait for the next mutation/sync.

### 4.5 Sync Status UI

- There is **no global sync-status banner/badge** in `core/sync`.
- Status is exposed per subsystem: `WatchProgressSourceTransitionState(profileId, requestedSource, effectiveSource, isRefreshing, lastRefreshSucceeded)`, `TraktSyncState`, `SimklSyncUiState`, `TrackingLibrarySnapshot(hasLoaded, isLoading, errorMessage)`, and `NetworkStatusRepository.uiState`.

### 4.6 Debrid Cloud Library (`features/cloud/`)

- Supports `Torbox` and `Premiumize` (`CloudLibraryProviderApis`), gated on `DebridSettingsRepository.snapshot().cloudLibraryEnabled`.
- **Torbox** (`TorboxCloudLibraryProviderApi.kt`): lists torrents, usenet, and web downloads; resolves playback URLs via `torrent_id` / `usenet_id` / `web_id` + `file_id`.
- **Premiumize** (`PremiumizeCloudLibraryProviderApi.kt`): lists all items, groups by top-level folder (`folder:<name>`) or root file (`file:<id>`), resolves links via `itemDetails`.
- Playable filter: `mimeType` starts with `video/` OR extension in `{3g2, 3gp, avi, divx, flv, m2ts, m4v, mkv, mov, mp4, mpeg, mpg, mts, ogm, ogv, ts, webm, wmv}`.
- Content type constant: `"cloud"`; video ID format: `"$providerId:${type.name}:$id:${file.id ?: file.name}"`. Excluded from watched/tracker actions (`ContinueWatchingItem.canMarkWatched()`).

---

## 5. Tracker Integrations (Trakt, Simkl & MDBList)

All trackers register with `TrackingProviderRegistry` via `core/tracking/TrackingProviderBootstrap.kt:23-42`.

### 5.1 Trakt (`features/trakt/`)

#### Auth & Token Storage
- Desktop uses **Device Code Flow** (`isDesktop == true`, `TraktAuthRepository.kt:133,254-480`); mobile uses Authorization Code flow (`nuvio://auth/trakt`).
- Endpoints (`https://api.trakt.tv`, headers: `trakt-api-version: 2`, `trakt-api-key: <CLIENT_ID>`, `Authorization: Bearer <token>`):
  - `POST /oauth/device/code` (`{ client_id }`) → `{ device_code, user_code, verification_url, expires_in (default 600), interval (default 5) }`
  - `POST /oauth/device/token` (`{ code, client_id, client_secret }`): `200..299` authorized, `400` pending, `410` expired, `418` denied, `429` slow down (adds initial `interval` to poll delay)
  - `POST /oauth/token` (auth code or refresh token)
  - `POST /oauth/revoke`
  - `GET /users/settings`
- Token refresh (`refreshTokenIfNeeded`, mutex-guarded): triggers when `nowSec >= (createdAt + expiresIn - 60)`. **HTTP `400` invalidates local credentials**; other non-2xx responses are treated as transient failures and keep credentials.
- Storage: plaintext JSON per profile in `nuvio_trakt_auth.properties` (`trakt_auth_payload_<profileId>`, migrates legacy `trakt_auth` for profile 1).

#### API Endpoints, Pagination & Rate Limits
- `TraktSyncRemote.kt`:
  - `GET /sync/last_activities`
  - `GET /sync/watched/movies?extended=full&page=&limit=250`
  - `GET /sync/watched/shows?extended=full,progress&page=&limit=250`
  - `GET /sync/playback/movies?page=&limit=250` & `/sync/playback/episodes?page=&limit=250`
  - `GET /users/hidden/dropped?type=show&page=&limit=250`
  - `GET /sync/ratings/{movies|shows|episodes}?page=&limit=250`
  - Concurrency: `Semaphore(4)`, `MAX_PAGES = 1_000`, `TRAKT_WATCHED_MAX_RESPONSE_BODY_BYTES = 8 MB`, honors `X-Pagination-Page-Count`.
  - Retry (`TraktWatchedPageClient`): max `2` attempts on `429` or `500..599`; delay = `Retry-After` seconds (capped `60_000 ms`) or `(1_000L shl attempt)` ms.
- `TraktHistoryService.kt`:
  - `POST /sync/history` & `POST /sync/history/remove` (resolves IMDB via TMDB when only TMDB ID present; resolves anime numbering via `TraktEpisodeMappingService`)
  - `DELETE /sync/playback/{id}`
- `TraktRatings.kt`: `POST /sync/ratings` & `POST /sync/ratings/remove` (movies, shows, episodes; 1–10 scale).
- `TraktLibraryRepository.kt`:
  - `GET /users/me/lists`, `GET /users/me/watchlist/{movies|shows}/rank?extended=full,images&page=&limit=1000`, `GET /users/me/lists/{listId}/items/{movie|show}?extended=full,images&page=&limit=1000`
  - `POST /sync/watchlist`, `POST /sync/watchlist/remove`, `POST /users/me/lists/{listId}/items`, `POST /users/me/lists/{listId}/items/remove`
  - Concurrency `3`, `SNAPSHOT_CACHE_TTL_MS = 60_000L`, `LIST_TABS_CACHE_TTL_MS = 60_000L`, `FORCE_REFRESH_DEDUP_MS = 10_000L`.
- Other endpoints:
  - `GET /movies|shows/{id}/comments/likes?page=&limit=100` (10 min cache) & `GET /search/tmdb/{id}?type=` (`TraktCommentsRepository.kt`)
  - `GET /movies|shows/{id}/related?extended=full,images` (limit 20, 10 min cache, `TraktRelatedRepository.kt`)
  - `GET /lists/{id}/items/{type}?extended=full,images&page=&limit=50&sort_by=&sort_how=` (`TraktPublicListSourceResolver.kt`)
  - `GET /shows/{id}/seasons?extended=full,episodes` (`TraktEpisodeMappingService.kt` — bidirectional multi-season ↔ absolute anime remapping, cached in `nuvio_trakt_episode_mappings.properties`).
- **No Trakt calendar endpoint** in `features/trakt` (calendar uses Nuvio's `CalendarRepository` / `CalendarSync`).

#### Sync Policy & Split Storage
- `TraktRefreshPolicy.kt`: `TRAKT_AUTOMATIC_REFRESH_INTERVAL_MS = 5 * 60_000L` (5 min), `TRAKT_ERROR_RETRY_INTERVAL_MS = 60_000L` (60 s).
- `TraktSyncEngine.kt`: compares `last_activities` timestamps (`all`, `moviesWatchedAt`, `episodesWatchedAt`, `moviesPausedAt`, `episodesPausedAt`, `showsDroppedAt`, `showsHiddenAt`, `moviesRatedAt`, `showsRatedAt`, `episodesRatedAt`) to fetch only changed domains.
- Split persistence (`TraktSyncRepository.kt`, `TraktSyncStorage.desktop.kt`): full list snapshot stored in `trakt_sync_snapshot_<profileId>` with UUID `storageRevision`; playback-only updates write to `trakt_sync_playback_<profileId>` without re-encoding huge watched lists.
- `TraktTrackingProgressProvider.kt`: `ownsCompletedHistoryProjection = true`, `MAX_RECENT_HISTORY_SHOWS = 300`, `TRAKT_PLAYBACK_NEXT_UP_SEED_PERCENT_THRESHOLD = 95f`, `OPTIMISTIC_NEXT_UP_SEED_WINDOW_MS = 3 min`, `OPTIMISTIC_REMOVAL_TTL_MS = 3 min`.
- `TraktSettingsRepository.kt`: default `watchProgressSource = TRAKT`, `librarySourceMode = TRAKT`, `moreLikeThisSource = TRAKT`, `continueWatchingDaysCap = 60` (`0 = ALL`, range `7..365`, presets `[14, 30, 60, 90, 180, 365, 0]`).

#### Scrobbling (`TraktScrobbleRepository.kt`)
- Endpoint: `POST https://api.trakt.tv/scrobble/{start|pause|stop}` with `{ movie | (show+episode), progress, app_version }`.
- Skips `START` when `progressPercent >= 80.0` (`TRACKING_COMPLETION_BAR_PERCENT`) to prevent double-watch recording.
- `acceptsSessionlessScrobbles = false`; `seekScrobblePolicy = STOP_AND_RESTART`.
- Dedup: `minSendIntervalMs = 8_000L`, `progressWindow = 1.5f` (never suppresses `stop` right after `start`). Collapses duplicate completion stops via `lastCompletedPlaybackId`.
- Stop retries: up to `2` retries (3 attempts total); delay `5_000 ms` on HTTP `502..504`, else `1_500 ms * attempt`. HTTP `409` treated as success.
- Commits local `TraktMutationReceipt` (`HistoryAdded` if server returns `"action": "scrobble"`, `PlaybackPaused` if `"pause"`) and triggers `refreshAsync(INVALIDATED)`.
- Refuses to send if no valid ID (`trakt`/`imdb`/`tmdb`) exists (prevents fuzzy title mis-matching).

### 5.2 Simkl (`features/simkl/`)

#### Auth & Token Storage
- Desktop uses **PIN Flow** (`isDesktop == true`, `SimklAuthRepository.kt:112,283-458`); mobile uses OAuth + PKCE (`S256`, `nuvio://auth/simkl`).
- Base URL: `https://api.simkl.com`. Every request appends query params `client_id`, `app-name`, `app-version` and header `User-Agent: <APP_NAME>/<appVersion>` (`SimklApiMetadata.kt:12-46`).
- PIN endpoints:
  - `GET /oauth/pin` → `{ result: "OK", user_code, verification_url|verification_uri, expires_in (default 900), interval (default 5) }`
  - `GET /oauth/pin/{user_code}` → `result == "OK"` + `access_token` (authorized), `result == "KO"` (pending), `device_code` present (gone/expired)
  - `POST /users/settings` (reads `user.name`, `account.id`, `account.type` e.g. `"free"` / `"pro"` / `"vip"`).
- **No refresh token**: tokens stay valid until HTTP `401` (clears credentials & snapshot) or expiry skew (`60_000 ms` if `expires_in` present).
- Storage: plaintext `nuvio_simkl_auth.properties` (`simkl_auth_metadata_<id>`, `simkl_access_token_<id>`, `simkl_code_verifier_<id>`) and `nuvio_simkl_sync.properties` (`simkl_sync_snapshot_<id>`).

#### Rate Limiting & Retry (`SimklApiClient.kt:65-320`)
- All requests serialized via a single `requestMutex`.
- Per-method minimum spacing after completion: `GET = 100 ms`, `POST/DELETE = 1_000 ms`.
- Max `5` attempts (`TRANSIENT_FAILURES` / `SYNC_WRITE`; `1` attempt for `NEVER` e.g. scrobble & PIN).
- Retries on `429`, `500`, `502`, `503` with delay `max(1_000L shl attempt, Retry-After * 1_000L) + random(0..1_000L)`, capped at `60_000 ms`.
- **Daily quota stop**: HTTP `429` with error code `user_limit_exceeded` or `app_limit_exceeded` fails immediately without retry.
- **Per-user write lock**: on `SYNC_WRITE`, HTTP `400` with case-insensitive `error == "rate_limit"` retries once after `3_000 ms`.
- Max response size: `8 MB`.

#### Endpoints & Sync Policy
- `GET /sync/activities`
- `GET /sync/all-items/{movies|shows|anime}?extended=full_anime_seasons&episode_watched_at=yes&episode_tvdb_id=yes&include_all_episodes=yes&language=en` (bootstrap)
- `GET /sync/all-items?date_from=<watermark>&extended=full_anime_seasons&...` (incremental delta)
- `GET /sync/all-items?extended=simkl_ids_only` (authoritative removal reconciliation when `removedFromList` changed)
- `GET /sync/playback` & `DELETE /sync/playback/{sessionId}`
- `POST /sync/add-to-list` (statuses: `watching`, `plantowatch`, `hold`, `completed`, `dropped`)
- `POST /sync/history` & `POST /sync/history/remove` (safety filter `simklHistoryPushItems` drops whole-series marks without season/episode to prevent accidentally wiping entire shows!)
- `POST /sync/ratings` & `POST /sync/ratings/remove` (title-level only, no episodes; note removal uses bucket `"shows"` for anime!)
- `GET /{type}/{simklId}` (unauthenticated detail fetch for `users_recommendations` + `similar`, limit `20`, 10 min cache, `SimklRelatedRepository.kt`).
- `SimklRefreshPolicy.kt`: `SIMKL_AUTOMATIC_REFRESH_INTERVAL_MINUTES = 15` (15 min).

#### Scrobbling & Rewatch Mode (`SimklMutationRepository.kt`, `SimklRewatchMode.kt`, `SimklRewatchConsentRepository.kt`)
- Endpoint: `POST /scrobble/{start|pause|stop}?min_progress=<50..100>[&allow_rewatch=yes]`.
- `acceptsSessionlessScrobbles = true`; `seekScrobblePolicy = NONE`; HTTP `409` on `STOP` = soft success (`SCROBBLE`).
- Completion threshold: configurable `simklWatchedThresholdPercent` in `80..100%` (default `80%`). If IntroDB credits marker `contentEndPercent >= 80%`, marker wins over user setting.
- **Rewatch Mode** (`OFF` [default], `SEMI_AUTOMATIC`, `AUTOMATIC`):
  - Strictly gated on `accountType in {"pro", "vip"}`. If Simkl returns `rewatch_status: "pro_required"`, client immediately calls `markPlanAsFree()` to stop sending the flag.
  - `SIMKL_REWATCH_MIN_GAP_MS = 48 hours` (watches inside 48 h are folded server-side).
  - Separate sidecar read: `GET /sync/all-items/{shows|anime}?allow_rewatch=yes&extended=full_anime_seasons&episode_tvdb_id=yes&episode_watched_at=yes&language=en[&date_from=<watermark>]`.
  - After rewatch write/close, background settle polling waits `[3_000 ms, 10_000 ms, 25_000 ms]` (then unpaired full read fallback).
  - `SEMI_AUTOMATIC` asks once per series via in-memory `SimklRewatchConsentRepository` (`RewatchPromptHost.kt`, 10 s display timeout, cleared on profile switch; never persisted).
  - Closing a run sends `POST /sync/history?allow_rewatch=yes` with `is_rewatch: true`, `rewatch_id`, `rewatch_status: "closed"`.
- **Anime watched fallback**: `SimklAnimeWatchedFallback` matches alternate IDs (`mal`, `kitsu`, `anidb`, `anilist`, `tvdb`, `imdb`, `tmdb`, `simkl`).

### 5.3 MDBList (3rd Registered Tracker — Brief Reference)

Registered alongside Trakt & Simkl in `TrackingProviderBootstrap.kt:24`:
- Base URL: `https://api.mdblist.com`; OAuth device flow (`/oauth/device-authorization/`, `/oauth/token/`, `/oauth/revoke_token/`).
- Endpoints: `POST /v2/scrobble/{start|pause|stop}?min_progress=<pct>` (409 soft success on STOP; sends `app_name: "NuvioMobile"`), `POST /scrobble/clear`, `POST /sync/watched`, `POST /sync/watched/remove`, `/lists/user`, `/lists/liked`, `/external/lists/user`, `/lists/user/add`, `/lists/{id}`.
- Local stores: `nuvio_mdblist_auth.properties`, `nuvio_mdblist_settings.properties`, `nuvio_mdblist_sync.properties`.
- Threshold setting: `mdbListWatchedThresholdPercent` (default `80%`, range `80..100%`).

---

## 6. Unified Tracking, Watched, Watching & Watch Progress Engine

### 6.1 Tracking Provider Registry & ID Parsing

- `TrackingProviderId`: `TRAKT("trakt")`, `SIMKL("simkl")`, `MDBLIST("mdblist")`.
- Capabilities (`TrackingProvider.kt:33-45`): `AUTHENTICATION`, `LIBRARY_READ`, `LIBRARY_WRITE`, `WATCHED_READ`, `WATCHED_WRITE`, `PROGRESS_READ`, `PROGRESS_WRITE`, `SCROBBLE`, `COMMENTS`, `RECOMMENDATIONS`, `RATINGS`.
- Canonical ID parsing (`TrackingMedia.kt:99-121`): `tt...` → IMDB; prefixes `imdb:`, `tmdb:`, `tvdb:`, `trakt:`, `simkl:`, `mal:`, `anidb:`, `anilist:`, `kitsu:`, `mdblist:`; unprefixed integer defaults to `trakt` (never guessed as `simkl`).
- Source fallback (`TrackingSources.kt:41-57`): if the selected tracker (`WatchProgressSource` / `LibrarySourceMode`) is not authenticated or missing a required port, effective source silently falls back to `NUVIO_SYNC` / `LOCAL`.

### 6.2 Thresholds & Guards (Exact Numbers)

| Rule | Exact Value | Source |
|---|---|---|
| Local watch progress completion threshold | **`90%`** (`0.90` / `90f`) | `features/watching/domain/WatchingPolicies.kt:9`, `features/watchprogress/WatchProgressModels.kt:13` |
| IntroDB credits marker tolerance | **`5.0 s` early** (`ContentEndToleranceSeconds = 5.0`), clamped `>= 0%` | `features/player/skip/SkipModels.kt:95-107` |
| Provider bar lifting local threshold | `localCompletionThresholdFor(sourcePercent)` — **only raises** above 90%, never lowers | `features/tracking/TrackingReads.kt:189-196` |
| Tracker scrobble completion bar | **`80%`** (`TRACKING_COMPLETION_BAR_PERCENT = 80.0`) | `features/tracking/TrackingWrites.kt:11` |
| Simkl / MDBList user threshold range | **`80%–100%`** (default `80%`) | `features/simkl/SimklRewatchMode.kt:47-49`, `TraktSettingsRepository.kt:67-68` |
| Trakt optimistic playback next-up seed | **`>= 95%`** within **`3 min`** window | `features/trakt/TraktTrackingProgressProvider.kt:258-261` |
| Provider playback auto-complete | **Disabled** for `simkl_playback` & `mdblist_playback` (only history marks complete) | `features/watchprogress/WatchProgressModels.kt:107-115` |
| Minimum stored progress position | **`1,000 ms`** (`ProgressStoreThresholdMs = 1_000L`) | `WatchingPolicies.kt:10` |
| Short placeholder / error clip guard | **`121,000 ms`** (`durationMs in 1 until 121_000L` ignored; `<= 0` allowed for ended-only external players) | `WatchingPolicies.kt:18,71-72` |
| Continue Watching item cap | **`20`** (`DefaultContinueWatchingLimit = 20`) | `SeriesContinuity.kt:9` |
| Upcoming next-season rollover window | **`7 days`** (`UpcomingNextSeasonWindowDays = 7`) | `WatchingPolicies.kt:12,115-124` |
| Release alert badge window | **`60 days`** (`ReleaseAlertWindowMs`) | `features/watchprogress/AirDateUtils.kt:86` |
| Internal player progress persist tick | **`60,000 ms`** (`PlaybackProgressPersistIntervalMs`) | `features/player/PlayerScreenSupport.kt:7` |
| External player local save interval | **`10,000 ms`** (pushes remote only when paused/sought/ended) | `desktopMain/.../player/ExternalPlaybackTracker.kt:61-63` |
| Seek progress sync debounce | **`700 ms`** (`PlayerSeekProgressSyncDebounceMs`) | `features/player/PlayerScreenSupport.kt:17` |
| Progress write dedup window | **`5,000 ms`** (`WATCH_PROGRESS_REMOTE_WRITE_DEDUP_WINDOW_MS`) | `WatchProgressRepository.kt:61` |
| Progress snapshot conflict tolerance | **`1,000 ms`** (in-progress beats completed if `inProgress.ts >= completed.ts - 1000`) | `WatchProgressRules.kt:16,149-165` |
| Max restorable `nuvio_watched` payload | **`4 MB`** (`4 * 1024 * 1024` chars; larger payload wiped on load) | `WatchedRepository.kt:108-111` |
| Remote metadata enrichment limits | Concurrency `4`, max `64` entries, `3` attempts, backoff `750 ms * 2^(attempt-2)` | `WatchProgressRepository.kt:54-58,1084` |

### 6.3 Resume Prompt & Next-Episode Derivation

- **Resume prompt (`ResumePromptRepository.kt:12-70`)**:
  - `markPlayerEntered(videoId)` writes `was_in_player = true` + `last_player_video_id` to `nuvio_resume_prompt.properties`; normal exit clears both.
  - On relaunch (`MainAppContent.kt:789`), `consumeResumePrompt()` clears both flags immediately:
    - If entry `isResumable` → returns `entry.toContinueWatchingItem()`.
    - If entry is a completed episode → computes next episode via `EpisodeShuffleRepository` (if shuffle enabled) or `meta.nextReleasedEpisodeAfter(...)` → returns `toUpNextContinueWatchingItem(...)`.
- **Next-episode & Continue Watching (`SeriesContinuity.kt`, `WatchingPolicies.kt`)**:
  - `preferFurthestEpisode = true` (default): a completion only stales an in-progress resume if `completed S/E >= resume S/E` **AND** `completed.ts > resume.ts` (rewatching an earlier episode preserves current resume!). When `false`, recency alone wins.
  - Anime absolute-numbering fallback (`SeriesContinuity.kt:171-183`): if `seasonNumber == 1` and addon has multiple seasons, maps `episodeNumber - 1` into flat main-season list.
  - Next-season rollover: requires aired date, or if `showUnairedNextUp == true`, `daysUntilRelease in 0..7`.
  - `RewatchRunPosition` precedence (`SeriesContinuity.kt:225-363`): active Simkl rewatch run drives Play/Up Next via `KEEP` / `ADVANCE` (local mark on expected next step) / `REJECT` (mark past expected next step).
  - Fully finished series: `allowRewatch = true` offers `"Watch Again"` from S1E1 without polluting Continue Watching (`isWatchAgain = true`).
  - `WatchingActions.kt`: toggling a series poster watched/unwatched marks/unmarks series marker + all released main-season episodes, updates `fullyWatchedSeriesKeys`, and clears progress for those episodes. Completion during playback cascades into `WatchedRepository.markWatchedFromPlaybackCompletion` unless `provider.ownsCompletedHistoryProjection == true` (Trakt).
  - `ContinueWatchingEnrichmentCache.kt`: per `(profileId, source)` cached `nextUp` + `inProgress` payloads in `nuvio_continue_watching_enrichment.properties` with generation counter to prevent stale async writes.

### 6.4 Local-First vs Remote Reconciliation

- **Watch Progress identity (`WatchProgressIdentity.kt`)**:
  - Logical key: `progressKey` (server opaque key if present) or fallback `"${contentId}_s${season}e${episode}"` (movies: `contentId`).
  - `reconcileLocalProgressKeysWithSnapshot` migrates legacy synthetic keys to the server's unique opaque key when unambiguous.
  - Delta events sorted by `eventId`, collapsed to latest per `progressKey`:
    - `upsert` replaces unless `isLocalDirty && current.isFresherThan(updated)`.
    - `delete` removes unless `isLocalDirty`.
  - Dirty keys cleared only when acknowledged by push response (if no newer local timestamp) or superseded by fresher remote record.
  - Snapshot preserves upstream `lastPositionMs` (does NOT rewrite 94% → 100% duration to prevent oscillation across reloads; `WatchProgressModels.kt:132-136`).
- **Watched History (`WatchedRepository.kt`)**:
  - Compact serialization (`StoredWatchedPayload.kt`): groups provider items by metadata header (`itemGroups`) and compresses alias IDs with matching season/episode sets (`extraWatchedKeyGroups`).
  - Legacy compact `YYYYMMDDHHMMSS` timestamps auto-normalized to epoch ms (`WatchedModels.kt:55-82`).
  - Type alias matching: `movie|film` and `series|show|tv|tvshow|anime`.
  - Delete delta falls back to `(contentId, compatibleType, season, episode)` if key string differs.
  - `ServerWatched.mirror(items, played)` mirrors manual marks/deletes to connected Plex/Jellyfin servers.

### 6.5 Desktop-Specific Watch Progress Hooks

- **Internal player (`PlayerScreenRuntimeEffects.kt`, `PlayerScreenRuntimePlaybackActions.kt`)**:
  - Position observer rounded to whole seconds drives: `60_000 ms` periodic persist tick, `START` / `PAUSE` / `STOP` scrobbles, `700 ms` debounced seek sync, and end-of-stream `STOP` at `100%`.
  - Unique `scrobblePlaybackId = nextScrobblePlaybackId()` (monotonic ms) collapses duplicate completions on one run without suppressing subsequent viewings.
  - Reads IntroDB credits marker via `contentEndPercent(durationMs)` minus `5.0 s` tolerance.
- **External player (`desktopMain/.../player/ExternalPlaybackTracker.kt` + `commonMain/.../player/ExternalPlaybackProgress.kt`)**:
  - Tracks live `ExternalPlaybackSample` updates:
    - Ignores `durationMs <= 0` or `< 121_000 ms`.
    - Detects seek when playing if `jump < -2_000 ms` or `jump > elapsed * 2 + 2_000 ms`; when paused if `jump != 0`.
    - Sends `START` / `PAUSE` / seek `STOP+START` through `sendExternalPlaybackEvent` (also fires `AddonEventDispatcher.player(...)`).
    - Persists local progress every `10_000 ms` while playing (`syncRemote = false`) and immediately on pause/transition/seek (`syncRemote = true`).
    - On exit (`finish()` → `recordExternalPlaybackProgress`), persists final position/ended state and fires final `STOP` scrobble (supports ended-only MX Player-style completions with `positionMs == 0`).

---

## 7. Membership / Entitlements & Notifications

### 7.1 Membership / Entitlements (`features/membership/`)

- **Tiers & Entitlements (`MemberAccess.kt`)**:
  - `MemberTier`: `SUPPORTER`, `SUPPORTER_PLUS`.
  - `CosmeticEntitlement`: `GOLD_THEME`, `JADE_THEME`, `ROSE_GOLD_THEME`, `ARCTIC_BLUE_THEME`, `GRAPHITE_THEME`, `PROFILE_BACKGROUNDS`, `PROFILE_AVATARS`.
- **Verification (`MemberAccessRepository.kt`)**:
  - RPC `get_my_member_access` → `{ tier, entitlements: List<String> }`.
  - Hydrates cached access immediately from `nuvio_member_access.properties` (`access_payload`), verifies on auth change and every `15 min` (`VerificationIntervalMs`).
  - Retries `[1_000 ms, 2_000 ms, 4_000 ms]` on failure; retains cached access if unreachable.
  - On entitlement change with `PROFILE_BACKGROUNDS`, pre-warms `ProfileBackgroundRepository`.
  - `clearLocalState()` clears cached access and invalidates `ProfileBackgroundRepository`.
- **Overview (`MembershipOverviewRemoteDataSource.kt`, `MembershipOverviewRepository.kt`)**:
  - RPC `get_my_membership_overview` → `status`, `tier`, `verified_at`, `supporter_since`, `provider_connected`, `has_subscription`, `subscription_access_active`, `subscription_status`, `provider`, `membership_level`, `current_period_end`, `cancels_at_period_end`, `monthly_amount_cents`, `currency_code`, `has_active_grant`, `grant_is_lifetime`, `grant_expires_at`, `grant_kind`, `grant_tier`, `grant_source`, `has_lifetime_grant`, `lifetime_grant_tier`.
- **Gating (`ThemeAccess.kt`, `ProfileBackground.kt`)**:
  - Unentitled supporter themes fall back to `AppTheme.WHITE`.
  - Unentitled custom gradient theme (`memberTier == null`) flattens to `CustomThemeColors.solid(colors.second)`.
  - Unentitled profile background returns `null`.
  - Supporter avatars hidden unless `PROFILE_AVATARS` is granted.

### 7.2 Notifications (`features/notifications/`)

- **Desktop status: COMPLETELY DISABLED / STUBBED in `0.1.45-beta`.**
  - `AppFeaturePolicy.notificationsEnabled = false` (`AppFeaturePolicy.desktop.kt:10`).
  - `EpisodeReleaseNotificationPlatform.desktop.kt:3-13`:
    - `notificationsAuthorized()` → always `false`
    - `requestAuthorization()` → always `false`
    - `scheduleEpisodeReleaseNotifications(requests)` → no-op
    - `clearScheduledEpisodeReleaseNotifications()` → no-op
  - `DesktopSystemTrayIcon.kt` only manages tray show/hide/quit; **zero OS toast/notification calls** (`displayMessage`, `notify-send`, etc.) anywhere in `desktopMain`.
  - **No in-app notification inbox** exists in `features/notifications/` (only transient `NuvioToastController` toasts and CW `isReleaseAlert` / `isNewSeasonRelease` card badges).
- **Shared logic still active for cloud parity (`EpisodeReleaseNotificationsRepository.kt`)**:
  - Persists `episode_release_alerts_enabled` per profile in `nuvio_episode_release_notifications.properties` (`episode_release_notifications_<profileId>`).
  - Syncs `notifications_settings.episode_release_alerts_enabled` bidirectionally via `ProfileSettingsSync` so mobile devices keep their toggle.
  - When enabled + authorized (mobile), listens to `CalendarRepository.completedRefreshes` (15 s wait timeout), schedules upcoming episodes (`releaseDateIso >= today`) at `09:00` local time with ID `episode-release-<profileId>-<abs(showKey.hashCode)>-<abs(episodeId.hashCode)>-<releaseDateIso>` and deep link from `buildMetaDeepLinkUrl(type, id)`.

---

## 8. Key Rebuild Notes & Known Gotchas in 0.1.45-beta

1. **Unencrypted desktop secrets**: `DesktopStorage` writes plaintext `.properties` files and `install(Auth)` uses JVM `Preferences`. In a from-scratch rebuild, store Supabase tokens and API keys in OS secure storage (Windows DPAPI/Credential Manager, macOS Keychain, Linux Secret Service) while keeping cloud RPC schemas identical.
2. **Sign-out cleanup gap**: `DesktopStorage.wipe()` deletes `<rootDir>` files only; it does not clear `cacheDir` or `java.util.prefs`. Ensure sign-out explicitly clears auth tokens, caches, and member assets.
3. **`p_device_type` & `p_origin_client_id` quirks**: Desktop sends `"p_device_type": "mobile"` in `start_device_login_session` and `"nuvio-mobile-<32 alnum>"` as `p_origin_client_id`; MDBList scrobble sends `"app_name": "NuvioMobile"`. Keep compatible with backend validation when targeting official Nuvio Supabase.
4. **No user-facing backup/export/import**: Only internal `MobileProfileSettingsBlob` v4 exists for cloud sync.
5. **No kid/parental profile restrictions & no desktop OS notifications**: Both are absent/stubbed in `0.1.45-beta` — implement as net-new features only if intentionally going beyond 1:1 parity.
6. **`PluginRepository.pushToServer()`**: omits `p_origin_client_id` and has no debounce (unlike `AddonRepository`).
7. **Dual completion thresholds are intentional**: `90%` local watch progress (`WatchProgress`) vs `80%` tracker scrobble bar (`TRACKING_COMPLETION_BAR_PERCENT` / Simkl default) vs `95%` Trakt optimistic playback next-up seed — preserve this separation or trackers and local history drift.
8. **Silent `ProviderCredentialSync` wipe risk**: `mergeRemote()` replaces a local credential with `""` when the provider row is absent from `sync_pull_provider_credentials`. Guard against overwriting local keys before initial sync finishes.
