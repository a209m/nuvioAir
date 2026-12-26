# NuvioDesktop 0.1.45-beta Audit — A4: Content Sources, Streaming, Addons, Plugins, Debrid, P2P, Usenet, Media Servers & Downloads

Reference root: `NuvioDesktop@0.1.45-beta`  
Scope: Implementation-grade 1:1 rebuild specification covering all source and streaming subsystems on Desktop (JVM). Every type, endpoint, header, constant, regex, storage key, timeout, and behavioral quirk below is read directly from source.

---

## Executive Summary & Architecture Map

| Subsystem | Engine / Transport | Persistence (Desktop) | Cloud Sync |
| --- | --- | --- | --- |
| **Stremio Addons** | OkHttp (`desktopHttpClient`, 60s connect/read/write, IPv4-first DNS) | `DesktopStorage.store("nuvio_addons")` | Supabase `addons` table + `sync_push_addons` RPC (500ms debounce; skipped for anonymous users) |
| **JS Plugins / Scrapers** | `quickjs-kt:1.0.15` + `ksoup:0.2.6` + JVM JCA/JCE crypto + `OkHttp` fetch bridge | `DesktopStorage.store("nuvio_plugins")` (code hashed by SHA-256 of `scraperId`) | Supabase `plugins` table + `sync_push_plugins` RPC (code/settings local only) |
| **Stream Aggregation & Auto-Play** | In-memory `StreamSearchSessions` (12 sessions, 15m completed TTL) + deferred badge matcher | `nuvio_binge_group_cache`, `nuvio_stream_link_cache`, `nuvio_stream_badge_settings` | Badge settings synced; binge/link caches local |
| **Debrid & Cloud Library** | Direct HTTPS (`Torbox`, `Premiumize`; `Real-Debrid` registered hidden) via `httpRequestRaw` | `DesktopStorage.store("nuvio_debrid_settings")` (profile-scoped) | Exported in sync payload (incl. API keys, templates, prefs) |
| **P2P / Torrents** | Bundled native `nuvio_engine` (`nuvio-engine-jvm-0.1.9.jar` + `.dll`/`.so`/`.dylib`) | `torrent_settings` + `rootDir/nuvio-engine/state` + `cacheDir/nuvio-engine` | Local only |
| **Usenet / NZB** | Go child process `nuvio-usenet[.exe]` (`usenet-desktop-7aa1cabcf859a259`) + Ktor CIO Newznab client + RE2J ranker | `nuvio_usenet_sources`, `nuvio_usenet_performance`, `nuvio_usenet_indexer_state`, `nuvio_usenet_unplayable_releases`, `nuvio_usenet_source_stats` | Never synced (credentials stay device-local) |
| **Media Servers** | Ktor API client: **Jellyfin**, **Emby**, **Plex**, **Silo** (no WebDAV/SMB/local) | `DesktopStorage.store("server_credentials")` | Synced (`SyncedServer`; Silo uploads refresh token only) |
| **Downloads** | `java.net.http.HttpClient` byte-range HTTP + P2P `openDownloadStream` (no HLS/DASH/ClearKey) | `nuvio_downloads` + `rootDir/downloads/<name>.<ext>[.part]` | Local only |

> **Key Rebuild Correction (`store.json` / `store-beta.json`)**: Root [`store.json`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/store.json) and [`store-beta.json`](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/store-beta.json) are **AltStore/SideStore iOS IPA release feeds** for `com.nuvio.media` (containing release changelogs, IPA URLs, SHA-256 hashes, `minOSVersion`), **NOT** JS plugin repository manifests.

---

## 1. Stremio Addon Protocol

Sources:
- `composeApp/src/commonMain/kotlin/com/nuvio/app/features/addons/` (`AddonModels.kt`, `AddonManifestParser.kt`, `AddonRepository.kt`, `AddonTransportUrls.kt`, `AddonCatalogRequirements.kt`, `AddonEvents.kt`, `AddonHttpClient.kt`, `AddonPlatform.kt`, `AddonsScreen.kt`, `TrackingAddonConsentDialog.kt`)
- `composeApp/src/desktopMain/kotlin/com/nuvio/app/features/addons/AddonPlatform.desktop.kt`
- Cross-subsystem callers: `features/catalog/CatalogData.kt:179-201`, `features/details/MetaDetailsRepository.kt:267-292`, `features/player/AddonSubtitleLoader.kt:30-165`

### 1.1 Manifest Schema & Parser
Parsed via `AddonManifestParser.parse(manifestUrl, payload)` (`AddonManifestParser.kt:16-135`), `Json { ignoreUnknownKeys = true }`:

- **Required non-blank strings** (`requiredString`, throws `IllegalArgumentException`): `id`, `name`, `version`.
- **Optional fields**: `description` (`""`), `logo` (resolved relative to `manifestUrl`: `http://`, `https://`, `data:` kept as-is; `//` prefixed `https:`; `/...` resolved against origin; relative path appended to manifest directory, `AddonManifestParser.kt:137-154`).
- **Top-level defaults**: `types: List<String>`, `idPrefixes: List<String>` (blank entries dropped).
- **`resources: List<AddonResource>`** (`AddonManifestParser.kt:44-63`): accepts either string shorthand (`"stream"`) inheriting top-level `types` & `idPrefixes`, or object `{ name, types?, idPrefixes? }` (empty lists fall back to top-level defaults). Blank names filtered out.
  - Special tracking resource constants (`AddonModels.kt:33-38`): `ADDON_PLAYER_RESOURCE = "player"`, `ADDON_LIBRARY_RESOURCE = "library"`. `manifest.isTrackingAddon` is true if either is declared.
- **`catalogs: List<AddonCatalog>`** (`AddonManifestParser.kt:65-91`):
  - Required: `type`, `id`. Optional: `name` (defaults to `id`), `showInHome: Boolean?` (nullable).
  - `extra: List<AddonExtraProperty>`: `{ name, isRequired: Boolean = false, options: List<String>, optionsLimit: Int?, default: String? }` (`default` accepts string or non-boolean primitive, trimmed).
  - `extraRequired: List<String>`: short-form required extra names.
  - `AddonCatalogRequirements.kt:4-35`: `requiredExtraNames()` unions `extra.filter { it.isRequired }.map { it.name } + extraRequired`. `isSearchOnlyCatalog()` checks `"search"`. `requiredGenreDefault()` returns `defaultValue` of required `genre`. `canBeRequestedWith(genre)` returns true only when every required extra is `"genre"` and `genre` is non-blank.
- **`behaviorHints: AddonBehaviorHints`** (`AddonManifestParser.kt:93-101`):
  - Parsed flags: `configurable`, `configurationRequired`, `adult`, `p2p` (all default `false`).
  - **Not parsed** on manifest (do not expect): `newEpisodeNotifications`, `epg`, etc.

### 1.2 URL Normalization, Install, Reorder, Enable, Configure
- **Manifest URL normalization** (`AddonRepository.kt:533-556`):
  - `stremio://` -> `https://`; scheme-less -> `https://`; `#fragment` stripped; trailing `/` trimmed; `/manifest.json` appended if absent; `?query` preserved after `/manifest.json`; unsafe HTTP chars percent-encoded (`encodeUnsafeHttpUrlCharacters`, `AddonTransportUrls.kt:53-81`: space, `"`, `<`, `>`, `\`, `^`, `` ` ``, `{`, `|`, `}`, control `<=0x1F`, `0x7F`).
- **Deduplication**: `dedupeManifestUrls` appends `/manifest.json` and calls `.distinct()` (`AddonRepository.kt:522-523`).
- **Install flow** (`AddonRepository.kt:200-233`):
  1. Secondary profile guard: if active profile `profileIndex != 1 && usesPrimaryAddons`, returns error (`profile_primary_addons_required`); read operations resolve effective profile ID to `1` (`AddonRepository.kt:454-462`).
  2. Rejects duplicate `manifestUrl`.
  3. Fetches and parses manifest on `Dispatchers.Default`.
  4. If `manifest.isTrackingAddon`, returns `AddAddonResult.TrackingConsentRequired(manifest)` -> UI shows `TrackingAddonConsentDialog` (`TrackingAddonConsentDialog.kt:38-96`) with required checkbox; accepting calls `installWithTrackingConsent(manifest)`.
  5. Appends `ManagedAddon`, persists locally, debounces cloud push (`500ms`).
- **Reorder**: `moveAddon(fromIndex, toIndex)` (`AddonRepository.kt:265-287`) mutates order in memory, persists, pushes `sort_order = index`. Built-in Usenet is interleaved *outside* synced addon order via `BuiltInUsenetOrder` (`addonsAbove` URL list in device-local Usenet config).
- **Enable/Disable**: `setAddonEnabled(manifestUrl, enabled)` (`AddonRepository.kt:289-313`). Re-enabling an addon whose manifest is null triggers `refreshAddon`.
- **Refresh**: `AddonRefreshJobs` (`AddonRepository.kt:465-489`) guarantees at most one active refresh job per `manifestUrl` (ignores duplicate starts). `refreshAll()` sets `forceRefresh = true`, sending `Cache-Control: no-cache` (`AddonHttpClient.kt:3-14`).
- **Configure URL** (`AddonsScreen.kt:276-297, 807-814`):
  - Shown when `behaviorHints.configurable == true || behaviorHints.configurationRequired == true`.
  - Strips `?query` and trailing `/`, removes `/manifest.json`, appends `/configure`, opens externally via `LocalUriHandler.current.openUri(configureUrl)`. (Note: query config segment encoded in path before `/manifest.json` is preserved; `?query` string after `/manifest.json` is stripped.)
- **macOS URL scheme registration** (`composeApp/build.gradle.kts:1491-1505`): declares `nuvio://` and `stremio://` `CFBundleURLSchemes`.

### 1.3 Resource Endpoints & Query Forwarding
`buildAddonResourceUrl(manifestUrl, resource, type, id, extraPathSegment)` (`AddonTransportUrls.kt:8-26`):
- `baseUrl = manifestUrl.substringBefore("?").removeSuffix("/manifest.json")` (encoded).
- `encodedId`: strict RFC 3986 unreserved encoding (`A-Za-z0-9-._~`, everything else `%XX` uppercase UTF-8, `AddonTransportUrls.kt:29-50`).
- `query`: original `?query` from `manifestUrl` is **forwarded verbatim** onto every resource request.
- URL format:
  - Without extras: `{baseUrl}/{resource}/{type}/{encodedId}.json{query}`
  - With extras: `{baseUrl}/{resource}/{type}/{encodedId}/{extraPathSegment}.json{query}`

| Resource | Builder / Caller | Type Handling | Extra Path Segment | App-Level Timeout |
| --- | --- | --- | --- | --- |
| `catalog` | `CatalogData.kt:179-201` | Exact catalog type | `search=<enc>&genre=<enc>&skip=<n>` (omits `skip <= 0`) | Client default (60s) |
| `meta` | `MetaDetailsRepository.kt:277-281` | Exact type | None | `FETCH_TIMEOUT_MS = 5_000L` (TMDB enrich `5_000L`, MDBList enrich `5_000L`) |
| `stream` | `StreamSearchSessions.kt:242-247` | Exact type | None | Client default (60s) |
| `subtitles` (or `subtitle`) | `AddonSubtitleLoader.kt:82-109` | `"tv"` -> `"series"`, lowercase (`canonicalSubtitleType`) | `videoHash=<enc>&videoSize=<bytes>&filename=<enc>` | `10_000L` per addon (`supervisorScope`) |
| `player` (tracking event) | `AddonEvents.kt:55-71, 162-177` | Skips `srv1:*` server IDs | `action=start\|pause\|stop&currentTime=<ms>&duration=<ms>` | `10_000L` (serialized per addon queue, `Cache-Control: no-cache`) |
| `library` (tracking event) | `AddonEvents.kt:73-102` | Skips `srv1:*` server IDs | `action=libraryAdd\|libraryRemove\|watched\|unwatched` (+ optional `videoId=a,b,...` chunked at `100` IDs) | `10_000L` (serialized per addon queue, `Cache-Control: no-cache`) |

`supportsResource(name, type, id)` (`AddonModels.kt:26-31`): exact `resource.name == name` and `resource.types.contains(type)` and (`idPrefixes.isEmpty()` or `idPrefixes.any { id.startsWith(it) }`). Subtitles additionally allow `resource.name.equals("subtitle", true)` and empty `types` (`AddonSubtitleLoader.kt:100-101, 156-160`).

### 1.4 Stream Response `behaviorHints` & Subtitles
Parsed by `StreamParser.parse` (`StreamParser.kt:15-199`):
- A stream entry is kept only if at least one of `url`, `infoHash`, `externalUrl`, `ytId`, `clientResolve`, `nzbUrl` is non-null (`StreamParser.kt:34`).
- `StreamItem` top-level fields: `name`, `title`, `description` (`description ?: title`), `url`, `infoHash`, `fileIdx`, `externalUrl`, `ytId`, `sources` (`List<String>`), `type` (lowercased), `clientResolve`, `subtitles` (`url` required, `lang`/`language` default `"und"`, `label`/`name`), `nzbUrl`, `servers` (`nzbServers`), `fileMustInclude`.
- Parsed `behaviorHints`:
  - `bingeGroup: String?`
  - `notWebReady: Boolean` — **forced `true` whenever `proxyHeaders != null`** (`StreamParser.kt:64`).
  - `videoHash: String?`
  - `videoSize: Long?`
  - `filename: String?`
  - `proxyHeaders: { request?: Map<String, String>, response?: Map<String, String> }` (blank keys/values dropped; `null` if both maps empty).
  - `clearKeys: String?` — normalized by `toStreamClearKeys()` (`StreamClearKeys.kt:16-43`) to lowercase hex `kid:key,kid:key`. Accepts string (`kid:key,kid:key` or `;`), object `{ kid: key }`, or array `[{ kid, k }]`; each side accepts 32-hex (UUID dashes stripped) or 16-byte base64/base64url. Invalid pairs dropped. Secret — never logged.
- **`countryWhitelist` is NOT parsed or enforced** anywhere in `AddonManifestParser.kt` or `StreamParser.kt`.

### 1.5 HTTP Client, Auth/Header Forwarding, Timeouts & Caching
`AddonPlatform.desktop.kt:47-61`:
- Single shared `OkHttpClient` (`desktopHttpClient`):
  - DNS: `DesktopIPv4FirstDns()`
  - `connectTimeout = 60s`, `readTimeout = 60s`, `writeTimeout = 60s`
  - `followRedirects(true)`, `followSslRedirects(true)`
  - Default `User-Agent` interceptor sets `appUserAgent` only if request has no `User-Agent`.
  - Strips `Accept-Encoding` header from caller-supplied headers in `buildDesktopRequest` (`AddonPlatform.desktop.kt:169, 195-198`) so OkHttp handles decompression transparently.
- Text requests (`httpGetText`, `httpPostJson`, `*WithHeaders`): read full body with **no byte cap** on desktop (unlike `httpRequestRaw`), throw on non-2xx or blank body.
- Raw requests (`httpRequestRaw`): `DefaultRawHttpResponseMaxBytes = 1024 * 1024` (1 MiB, `AddonPlatform.kt:21`); truncation appends `"\n...[truncated]"`. Response header keys lowercased, multi-values joined by `","`.
- **Caching**: Addon HTTP client has **no OkHttp disk cache**; caching is handled higher up (`StreamSearchSessions` 15m TTL in-memory, `StreamLinkCacheRepository` on disk, `MetaDetailsRepository` cache). `forceRefresh=true` adds `Cache-Control: no-cache`.

### 1.6 Storage & Cloud Sync
- Keys in `DesktopStorage.store("nuvio_addons")` (`AddonPlatform.desktop.kt:24-44`):
  - `installed_addon_urls_<profileId>`: JSON `List<String>`
  - `addon_enabled_states_<profileId>`: JSON `Map<String, Boolean>`
- Supabase sync (`AddonRepository.kt:122-171, 370-416`):
  - Pull: `postgrest.from("addons").select { filter { eq("profile_id", currentProfileId) }; order("sort_order", ASC) }`
  - Push: `postgrest.rpc("sync_push_addons", { p_profile_id, p_addons: [{ url, name, enabled, sort_order }], ...syncOriginClientId })`
  - Debounce: `500ms` (`ADDON_PUSH_DEBOUNCE_MS`); skipped when `authState` is not authenticated or `isAnonymous == true`.

---

## 2. JS Plugin / Scraper Runtime (QuickJS)

Sources:
- `composeApp/src/commonMain/kotlin/com/nuvio/app/features/plugins/` (`PluginModels.kt`, `PluginContentIds.kt`, `PluginMediaType.kt`, `PluginRepository.kt`)
- `composeApp/src/fullCommonMain/kotlin/com/nuvio/app/features/plugins/` (`PluginManifestParser.kt`, `PluginRepository.kt`, `PluginSettingsDialog.kt`, `runtime/PluginRuntime.kt`, `runtime/js/JsRuntime.kt`, `runtime/js/JsBindings.kt`, `runtime/host/HostApiRegistry.kt`, `runtime/host/HostFunctions.kt`, `runtime/network/FetchBridge.kt`, `runtime/network/UrlBridge.kt`, `runtime/dom/DomBridge.kt`, `runtime/crypto/CryptoBridge.kt`, `runtime/wasm/WasmBridge.kt`)
- `composeApp/src/desktopMain/kotlin/com/nuvio/app/features/plugins/` (`DesktopQuickJsLibrary.kt`, `PluginCrypto.desktop.kt`, `PluginPlatform.desktop.kt`, `runtime/PluginRuntime.desktop.kt`)

### 2.1 Native Runtime & Dependencies
- Dependency (`gradle/libs.versions.toml:35-36`, `composeApp/build.gradle.kts:1389-1390`):
  - Desktop JVM: `io.github.dokar3:quickjs-kt:1.0.15` (Android full uses local `libs/quickjs-kt-android-1.0.5-nuvio.aar`).
  - HTML Parser: `com.fleeksoft.ksoup:ksoup:0.2.6`.
- Native library extraction (`DesktopQuickJsLibrary.kt:9-41`):
  - Loads classpath resource `jni/{linux|macos|windows}_{aarch64|x64}/libquickjs.{so|dylib|dll}` unless system property `com.dokar.quickjs.library.path` is already set.
  - Installs via `DesktopCache.installVersionedFiles("quickjs/$resourceFolder", ...)` and sets `com.dokar.quickjs.library.path` & `com.dokar.quickjs.library.name`.

### 2.2 Plugin Repository & Manifest Schema
Parsed by `PluginManifestParser.parse(payload)` (`PluginManifestParser.kt:11-28`), `Json { ignoreUnknownKeys = true }`:
```json
{
  "name": "string (required non-blank)",
  "version": "string (required non-blank)",
  "description": "string?",
  "author": "string?",
  "scrapers": [
    {
      "id": "string",
      "name": "string",
      "description": "string?",
      "version": "string",
      "filename": "relative/path.js or https://...",
      "supportedTypes": ["movie", "tv"],
      "enabled": true,
      "hasSettings": false,
      "logo": "string?",
      "contentLanguage": ["en"],
      "supportedPlatforms": ["desktop", "windows", "macos", "linux", "jvm"],
      "disabledPlatforms": [],
      "formats": ["..."],
      "supportedFormats": ["..."],
      "supportsExternalPlayer": true,
      "limited": false
    }
  ]
}
```
- **Platform tags on desktop** (`PluginPlatform.desktop.kt:47-60`): `{"desktop", "jvm", "macos"|"windows"|"linux"}`. Scraper kept iff (`supportedPlatforms` empty or intersects tags) AND (`disabledPlatforms` does not intersect tags) (`PluginRepository.kt:444-451`).
- **Type normalization** (`PluginModels.kt:215-219`): `"series"`, `"show"`, `"other"` -> `"tv"`.
- **Scraper ID format**: `"${manifestUrl.lowercase()}:${info.id}"` (`PluginRepository.kt:396`).
- **Auto-refresh interval**: `PLUGIN_REPOSITORY_REFRESH_INTERVAL_MS = 6 * 60 * 60 * 1_000L` (6 hours, `PluginModels.kt:6`), or when cached scraper count `< repository.scraperCount` (`PluginRepository.kt:453-458`).
- **Manifest URL normalization**: same as addons except no `stremio://` rewrite (`PluginRepository.kt:607-620`).
- **Storage** (`PluginPlatform.desktop.kt:6-43`, store `"nuvio_plugins"`):
  - `plugins_state_<profileId>`: JSON `StoredPluginsState` (with `code = null` on each scraper — legacy inline `code` triggers migration).
  - `scraper_code_<profileId>_<sha256(scraperId)>`: raw JS source.
  - `settings_<scraperId>`: JSON object of user-configured scraper settings (shared across profiles, NOT profile-scoped).
- **Cloud Sync** (`PluginRepository.kt:136-195, 473-490`):
  - Pull: `postgrest.from("plugins").select { filter { eq("profile_id", currentProfileId) }; order("sort_order", ASC) }`
  - Push: `postgrest.rpc("sync_push_plugins", { p_profile_id, p_plugins: [{ url, name, enabled, sort_order }] })` (note: unlike addons, `PluginRepository.pushToServer` does NOT check anonymous auth state or debounce).

### 2.3 Concurrency, Timeouts, Sandboxing & Bytecode Cache
- `MAX_CONCURRENT_PLUGINS = 10` (`Semaphore(10)`, `PluginRuntime.kt:43, 48`).
- `PLUGIN_TIMEOUT_MS = 60_000L` per scraper run (`PluginRuntime.kt:44, 71`).
- `pluginDispatcher`: `Dispatchers.Default.limitedParallelism(1)` on desktop (`PluginRuntime.desktop.kt:7`) — **all QuickJS evaluation on desktop is serialized on a single thread** even though semaphore permits 10 concurrent suspended executions (awaiting async `fetch` / `setTimeout`).
- **Search pause gate**: `runWhenSearchActive` (`PluginRuntime.kt:258-281`) cancels and restarts in-flight scraper execution when `PluginRuntime.setSearchPaused(true)` is called (e.g., entering player or clearing streams). `testScraper()` bypasses the pause gate.
- **Bytecode caching** (`JsRuntime.kt:21-46`): compiles `polyfill.js`, `call.js`, and `settings-call.js` once to QuickJS bytecode (`@Volatile` singletons) and evaluates bytecode directly on subsequent runs.
- **Sandbox / memory limits on desktop**: `QuickJs.configurePluginRuntime()` in `PluginRuntime.desktop.kt:9` is a **no-op (`Unit`)**. No explicit QuickJS heap memory cap, GC threshold, stack size cap, or CPU interrupt handler is configured on desktop.
- **No JS `localStorage` / persistent storage API** is exposed. Only read-only `SCRAPER_SETTINGS` injected at startup.
- **No host URL/SSRF allowlist** is enforced in `FetchBridge` — scrapers can fetch arbitrary HTTP(S) URLs reachable from the user's machine.

### 2.4 Native Host Functions (`__*`) & JS Globals / Polyfills

#### Registered Native Host Functions
| Module | Native Function | Signature / Behavior |
| --- | --- | --- |
| `HostFunctions.kt` | `__plugin_sleep(ms)` | `asyncFunction`; coroutine `delay(ms.coerceIn(0, 60_000))` |
| `HostFunctions.kt` | `console.{log,error,warn,info,debug}` | Routes to Kermit tag `"PluginRuntime"` as `Plugin:<scraperId> ...` |
| `HostFunctions.kt` | `__get_scraper_id()` | Returns `scraperId` |
| `HostFunctions.kt` | `__get_scraper_settings()` | Returns JSON string of `settings_<scraperId>` (or `"{}"`) |
| `HostFunctions.kt` | `__get_tmdb_api_key()` | Returns `TmdbSettingsRepository.effectiveApiKey()` (exposes user/app TMDB key to all plugins!) |
| `HostFunctions.kt` | `__get_call_args()` | Returns `{"tmdbId","mediaType","season","episode"}` JSON |
| `HostFunctions.kt` | `__capture_result(json)` | Completes `CompletableDeferred<String>` with returned JSON |
| `FetchBridge.kt` | `__native_fetch(url, method, headersJson, bodyKind, body, followRedirects)` | `asyncFunction`; `bodyKind` in `{"none","text","base64"}`; default `User-Agent` = `"Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 $appUserAgent"` (case-sensitive key check `"User-Agent"`); calls `httpRequestRaw` (1 MiB cap); truncates response header values to `8192` chars; returns JSON `{ok, status, url, statusText, body, bodyBase64, headers}` |
| `UrlBridge.kt` | `__parse_url(urlString)` | Parses via `io.ktor.http.Url`, returns `{protocol, host, hostname, port, pathname, search, hash}` |
| `DomBridge.kt` | `__cheerio_load(html)` | `Ksoup.parse(html)`, stores up to `MAX_CACHED_DOCUMENTS = 8` (FIFO eviction deletes doc & its cached elements) |
| `DomBridge.kt` | `__cheerio_select(docId, sel)` | `doc.select(sel)`, returns JSON array of element IDs |
| `DomBridge.kt` | `__cheerio_find(docId, elId, sel)` | `el.select(sel)`, returns JSON array of element IDs |
| `DomBridge.kt` | `__cheerio_text(docId, commaIds)` | Joins `.text()` with `" "` |
| `DomBridge.kt` | `__cheerio_html(docId, elId)` | `doc.html()` if `elId` empty, else `el.html()` |
| `DomBridge.kt` | `__cheerio_inner_html(docId, elId)` | `el.html()` |
| `DomBridge.kt` | `__cheerio_attr(docId, elId, name)` | Returns `"__UNDEFINED__"` sentinel if null/empty |
| `DomBridge.kt` | `__cheerio_next/prev(docId, elId)` | Sibling element ID or `"__NONE__"` |
| `CryptoBridge.kt` | `__crypto_get_random_values_hex(len)` | `SecureRandom` hex |
| `CryptoBridge.kt` | `__crypto_digest_hex_raw(alg, dataHex)` | `MD5`, `SHA-1`, `SHA-256`, `SHA-384`, `SHA-512` |
| `CryptoBridge.kt` | `__crypto_hmac_hex_raw(alg, keyHex, dataHex)` | `HmacMD5/SHA1/SHA256/SHA384/SHA512` |
| `CryptoBridge.kt` | `__crypto_pbkdf2_hex(passHex, saltHex, iter, keyBits, alg)` | Custom PBKDF2 loop using JCA `Mac` |
| `CryptoBridge.kt` | `__crypto_aes_encrypt_hex / decrypt_hex(mode, keyHex, ivHex, dataHex)` | `AES-CBC`, `AES-ECB`, `AES-GCM` (128-bit tag), `PKCS5Padding` or `NoPadding`; key 16/24/32 bytes |
| `CryptoBridge.kt` | `__crypto_sign_hex / verify_hex(alg, keyHex, [sigHex,] dataHex)` | `RSASSA-PKCS1-V1_5[-SHA256]` (PKCS#8/X.509) & `ECDSA[-SHA256]` |
| `CryptoBridge.kt` | Legacy: `__crypto_digest_hex`, `__crypto_hmac_hex`, `__crypto_base64_encode/decode`, `__crypto_utf8_to_hex`, `__crypto_hex_to_utf8` | UTF-8/Base64 (URL-safe tolerant) helpers |
| `WasmBridge.kt` | *(none)* | Empty placeholder stub |

#### JS Globals & Polyfills (`JsBindings.kt:4-1119`)
- **Globals**: `SCRAPER_ID`, `SCRAPER_SETTINGS`, `TMDB_API_KEY`, `global = window = self = globalThis`, `console`.
- **Timers**: `setTimeout`, `clearTimeout`, `setInterval`, `clearInterval` backed by `__plugin_sleep` (clamped `0..60_000ms`; interval min `1ms`).
- **`fetch(url, options)`**: supports `method`, `headers` (Map/Headers-like, array of pairs, or plain object), `body` (string, `ArrayBuffer`, `ArrayBufferView`), `redirect: 'manual'`. Response object provides `ok`, `status`, `statusText`, `url`, `headers.get(name)`, `arrayBuffer()`, `text()`, `json()` (returns `null` on empty body or parse failure — never rejects!).
- **`AbortController` / `AbortSignal`**: pure JS event emitter (not wired to cancel OkHttp calls in `__native_fetch`).
- **`atob` / `btoa`**, **`TextEncoder` / `TextDecoder`** (UTF-8 via hex bridges).
- **`URL` / `URLSearchParams`**: relative resolution handles `/path` and sibling paths against `base`; `URLSearchParams.getAll()` returns max 1 value (overwrites duplicate keys in `_params` map).
- **`CryptoJS`**: `enc.{Hex,Utf8,Latin1,Base64,Base64url}`, `lib.{WordArray,CipherParams}`, `format.OpenSSL` (Salted__ EVP_KDF MD5 passphrase derivation), `mode.{CBC,GCM,ECB}`, `pad.{Pkcs7,NoPadding}`, `MD5/SHA1/SHA256/SHA384/SHA512`, `Hmac*`, `PBKDF2`, `AES.{encrypt,decrypt}`.
- **`crypto` (WebCrypto)**: `subtle.{digest, importKey(raw|pkcs8|spki), exportKey, generateKey(AES-CBC|AES-GCM|HMAC), deriveBits(PBKDF2), deriveKey, encrypt(AES-CBC|AES-GCM 128-bit no AAD), decrypt, sign(HMAC|RSA|ECDSA), verify(constant-time HMAC|RSA|ECDSA)}`, `getRandomValues`, `randomUUID`.
- **`WebAssembly`**: stub `instantiate` logs warning and returns `{ instance: { exports: {} }, module: {} }`.
- **`cheerio`**: `load(html)` returning `$` with methods `each`, `find`, `text`, `html`, `attr`, `first`, `last`, `next`, `prev`, `eq`, `get`, `map`, `filter`, `children`, `parent`, `toArray`, `$.html`.
- **`require(name)`**: resolves `'cheerio'`, `'cheerio-without-node-native'`, `'react-native-cheerio'` -> `cheerio`; `'crypto-js'` -> `CryptoJS`; anything else throws.
- **ES polyfills**: `Array.prototype.{flat, flatMap}`, `Object.{entries, fromEntries}`, `String.prototype.replaceAll`.

> **Desktop Bugs / Quirks to Know for 1:1 Rebuild**:
> 1. **Binary `fetch().arrayBuffer()` corruption on desktop**: `AddonPlatform.desktop.kt:134-143` constructs `RawHttpResponse` without passing `bodyBytes`, so `bodyBytes` defaults to `body.encodeToByteArray()` after charset decoding & truncation. Fix in rebuild by capturing raw bytes before decoding.
> 2. **`cheerio` polyfill divergences** (`JsBindings.kt:1032-1043`): `parent()` always returns empty wrapper; `children(sel)` calls `this.find(sel || '*')` (all descendants, not direct children); `filter(stringSelector)` returns `wrapper` unchanged.
> 3. **Plugin `getPluginSettingsLayout()`** (`PluginRuntime.kt:89-121`) does NOT register `DomBridge` or `WasmBridge` (only `HostFunctions`, `FetchBridge`, `UrlBridge`, `CryptoBridge`).
> 4. **`PluginSettingsDialog.kt:79`**: reads `isPassword` boolean from layout field `"text"` but never masks the `NuvioInputField`.
> 5. **Unchecked `TMDB_API_KEY` exposure**: any installed JS plugin can read `globalThis.TMDB_API_KEY`.
> 6. **`PluginRuntime.kt:169-171`**: calls `deferred.await()` twice (harmless no-op).

### 2.5 Execution Contract & Return Shape
Module wrapper (`PluginRuntime.kt:177-183`):
```js
var module = { exports: {} };
var exports = module.exports;
(function() { /* plugin code */ })();
```
- **ID resolution** (`PluginRepository.kt:356-380`, `PluginContentIds.kt:3-24`, `PluginMediaType.kt:4-12`):
  - `pluginContentId` strips `tmdb:` / `tmdb/`, strips `:season:episode` suffix, takes substring before `/`.
  - `TmdbService.ensureTmdbId(trimmed, mediaType)` converts IMDb/etc. to TMDB ID.
  - `jsPluginMediaType` restores `"series"` if `mediaType` is `"tv"`, `season`/`episode` non-null, and `supportedTypes` contains `"series"`.
- **Stream entrypoint**: `(module.exports.getStreams || globalThis.getStreams)(tmdbId, mediaType, season, episode)` (`JsBindings.kt:29-46`). Note `season`/`episode` are `undefined` (not `null`) when omitted.
  - Expected array of `{ url (string or {url}), title?, name?, quality?, size?, language?, provider?, type?, seeders?, peers?, infoHash?, headers?, subtitles?: [{ url, language, name?, headers? }], behaviorHints?: { clearKeys? } }`.
  - Strings containing `"[object"` are discarded (`PluginRuntime.kt:255`).
  - `PluginRuntimeResult.toStreamItem()` (`StreamFetchSupport.kt:82-135`): strips `Range` header; if any request headers remain, sets `notWebReady = true` and `proxyHeaders.request`; formats `description` as `"[scraperName • ]quality • size • language"`.
- **Settings entrypoint**: `(module.exports.onSettings || globalThis.onSettings)()` (`JsBindings.kt:49-62`). Returns array of field objects with `type` in `{"header", "info", "text", "select", "toggle"}`, `key`, `label`, `description?`, `placeholder?`, `options?: [{ label, value }]`, `defaultValue?`, `isPassword?`.
- **Test button**: `PluginRepository.testScraper(id)` runs `tmdbId = "603"` (The Matrix), `movie` (or `tv` S01E01 if movie unsupported).

---

## 3. Stream Aggregation, Parsing, Filtering, Sorting & Auto-Play

Sources:
- `composeApp/src/commonMain/kotlin/com/nuvio/app/features/streams/` (`StreamsRepository.kt`, `StreamSearchSessions.kt`, `StreamFetchSupport.kt`, `StreamAutoPlaySelector.kt`, `StreamAutoPlayPolicy.kt`, `StreamAutoPlayLoadingPolicy.kt`, `FilenameEpisodeMatcher.kt`, `StreamBadgeRules.kt`, `StreamBadgePresentation.kt`, `DeferredStreamBadges.kt`, `BingeGroupCacheRepository.kt`, `StreamLinkCacheRepository.kt`, `PlaybackAvailability.kt`, `PlaybackUrlCredentials.kt`, `YouTubeStreamResolver.kt`)
- `composeApp/src/commonMain/kotlin/com/nuvio/app/features/debrid/` (`DebridStreamPresentation.kt`, `DebridStreamFormatter.kt`, `DebridStreamFormatterDefaults.kt`, `DebridStreamTemplateEngine.kt`)
- `composeApp/src/commonMain/kotlin/com/nuvio/app/features/usenet/` (`StreamRanking.kt`, `StreamRankingEngine.kt`, `ReleaseNameValues.kt`, `BuiltInUsenetOrder.kt`)
- `composeApp/src/commonMain/kotlin/com/nuvio/app/StreamDestination.kt`
- `composeApp/src/desktopMain/kotlin/com/nuvio/app/features/player/desktop/` (`DesktopPlaybackUserAgent.kt`, `NativePlayerController.kt`, `PlaybackSource.kt`)
- `composeApp/src/desktopMain/native/windows/player_bridge.cpp:1891-1915`

### 3.1 Aggregation & Session Caching (`StreamSearchSessions.kt`)
- **Shared search cache**: `StreamSearchSessions` (`StreamSearchSessions.kt:67-231`) holds up to `MAX_SESSIONS = 12` LRU in-memory sessions with `COMPLETED_TTL_MS = 15 * 60 * 1_000L` (only sessions with ≥1 stream are kept after completion).
- **Cache key** (`StreamSearchKey`): `(profileId, type, videoId, season, episode, sourceConfiguration)` where `sourceConfiguration` concatenates all addon IDs, server IDs, usenet config hash, plugin IDs, and debrid cache-check fingerprint (`provider:apiKey.hashCode()`). Switching profile or changing sources for the same episode cancels/evicts stale sessions.
- **Parallel dispatch** (`launchStreamSearchTasks`, `StreamSearchSessions.kt:234-312`):
  1. Installed addons (`stream` resource) -> parsed -> immediately runs `LocalDebridAvailabilityService.annotateCachedAvailability` once per search before emitting.
  2. Media server sources (`ServerStreams.sources(...)`; if `videoId` starts with `srv1:`, addons, plugins, and built-in Usenet are skipped completely — `StreamsRepository.kt:175-186`).
  3. Built-in Usenet (`UsenetStreamSource`).
  4. JS plugin scrapers (grouped per-scraper as `plugin:<id>` or per-repo as `plugin-repo:<url>` when `groupStreamsByRepository == true`, sorted alphabetically inside repo groups via `sortedForGroupedDisplay()`).
- **Embedded streams short-circuit**: `MetaDetailsRepository.findEmbeddedStreams(videoId)` skips all network sources (`StreamsRepository.kt:153-173`).
- **Group ordering** (`StreamAutoPlaySelector.orderAddonStreams`, `StreamAutoPlaySelector.kt:9-39`):
  1. Preferred server groups (`useCatalogMetadata == true` or `srv1:` target)
  2. Direct-debrid groups (`addonId.startsWith("debrid:")` or containing direct-debrid addon streams)
  3. Installed addons + Built-in Usenet (placed at `BuiltInUsenetOrder` index via `addonsAbove` URLs)
  4. Remaining plugin groups
- **No cross-addon stream deduplication** exists in `StreamsRepository` or `DebridStreamPresentation`. Deduplication only occurs for:
  - Built-in Usenet duplicates across indexers (`NewznabProtocol.withoutDuplicates`, when `hideDuplicates == true`).
  - `DirectDebridStreamPreparer` candidate queue (by `preparationKey()`).
  - `StreamBadgeMatcher` badges (by `(imageURL.ifBlank { name }).lowercase()`).

### 3.2 Two Release Filename / Title Parsers
The codebase maintains **two separate parsers** (keep distinct when rebuilding for parity):

1. **`DebridStreamMetadata`** (`DebridStreamPresentation.kt:157-462`) — used for managed debrid streams (reads `clientResolve.stream.raw.parsed` first, then falls back to regexes over `name`, `title`, `description`, `behaviorHints.filename`, `cachedName`, `torrentName`, `raw.filename`):
   - **Resolution**: `2160p?|4k|uhd`, `1440p?|2k`, `1080p?|fhd`, `720p?|hd`, `576p?`, `480p?|sd`, `360p?`, else `UNKNOWN`.
   - **Quality (source)**: `remux` -> `BLURAY_REMUX`, `blu-ray|bluray|bdrip|brrip` -> `BLURAY`, `web-dl|webdl` -> `WEB_DL`, `webrip|web-rip` -> `WEBRIP`, `hdrip` -> `HDRIP`, `hd-rip|hcrip` -> `HD_RIP`, `dvdrip` -> `DVDRIP`, `hdtv` -> `HDTV`, tokens `cam`/`ts`/`tc`/`scr`.
   - **Visual tags**: `HDR_DV`, `DV_ONLY`, `HDR_ONLY`, `HDR10_PLUS` (`hdr10+`/`hdr10plus`), `HDR10`, `DV` (`dv|dovi|dolby[ ._-]?vision`), `HDR`, `HLG`, `TEN_BIT` (`10bit|10 bit`), `THREE_D`, `IMAX`, `AI`, `SDR`, `H_OU`, `H_SBS`.
   - **Audio tags**: `ATMOS`, `DD_PLUS` (`dd+|ddp|dolby digital plus`), `DD` (`dd|ac3|dolby digital`), `DTS_X` (`dts:x|dtsx`), `DTS_HD_MA`, `DTS_HD`, `DTS_ES`, `DTS`, `TRUEHD` (`truehd|true hd`), `OPUS`, `FLAC`, `AAC`.
   - **Audio channels**: `7.1`, `6.1`, `5.1|6ch`, `2.0`.
   - **Encode**: `AV1`, `HEVC` (`hevc|h265|x265`), `AVC` (`avc|h264|x264`), `XVID`, `DIVX`.
   - **Languages**: `EN, HI, IT, ES, FR, DE, PT, PL, CS, LA, JA, KO, ZH, MULTI, UNKNOWN`; strips media title (`parsedTitle` / `resolve.title`) first per text to avoid false matches like *"The French Dispatch"*. Intentionally omits ambiguous short tokens (`"por"`, `"chi"`, `"fra"`).
   - **Release group**: `-([a-z0-9][a-z0-9._]{1,24})($|\.)`.
   - **Size**: `raw.size ?: behaviorHints.videoSize ?: debridCacheStatus.cachedSize` (GB filters use decimal `1_000_000_000L` bytes/GB!).

2. **`StreamReleaseParser` + `ReleaseNameValues`** (`StreamRankingEngine.kt:42-119`, `ReleaseNameValues.kt:13-203`) — used for built-in Usenet and media server template formatting:
   - Bounds input to `2048` chars; strips `.mkv|.mp4|.m2ts|.ts|.nzb`; strips leading `[AnimeGroup]` before finding title end.
   - Extracts `title`, `year`, `season`, `episodes`, `resolution`, `quality`, `codec` (`HEVC|AV1|AVC`), `visual`, `audio` (dedupes DTS family to most specific + prefers `DD+` over `DD`), `channels` (`7.1/6.1/5.1/2.0`), `languages` (18 tokens incl. `dual`/`multi`), `releaseGroup` (handles `D-Z0N3`, strips trailing repost tags `-xpost|-repost|-postbot|-xsp|-obfuscated|-scrambled|-asrequested|-alternativetorequested|-rakuv*|-buymore|-4p|-4planet|-chamele0n|-whiterev|[TGx]`, excludes trailing `WEB-DL`), `editions` (`Extended`, `Theatrical`, `Director's Cut`, `Remastered`, `Unrated`, `Uncut`, `Criterion`), `networks` (`Amazon`/`amzn`, `Netflix`/`nf`, `Disney+`/`dsnp`, `Apple TV+`/`atvp`, `HBO Max`/`hmax`, `Max`, `Hulu`, `Peacock`/`pcok`, `Paramount+`/`pmtp`, `Stan`, `Crave`).
   - Note: `StreamRankingEngine` uses binary **GiB** (`1_073_741_824.0`), unlike `DebridStreamPresentation`'s decimal GB (`1_000_000_000L`).

### 3.3 Filtering, Sorting & Custom Templates (Debrid Streams)
- `DebridStreamPresentation.apply()` (`DebridStreamPresentation.kt:12-34`):
  - Active only when `settings.canResolvePlayableLinks == true`.
  - Drops streams for inactive debrid resolvers and drops `NOT_CACHED` streams from cache-check-capable providers.
  - Only **managed debrid streams** (`isDirectDebridStream` or cache-checked torrent with state != `CHECKING`) are filtered/sorted/formatted; direct HTTP/plugin/server/Usenet streams pass through untouched (after managed streams).
- **`DebridStreamPreferences`** (`DebridSettings.kt:101-130`):
  - Limits: `maxResults` (`0..100`, `0`=unlimited), `maxPerResolution` (`0..100`), `maxPerQuality` (`0..100`), `sizeMinGb`/`sizeMaxGb` (`0..100`).
  - Required/Excluded/Preferred lists for: `Resolutions`, `Qualities`, `VisualTags`, `AudioTags`, `AudioChannels`, `Encodes`, `Languages`, `ReleaseGroups` (required/excluded only).
  - Multi-key `sortCriteria: List<DebridStreamSortCriterion>` with keys: `RESOLUTION`, `QUALITY`, `VISUAL_TAG`, `AUDIO_TAG`, `AUDIO_CHANNEL`, `ENCODE`, `SIZE`, `LANGUAGE`, `RELEASE_GROUP` (`ASC`/`DESC`). Default `originalOrder` is empty (preserves addon order). Legacy `DebridStreamSortMode`: `DEFAULT`, `QUALITY_DESC` (`RES DESC, QUAL DESC, SIZE DESC`), `SIZE_DESC`, `SIZE_ASC`.
- **`DebridStreamTemplateEngine`** (`DebridStreamTemplateEngine.kt:8-396`):
  - Placeholder syntax: `{field.path::transform::...}` or conditional `{cond["trueBranch"||"falseBranch"]}`.
  - Condition combinators: `::and::`, `::or::`. Operators: `exists`, `istrue`, `isfalse`, `=`, `~`/`~=`, `>=`, `<=`, `>`, `<`.
  - Transforms: `title`, `lower`, `upper`, `bytes` (binary 1024 units), `time` (`Xh Ym` / `Xm Ys` / `Xs`), `join('sep')`, `replace('a','b')`.
  - Default `NAME_TEMPLATE` (`DebridStreamFormatterDefaults.kt:9`): `{stream.resolution::exists["{stream.resolution} "||""]}{service.shortName::exists["{service.shortName}"||"Cloud"]}{stream.type::=usenet::or::stream.type::=server[""||" Instant"]}`. Default `DESCRIPTION_TEMPLATE = ""`. Also includes `DETAILED_NAME_TEMPLATE` / `DETAILED_DESCRIPTION_TEMPLATE` presets.

### 3.4 Regex Badge Packs & Deferred Matching
- `StreamBadgeRules` (`StreamBadgeRules.kt:9-367`): up to `STREAM_BADGE_IMPORT_LIMIT = 3` imported JSON badge packs (`{ filters: [{ id, groupId, name, pattern, imageURL, isEnabled, tagColor, tagStyle, textColor, borderColor }], groups: [{ id, name, color, isExpanded }] }`), one active at a time (player can override via `playerBadgeSource`).
- Regex cache (`StreamBadgePresentation.kt:6-132`): compiles active rules once per rules change; LRU matched-badge cache (`MATCHED_CACHE_LIMIT = 1024`) keyed by `StreamBadgeMatcher.matchKey(stream)`.
- `DeferredStreamBadges` (`DeferredStreamBadges.kt:22-118`): streams that `DebridStreamPresentation` formats match synchronously; all others queue for background parallel batches of `BATCH_SIZE = 8`, pausing when playback starts.
- Storage: `nuvio_stream_badge_settings` (synced; migrates legacy `debrid_stream_badge_rules` from `nuvio_debrid_settings`, `StreamBadgeSettingsStorage.desktop.kt:20-70`).

### 3.5 Auto-Play, Binge-Group Matching & Reuse Last Link
- **Defaults** (`PlayerSettingsRepository.kt:58-107`):
  - `streamReuseLastLinkEnabled = false`, `streamReuseLastLinkCacheHours = 24`
  - `streamAutoPlayMode = MANUAL` (`MANUAL` | `FIRST_STREAM` | `REGEX_MATCH`)
  - `streamAutoPlaySource = ALL_SOURCES` (`ALL_SOURCES` | `INSTALLED_ADDONS_ONLY` | `ENABLED_PLUGINS_ONLY`)
  - `streamAutoPlayTimeoutSeconds = 3` (`0` = instant, `1..30` = bounded wait, `Int.MAX_VALUE` = unlimited with 60s hard fallback)
  - `streamAutoPlayPreferBingeGroup = true`, `streamAutoPlayReuseBingeGroup = false`
- **Reuse Last Link** (`StreamLinkCacheRepository.kt:41-161`, `StreamDestination.kt:304-465`):
  - Content key: `"$type|$parentMetaId|s$season|e$episode|$videoId"` (series) or `"$type|$videoId"` (movie), stored in `nuvio_stream_link_cache` under `"stream_link_<polyHash>"` (profile-scoped).
  - Checked *before* starting stream search when `!manualSelection`.
  - Built-in Usenet entries store `nzbUrl` with API keys substituted by `{indexer-key:<id>}` placeholders (`UsenetKeptLinks.kt:8-33`), never the ephemeral loopback URL; restored & re-opened via `UsenetPlayback.prepare()`.
  - P2P entries store `infoHash`, `fileIdx`, `sources`.
  - `PlaybackUrlCredentials.kt` classifies expiring URL query keys (`token`, `sig`, `expires`, `jwt`, `hmac`, `policy`, etc.) and provides `redactedForLogs()`.
- **Binge-Group Next-Episode Matching** (`StreamsRepository.kt:340-377`, `BingeGroupCacheRepository.kt:3-53`, `FilenameEpisodeMatcher.kt:8-98`):
  - Cache store `nuvio_binge_group_cache` saves three keys per content ID (`binge_group_<hash>`, `binge_group_fn_<hash>`, `binge_group_ih_<hash>`). Even in `MANUAL` mode, a cached binge group triggers direct auto-play overlay (`bingeGroupDirectFlow`).
  - Before `timeoutElapsed`, priority order is:
    1. Exact `bingeGroup` + transformed next-episode `filename` (`FilenameEpisodeMatcher.buildNextFilename` rewrites zero-padded `S01E02`, `01x02`, or `E02`/`Ep02` patterns).
    2. Exact `bingeGroup` + case-insensitive `infoHash`.
    3. Exact `bingeGroup` + `isAutoPlayable`.
- **Regex Auto-Play** (`StreamAutoPlaySelector.kt:132-169`): matches case-insensitively across `addonName + name + streamLabel + description + playableDirectUrl`; **custom quirk**: additionally extracts negative-lookahead alternation groups matching `\(\?![^)]*?\(([^)]+)\)\)` and applies them as `\b(word1|word2)\b` exclusion regexes.
- **Auto-play candidate eligibility** (`StreamAutoPlaySelector.kt:195-213`): playable direct URL, `serverTarget`, supported Usenet not badged `UNAVAILABLE`, P2P torrent (when `p2pEnabled` and not pending debrid check), ready debrid stream matching active resolver, or internal `nuvio://` external link.

### 3.6 HTTP Headers, User-Agent Fallback, ClearKeys & No Local Proxy
- **There is NO local HTTP proxy server for `proxyHeaders` on desktop.**
- `StreamDestination.kt:650-651, 899-900` sanitizes `proxyHeaders.request` (drops blank entries and `Range`, `PlayerEngine.kt:437-449`).
- `NativePlayerController.kt:184-236, 405-406, 1472-1481`:
  - Adds Chrome 133 `DEFAULT_USER_AGENT` if caller omitted `User-Agent` (`DesktopPlaybackUserAgent.kt:9-11`).
  - On HTTP `403` or `428`, retries once with `FALLBACK_USER_AGENT = "NuvioPlayer/1.0"` and caches that host in `fallbackUaHosts` (max `64` non-loopback hosts, clears on overflow).
  - Formats headers as `"Key: Value"` lines and passes directly to `player_bridge` -> libmpv `http-header-fields` (escaping `\` and `,`, `player_bridge.cpp:1905-1915`).
  - External players are blocked from streams requiring `clearKeys` or unsupported headers.
- **ClearKey DRM** (`ClearKeyLavfOptions.kt:14-26`): formats `kid:key` hex into libmpv `stream-lavf-o` (`cenc_decryption_keys=%n%...,decryption_keys=%n%...,seg_format_options=%n%...`, plus single-key `cenc_decryption_key`/`decryption_key` for older FFmpeg builds).
- **YouTube `ytId` fallback** (`YouTubeStreamResolver.kt:12-38`): resolves `https://www.youtube.com/watch?v=$ytId` via `TrailerPlaybackResolver` when in-app YouTube playback is enabled; otherwise opens as external link.

---

## 4. Debrid Integrations & Cloud Library

Sources:
- `composeApp/src/commonMain/kotlin/com/nuvio/app/features/debrid/` (all files)
- `composeApp/src/desktopMain/kotlin/com/nuvio/app/features/debrid/DebridSettingsStorage.desktop.kt`
- `composeApp/src/commonMain/kotlin/com/nuvio/app/features/cloud/` (all files)

### 4.1 Supported Providers (`DebridProvider.kt:28-72`)
| Provider | ID | Short | UI Visible | Auth Method | Capabilities |
| --- | --- | --- | --- | --- | --- |
| **Torbox** | `torbox` | `TB` | Yes | `DeviceCode` (+ API key) | `ClientResolve`, `LocalTorrentCacheCheck`, `LocalTorrentResolve`, `CloudLibrary` |
| **Premiumize** | `premiumize` | `PM` | Yes | `DeviceCode` (+ API key) | `ClientResolve`, `LocalTorrentCacheCheck`, `LocalTorrentResolve`, `CloudLibrary` |
| **Real-Debrid** | `realdebrid` | `RD` | **No** (`visibleInUi = false`) | `ApiKey` | `ClientResolve` only (no cache check, no local torrent resolve, no cloud library) |

`preferredResolverProviderId` picks the active resolver; only **one** active resolver credential drives `DirectDebridPlaybackResolver` and `LocalDebridAvailabilityService` at a time.

### 4.2 Auth Flows (`DebridApiClients.kt`, `DebridProviderApis.kt`)
- **TorBox** (`https://api.torbox.app`, Bearer token):
  - Validate key: `GET /v1/api/user/me` (2xx = valid).
  - Device code start: `GET /v1/api/user/auth/device/start?app=<appName>` -> `{ device_code, code, verification_url, friendly_verification_url, interval (default 5s), expires_at }`.
  - Device code poll: `POST /v1/api/user/auth/device/token` `{ device_code }` -> `{ data: { access_token } }`. Pending detected via message substrings (`"pending"`, `"not authorized"`, `"not been used"`, `"not used yet"`, `"scan the code"`) or HTTP `404`/`409`/`425`; expired on `"expired"` or HTTP `410`.
- **Premiumize** (`https://www.premiumize.me`, Bearer token):
  - Requires build-time generated `PremiumizeConfig.CLIENT_ID` from `local.properties` `PREMIUMIZE_CLIENT_ID` (`composeApp/build.gradle.kts:204-213`).
  - Validate key: `GET /api/account/info` (`2xx` and `status == "success"`).
  - Device code start: `POST /token` form `response_type=device_code&client_id=<id>`.
  - Device code poll: `POST /token` form `grant_type=device_code&code=<deviceCode>&client_id=<id>`. Maps `authorization_pending`/`slow_down` -> `Pending`; `invalid_grant`/`expired_token` -> `Expired`; `access_denied` -> `Failed`; HTTP `400` with blank error -> `Pending`.
- **Real-Debrid** (`https://api.real-debrid.com/rest/1.0`, Bearer token, hidden in UI):
  - Validate key: `GET /user` (2xx). No device code flow implemented.

Pending device-auth JSON is persisted per provider under `debrid_pending_device_authorization_<providerId>` (`DebridSettingsStorage.desktop.kt:31, 69-75`).

### 4.3 Instant Availability Check (`LocalDebridService.kt`, `LocalDebridAvailabilityService.kt`)
- **TorBox**: `POST /v1/api/torrents/checkcached?format=object` body `{ "hashes": ["<lowercase>"] }`.
  - **Alternative-hash alias handling** (`resolveTorboxAliasMatches`, `LocalDebridService.kt:104-137`): if TorBox returns canonical hash keys that don't match requested aliases, single-hash queries map the returned value straight to the requested hash; multi-hash batches re-query each unmatched hash individually in parallel.
- **Premiumize**: `POST /api/cache/check` form `items[]=magnet:?xt=urn:btih:<hash>` (repeated). Maps parallel arrays `response[]`, `filename[]`, `filesize[]`.
- Cache states: `CHECKING`, `CACHED`, `NOT_CACHED`, `UNKNOWN`. Only `CACHED`/`NOT_CACHED` are terminal (`FINAL_CACHE_STATES`).

### 4.4 Magnet / Torrent / Hoster Resolution (`DirectDebridResolver.kt`, `DebridProviderApis.kt`, `DebridFileSelectors.kt`)
- In-memory resolve cache: `DEBRID_RESOLVE_CACHE_TTL_MS = 15 * 60 * 1_000L` (15m), keyed by `providerId|fingerprint(apiKey)|identity|fileIdx|filename|season|episode`. Coalesces concurrent in-flight resolves per key via `inFlightResolves`.
- **No NZB resolution** goes through `DirectDebridPlaybackResolver`.
- **TorBox resolution** (direct `clientResolve` and local torrent resolve):
  1. `POST /v1/api/torrents/createtorrent` multipart form: `magnet`, `add_only_if_cached=true`, `allow_zip=false` (`409` -> `NotCached`, `401/403` -> `Error`, else `Stale`).
  2. `GET /v1/api/torrents/mylist?id=<torrentId>&bypass_cache=true`.
  3. Select video file via `TorboxFileSelector` (checks `video/*` mime or extension).
  4. `GET /v1/api/torrents/requestdl?token=<key>&torrent_id=<id>&file_id=<fid>&zip_link=false&redirect=false&append_name=false`.
- **Premiumize resolution** (magnets AND direct hoster URLs via `playableDirectUrl` fallback in `PremiumizeDebridProviderApi:174-177`):
  - `POST /api/transfer/directdl` form `src=<magnet_or_url>`. Errors mentioning `"cache"`/`"not found"` -> `NotCached`. Selects file via `PremiumizeDirectDownloadFileSelector`.
- **Real-Debrid resolution** (`clientResolve` only, hidden):
  1. `POST /torrents/addMagnet` form `magnet`.
  2. `GET /torrents/info/{id}` -> select file via `RealDebridFileSelector`.
  3. `POST /torrents/selectFiles/{id}` form `files=<fileId>` (accepts `2xx` or `202`).
  4. `GET /torrents/info/{id}` -> requires `status == "downloaded"` and non-empty `links[0]`.
  5. `POST /unrestrict/link` form `link=<link>` -> returns `download` URL.
  6. Deletes torrent (`DELETE /torrents/delete/{id}`) in `finally` if resolution did not complete.
- **Shared File Selection Rules** (`DebridFileSelectors.kt:59-189`):
  - Video extensions: `.mp4 .mkv .webm .avi .mov .m4v .ts .m2ts .wmv .flv`.
  - Precedence (strict `singleOrNull()` — ambiguous multi-match returns null): (1) exact/suffix normalized path match (case-sensitive then insensitive), (2) basename match, (3) `" & "` normalized to `" and "` path & basename match, (4) release name without extension match, (5) `(?<![a-z0-9])(?:s0*S e0*E|0*S x 0*E)(?![0-9])` regex match. If `names` or `episodePattern` was present and didn't match, returns `null` (does NOT fall back to `fileIdx` or largest file!). Otherwise uses `fileIdx`, then largest playable file.

### 4.5 Cloud Library Browsing (`features/cloud/`)
- **TorBox** (`TorboxCloudLibraryProviderApi.kt:13-62`): lists all 3 endpoints:
  - `GET /v1/api/torrents/mylist?offset=<n>&limit=<n>`
  - `GET /v1/api/usenet/mylist?offset=<n>&limit=<n>`
  - `GET /v1/api/webdl/mylist?offset=<n>&limit=<n>`
  - **Pagination & size-cap handling** (`DebridApiClients.kt:32, 544-565`): `cloudListResponseMaxBytes = 16 MiB`, starts `limit = 100`. If response ends with `"\n...[truncated]"`, halves `limit` (`(limit / 2).coerceAtLeast(1)`) and retries until untruncated (throws if `limit == 1` still truncates).
  - Playback link endpoints: `/v1/api/{torrents|usenet|webdl}/requestdl` with `torrent_id`/`usenet_id`/`web_id` + `file_id` + `token`.
- **Premiumize** (`PremiumizeCloudLibraryProviderApi.kt:11-57`):
  - `GET /api/item/listall` -> groups nested paths by top-level folder (`folder:<topLevel>`) or root file (`file:<id>`). Uses inline `link` when present; otherwise resolves `GET /api/item/details?id=<fileId>`.
- Playable extension set adds `3g2 3gp divx mpeg mpg mts ogm ogv` beyond the resolver selector set.

### 4.6 Background Preparation Rate Limits (`DirectDebridStreamPreparer.kt`)
- Pre-resolves top `instantPlaybackPreparationLimit` (`0..5`, default `0`, `DEBRID_PREPARE_INSTANT_PLAYBACK_DEFAULT_LIMIT = 2`) streams in order: (1) auto-play winner, (2) regex-matching streams, (3) remaining cached/direct-debrid candidates.
- **Local sliding-window rate limits** (`DirectDebridStreamPreparer.kt:162-165`):
  - `MAX_BACKGROUND_PREPARES_PER_MINUTE = 6`
  - `MAX_BACKGROUND_PREPARES_PER_HOUR = 30`
- User-initiated clicks and cache hits bypass the background budget.

---

## 5. P2P / Torrent Architecture (Desktop)

Sources:
- `composeApp/src/commonMain/kotlin/com/nuvio/app/features/p2p/` (`P2pStreaming.kt`, `P2pConsentDialog.kt`)
- `composeApp/src/desktopMain/kotlin/com/nuvio/app/features/p2p/` (`DesktopEngineConfig.kt`, `DesktopEngineLibrary.kt`, `P2pSettingsStorage.desktop.kt`, `P2pStreamingEngine.desktop.kt`)
- `composeApp/src/jvmSharedMain/kotlin/com/nuvio/app/features/p2p/DownloadStreams.kt`
- `composeApp/build.gradle.kts:1049, 1068, 1082, 1394`

### 5.1 Engine & Native Bundling
- **NOT libtorrent, NOT WebTorrent, NOT TorrServer.** NuvioDesktop uses Nuvio's proprietary/bundled native library **`nuvio_engine`** via JVM wrapper jar `composeApp/libs/nuvio-engine-jvm-0.1.9.jar` (`com.nuvio.engine.*`).
- Native binaries bundled per platform (`DesktopEngineLibrary.kt:8-64`, `composeApp/build.gradle.kts:1049-1086`):
  - macOS (arm64 / x86_64): `libnuvio_engine.dylib` (in app resources dir for signing)
  - Windows (x64 only): `nuvio_engine.dll` (in `desktopJar` at `native/windows/nuvio_engine.dll`)
  - Linux (x64 only): `libnuvio_engine.so` (in `desktopJar` at `native/linux/libnuvio_engine.so`)
- Resolution order: `compose.application.resources.dir/native/<os>/<lib>` -> dev path `src/desktopMain/native/<os>/engine/<lib>` -> extracted from JAR resource `/native/<os>/<lib>` into `DesktopCache` namespace `nuvio-engine/<os>`.
- Legacy cleanup: `removeLegacyTorrServerData()` (`P2pStreamingEngine.desktop.kt:425-430`) deletes `DesktopStorage.rootDir/torrserver` on engine init.

### 5.2 Configuration, Storage Modes & Settings
Store `"torrent_settings"` (profile-scoped, `P2pSettingsStorage.desktop.kt:6-29`):
- `p2p_enabled` (default `false`; consent dialog `P2pConsentDialog` required before enabling)
- `enable_upload` (default `true` -> `NuvioUploadMode.Unlimited` vs `Disabled`)
- `hide_torrent_stats` (default `false`)
- `torrent_profile` (`SOFT` | `BALANCED` (default) | `FAST` -> `NuvioTorrentProfile.{Soft,Balanced,Fast}`)
- `cache_size` (`MEMORY_ONLY` (0) | `NONE` (0) | `GB_2` (2 GiB, default) | `GB_5` (5 GiB) | `GB_10` (10 GiB))

`buildNuvioEngineConfig()` (`DesktopEngineConfig.kt:9-36`):
- `dataDirectory = DesktopStorage.rootDir/nuvio-engine/state`
- `cacheDirectory = DesktopStorage.cacheDir/nuvio-engine` (runs `migrateNestedPayloadDirectory` to flatten accidental `payload/payload/`)
- `storageMode = if (cacheSize == MEMORY_ONLY) Memory else Disk`
- `memoryStorageCapacityBytes`: `(totalPhysicalRam / 8).coerceIn(128 MiB, 2 GiB)` (`DesktopEngineConfig.kt:38-41`; common mobile formula caps at `512 MiB`).
- `streamInactivityTimeoutMilliseconds = 0`.
- Rebuilding engine on settings change closes previous instance unless `downloadStreamIds` is non-empty (`P2pStreamingEngine.desktop.kt:363`).

### 5.3 Magnet, InfoHash, Trackers & Stream Lifecycle
- `canonicalP2pInfoHash()` (`P2pStreaming.kt:173-180`): accepts **40-hex (BTv1 `btih`)** or **64-hex (BTv2 `btmh:1220...`)** only. (Note: `StreamItem.isValidInfoHash()` also accepts 32-char base32 for `torrent://` extraction, `StreamModels.kt:197-199`, so base32 hashes would need conversion before `buildP2pMagnetUri`.)
- `fileIdx`: extracted from `StreamItem.fileIdx` or `torrent://<infoHash>/<fileIdx>` path segment (`StreamModels.kt:188-195`).
- Appends `20` hardcoded `DEFAULT_TRACKERS` (`P2pStreamingEngine.desktop.kt:645-666`) + unique `tracker:` entries from `stream.sources`.
- `startStream(request)` (`P2pStreamingEngine.desktop.kt:175-272`):
  1. Serialized by `startMutex`; stops prior stream and bumps `streamGeneration`.
  2. `addMagnet(magnetUri)` (skipped if `canonicalHash` in `knownTorrentIds`).
  3. `prepareStream(torrentId, fileIndex, filenameHint)` -> returns `NuvioStream(id, url, fileIndex, fileSize)` serving a local HTTP URL from inside `nuvio_engine`.
  4. Polls `currentStreamStats(stream.id)` every `STATS_INTERVAL_MS = 250ms` (diagnostic log every `1000ms`), publishing `downloadSpeed`, `uploadSpeed`, `peers`, `seeds`, `bufferProgress`, `totalProgress`, `downloadedBytes`, `verifiedBytes`, `deliveredBytes`.
  5. Event stream observes `NuvioEventType.TorrentError` and `StreamStopped` (`requestId == 0L` = unexpected).
- Download mode (`DownloadStreams.kt:8-39`): uses `NuvioStreamMode.DOWNLOAD` with `P2pMetadataTimeoutMs = 60_000L`. Waits while active playback holds the same `infoHash`.
- **Seeding / Cleanup**:
  - Upload toggle controls `NuvioUploadMode.Unlimited` vs `Disabled`.
  - `stopStream()` detaches active stream and calls `activeEngine.stopStream(streamId)` asynchronously on `cleanupJob` (keeps engine alive).
  - `shutdown()` stops stream and calls `target.shutdown()` if `downloadStreamIds.isEmpty()`.
  - JVM shutdown hook calls `engine?.close()`.
  - `clearCache()` requires no active playback or downloads; calls `activeEngine.reclaimDiskCache(0L)`, waits `1100ms`, returns reclaimed/remaining/protected bytes.

---

## 6. Usenet / NZB Engine (Desktop)

Sources:
- `composeApp/src/desktopMain/kotlin/com/nuvio/app/features/usenet/` (`UsenetEngineHost.desktop.kt`, `UsenetPlatform.desktop.kt`, `UsenetStorage.desktop.kt`)
- `composeApp/src/jvmSharedMain/kotlin/com/nuvio/app/features/usenet/` (`NntpProviderTester.kt`, `NntpProviderTuner.kt`, `UsenetText.jvm.kt`)
- `composeApp/src/commonMain/kotlin/com/nuvio/app/features/usenet/` (`UsenetSidecar.kt`, `UsenetPlayback.kt`, `UsenetEngineUrls.kt`, `UsenetEngineSettings.kt`, `UsenetSources.kt`, `UsenetValidation.kt`, `UsenetRepository.kt`, `UsenetStreams.kt`, `UsenetUrls.kt`, `UsenetXml.kt`, `UsenetKeptLinks.kt`, `NewznabClient.kt`, `NewznabProtocol.kt`, `NewznabIndexerState.kt`, `BuiltInUsenetService.kt`, `BuiltInUsenetOrder.kt`, `UnplayableReleases.kt`, `UsenetFallback.kt`, `StreamRanking.kt`, `StreamRankingEngine.kt`, `ReleaseNameValues.kt`, `UsenetResultValues.kt`)
- `native/usenet/` (`README.md`, `engine-source.json`, `prebuilt/manifest.json`, `licenses/Usenet-engine-NOTICE.md`)
- `composeApp/build.gradle.kts:976-1097`

### 6.1 Native Engine Provenance, Build & Bundling
- **Engine repository**: `https://github.com/NuvioMedia/nuvio-usenet-engine` (GPL-3.0; Go engine adapted from **AltMount** commit `3fd79fad97772d193b6916e316753b9a267c6520`, extracted from `haaihond/NuvioTV` branch `full-nntp`). **No Go source lives in this repo.**
- **IMPORTANT — Two separate release pins**:
  - **Android** (`native/usenet/prebuilt/manifest.json`, `engine-source.json` commit `b1029921...`): release `usenet-native-cbd2eff07c6471de` (4 ABIs packaged as `libnuvio_usenet.so`, Go 1.27.2, NDK 29.0.14206865).
  - **Desktop** (`composeApp/build.gradle.kts:979-985`): release **`usenet-desktop-7aa1cabcf859a259`**, downloaded at build time and SHA-256 verified for:
    - `windows-x64` (`nuvio-usenet.exe`): `5e475c328efb57213430f89d19da590d105f40e0a8ad0f45dd4abb2c2c19a1f6`
    - `linux-x64` (`nuvio-usenet`): `e9afe46ed82743dda1976c0971f44d220573febda83e2fbd7dcf23740914e6c4`
    - `macos-arm64` (`nuvio-usenet`): `78634a5a019e4063f96be39cb789e1208cb11a40800460aa0cb7d01ab9f4dd90`
    - `macos-x64` (`nuvio-usenet`): `4a59200b0e5eccbba2ba269e12ac9270a892147b0f2a46ef5337da96cfe17d15`
- **Invocation model**: **Standalone child process** (NOT JNI/JNA/FFI on desktop; iOS Full links `libnuvio_usenet.a` statically).
  - Override path property: `-Dnuvio.usenet.engine=/path/to/binary`.
  - macOS ships executable in app resources dir (for codesign/notarization); Windows/Linux bundle inside `desktopJar` at `/native/<os>/nuvio-usenet[.exe]`, extract to `DesktopCache("nuvio-usenet/$directory")`, and `setExecutable(true, true)` on Linux (`UsenetEngineHost.desktop.kt:18-59`).
  - Only `x64` supported on Windows/Linux; both `arm64`/`x64` on macOS.
- **Go Engine Internals (per `native/usenet/licenses/Usenet-engine-NOTICE.md`)**:
  - `javi11/nntppool` v4.23.0 — vendored pipelined NNTP pool.
  - `javi11/nzbparser` v0.5.5 — streaming single-file NZB XML decoder preserving addon file indices.
  - `mnightingale/rapidyenc` + `animetosho/rapidyenc` — native SIMD yEnc decoding (Go CRC32 validates articles).
  - `javi11/rardecode` v2.2.4 — RAR4/RAR5 stored-data extent mapping & AES header/file decryption (no decompression).
  - `javi11/sevenzip` (fork of `bodgit/sevenzip`) — 7z directory parsing (incl. LZMA-compressed & AES-encrypted headers); payloads mapped & AES-decrypted lazily.
  - `dlclark/regexp2` v2.7.2 — bounded-time ECMAScript addon `fileMustInclude` selector matching.

### 6.2 Child Process Bootstrap & Loopback HTTP IPC Contract (`UsenetSidecar.kt`, `UsenetEngineHost.desktop.kt`)
1. **Launch**: `ProcessBuilder(binary.absolutePath).start()`. `stderr` is drained and discarded so no credentials reach logs.
2. **stdin bootstrap** (single JSON line; **stdin stays open** for the lifetime of the child — closing stdin signals the engine to exit cleanly on app shutdown/crash):
   ```json
   {
     "token": "<64-char random hex (2 UUIDs)>",
     "nzbCacheDir": "<DesktopStorage.cacheDir>/usenet-nzb",
     "memoryMiB": 96 | 144 | 224,
     "certificates": []
   }
   ```
   (`low-memory` -> `96`, `balanced` -> `144`, `throughput` -> `224`; empty `certificates` because Go uses OS trust store on desktop.)
3. **stdout readiness line** (15s timeout): `{"protocol": 1, "port": <1..65535>}`.
   - Base URL: `http://127.0.0.1:<port>`. Registered in `UsenetEngineUrls` (tracks last `8` ports).
4. **Control API** (all require `Authorization: Bearer <token>`, Ktor CIO client with 10s connect / 120s socket / 150s request timeout, no URL logging or disk cache):
   - **`POST /sessions`** — body:
     ```json
     {
       "keepSessionId": "<prevId or empty>",
       "cacheScope": "unscoped",
       "legacyCacheScope": "<profileId>",
       "nzbUrl": "...",
       "servers": ["nntps://user:pass@host:port/conns?priority=1"],
       "fileIdx": 0,
       "fileMustInclude": "...",
       "season": 1,
       "episode": 2,
       "headers": { "User-Agent": "..." },
       "config": {
         "profile": "balanced",
         "readAhead": 0,
         "maxConnections": 0,
         "fastMkvStartup": true,
         "fastNzbFetch": true,
         "cacheNzb": true,
         "allowPrivateNetwork": false,
         "holeFilling": false,
         "maxMissingArticles": 5,
         "maxConsecutiveMissing": 2
       }
     }
     ```
     Response `200`:
     ```json
     {
       "id": "<48-char lowercase hex>",
       "path": "/stream/<id>/<filename-or-BDMV/STREAM/clip>",
       "filename": "...",
       "size": 123456789,
       "subtitles": [{ "id": "0", "filename": "...", "lang": "eng" }],
       "startup": { "nzbCache": { "lookup": "hit|miss|disabled" }, "marksMs": { ... } }
     }
     ```
     - Player URL: `http://127.0.0.1:<port>/stream/<id>/<encodedPath>` (preserves `BDMV/STREAM/...` hierarchy).
     - Subtitle URL: `http://127.0.0.1:<port>/subtitle/<id>/<subId>/<encodedFilename>`.
     - Error response headers:
       - `X-Usenet-Failure`: `configuration` (`ENGINE` scope), `provider` (`PROVIDER` scope), `missing-article`, `hole-limit`, `invalid-article`, `provider-authentication`, `provider-quota`, `blank-content` (`SOURCE` scope).
       - `X-Usenet-Providers`: per-provider stats/article-miss report passed to `UsenetSourceStats`.
   - **`DELETE /sessions/<id>`** (2s timeout, up to 3 bounded retries at 1s/2s backoff if deferred): closes session and returns provider stats JSON.
   - **`GET /sessions/<id>/diagnostics`** (5s timeout): fetched after first frame, saved to `UsenetStartupReports`.
5. **Lifecycle & Idle Stop**:
   - Prewarm on source search -> `idleStop` after `120s` if `prewarmOnLaunch == false`.
   - Session release -> `idleStop` after `30s` (keeps Go runtime + trust roots warm across episodes).
   - App backgrounded -> cancels prefetch; stops engine if no active session.
   - Optional result prefetching (`prefetchResults`): opens top non-unavailable release and holds for `PREPARED_LIFETIME_MS = 120s`.

### 6.3 NNTP Provider Config, Tester & Tuner
- **Limits** (`UsenetValidation.kt:31-73`): max `64` providers, max `20` indexers, total enabled connections `<= 4096`, priority `1..5` (1 highest; equal priorities pool traffic, lower priorities act as fill servers).
- **URL format** (`UsenetSources.kt:38-47`): `nntp[s]://[user:pass@]host:port/connections?priority=1..5`. Username cannot contain `:`.
- **Engine tuning defaults** (`UsenetEngineSettings.kt:6-57`): `profile="balanced"`, `readAhead=0` (`0..512`), `maxConnections=0` (`0..4096`), `prewarmOnLaunch=false`, `fastMkvStartup=true`, `fastNzbFetch=true`, `prefetchResults=false`, `cacheNzb=true`, `allowPrivateNetwork=false`, `holeFilling=false`, `maxMissingArticles=5` (`1..50`), `maxConsecutiveMissing=2` (`1..min(10,maxMissing)`), independent `searchUserAgent` & `downloadUserAgent` (default `appUserAgent`), `fallbackEnabled=false`, `fallbackMaxAttempts=5` (`1..50`).
- **Raw NNTP Tester** (`NntpProviderTester.kt`): 10s deadline across all resolved A/AAAA addresses (min 2s/addr); enforces private-network IP policy (blocks loopback, site-local, link-local, multicast, CGNAT `100.64.0.0/10`, IPv6 ULA `fc00::/7` unless `allowPrivateNetwork`); TLS uses `endpointIdentificationAlgorithm = "HTTPS"`; sends `AUTHINFO USER`/`AUTHINFO PASS` and `QUIT`. Classifies: `SUCCESS`, `UNREACHABLE`, `TLS`, `AUTH`, `REFUSED` (400/502), `PRIVATE_NETWORK`, `INVALID`.
- **Tuner** (`NntpProviderTuner.kt`): measures provider connection limit, port, and optimal connection allowance using real test articles (doc warns 1–4 GB transfer).

### 6.4 Newznab Indexers, Parsing, Ranking & Fallback
- **Custom anti-XXE XML parser** (`UsenetXml.kt`): rejects `<!DOCTYPE` and `<!ENTITY` declarations (only predefined XML entities + numeric char refs).
- **HTTP client** (`NewznabClient.kt:28-33, 294-305`): Ktor CIO, 10s connect / 20s socket / 25s request timeout, `MAX_XML_BYTES = 4 MiB`, `Cache-Control: no-store`.
- **Capabilities cache**: `CAPS_TTL_MS = 7 days` (persisted in `nuvio_usenet_indexer_state` keyed by `sha256(endpoint + "\n" + apiKey)`).
- **Search strategy** (`NewznabClient.kt:79-145`, `NewznabProtocol.kt:112-155`):
  - Movies: `t=movie&cat=2000` (`imdbid` without `tt`, else `tmdbid`, else title `q` + `year`).
  - TV: `t=tvsearch&cat=5000` (`imdbid`, else `tvdbid`, else `tmdbid` + `season` + `ep`). Anime/non-IMDb IDs resolved via `MetaDetails` or `SimklIdResolver`.
  - Runs episode search + whole-season pack search in parallel; season pack responses cached in memory (`SEASON_TTL_MS = 2h`, `MAX_SEASONS = 50`).
  - Paging: page size `min(caps.limit, 100)`, detects duplicate XML SHA-256 pages or cycling URLs. Global default `indexerResultsLimit = 200` (max `1000`, `0` = unlimited pages).
  - **Rate-limit / Quota cooldowns** (`NewznabClient.kt:190-241, 296-305`): HTTP `429` -> `Retry-After` capped `15m` (default `60s`); Newznab `429/500/501` -> `30m`; `X-RateLimit-Daily-Remaining`/`x-api-remaining == 0` or `X-DNZBLimit-Daily-Remaining`/`x-grab-remaining == 0` -> `15m`. Newznab `100-102` -> auth error; `200-203` -> unsupported search.
  - **Indexer priority fallback**: parallel across all indexers by default; when `indexerFallback == true`, queries priority tiers sequentially stopping at first non-empty tier.
- **Unplayable / Played Tracking** (`UnplayableReleases.kt`):
  - Stored in `nuvio_usenet_unplayable_releases` (max `2000` entries), keyed by NZB URL hash AND title+MB hash (packs omit size) AND episode sibling template hash (`s:<sha256>`).
  - Failure kinds remembered `30 days`: `missing-article`, `hole-limit`, `invalid-article`, `blank-content` (`blank-content` ignores provider key).
  - `played` remembered `14 days` (re-write throttled `24h`). Sibling window: `|epDelta| * 8 days + 2 days`.
- **Ranking Engine** (`StreamRanking.kt`, `StreamRankingEngine.kt`):
  - Presets: `ORIGINAL`, `BALANCED` (30 GB movie / 5 GB ep), `BEST_QUALITY`, `SMALLER_FILES` (12 GB / 2 GB), `HD_SDR`, `CUSTOM`.
  - Uses TRaSH-Guides-inspired release group rules, quality tiers (max 24), up to 80 user rules (`BOOST`/`EXCLUDE`/`REQUIRE`, `minimumRemaining` soft-filter floor, `topPerBucket` diversity limit), and **RE2J** (`com.google.re2j:re2j:1.8`) linear-time regex validation (no lookaround/backrefs, max 256 chars, `UsenetText.jvm.kt:33-40`).
- **Fallback Session** (`UsenetFallback.kt`):
  - Finite snapshot of following Usenet releases only (never wraps, never retries failed key).
  - Budgets: `FIRST_ALLOWANCE_MS = 60s`, `NEXT_ALLOWANCE_MS = 30s`, total `BUDGET_MS = 120s` (with fallback off, single release gets full `120s`).
  - `ENGINE` failure aborts fallback immediately; `PROVIDER` failure skips releases sharing the same sorted provider set.

---

## 7. Media Servers (`features/servers`)

Sources:
- `composeApp/src/commonMain/kotlin/com/nuvio/app/features/servers/` (`ServerModels.kt`, `ServerProvider.kt`, `ServerRepository.kt`, `ServerCatalog.kt`, `ServerMatcher.kt`, `ServerPlayback.kt`, `ServerStreams.kt`, `ServerWatched.kt`, `ServerSync.kt`, `ServerResultValues.kt`)
- `jellyfin/JellyfinProvider.kt`, `emby/EmbyProvider.kt`, `mediabrowser/{MediaBrowserClient,MediaBrowserProvider}.kt`
- `plex/{PlexAccountClient,PlexClient,PlexProvider}.kt`
- `silo/{SiloClient,SiloPlayback,SiloProvider}.kt`
- `composeApp/src/desktopMain/kotlin/com/nuvio/app/features/servers/ServerStorage.desktop.kt`

### 7.1 Supported Server Types
**Only 4 providers are registered** (`ServerProvider.kt:126`): **Jellyfin**, **Emby**, **Plex**, **Silo**.  
There is **NO** WebDAV, SMB, DLNA, FTP, or local filesystem media server provider.

Item ID encoding: `srv1:<connectionId>:<escapedItemId>` (`:` -> `%3A`, `%` -> `%25`, `ServerModels.kt:71-97`).

| Feature | Jellyfin (`>= 10.9`) | Emby (`>= 4.7`) | Plex | Silo (API v2) |
| --- | --- | --- | --- | --- |
| **Auth header / API prefix** | `Authorization: MediaBrowser ...`, prefix `""` | `X-Emby-Authorization: MediaBrowser ...`, prefix `"/emby"` | `X-Plex-Token` + `X-Plex-*` | `Authorization: Bearer <access>` + `X-Profile-Id` + optional `X-Profile-Token` |
| **Auth flow** | `POST /Users/AuthenticateByName` | `POST /emby/Users/AuthenticateByName` (rejects Jellyfin `productName`) | plex.tv v2 PIN (`POST /api/v2/pins?strong=...`, poll, `app.plex.tv/auth#?`) + `/api/v2/resources` + Plex Home user switch w/ PIN | Device code (`/api/v2/auth/device/{capability,start,poll,cancel}`) OR password (`POST /api/v2/auth/login`) + profile & PIN (`/api/v2/profiles/{id}/verify-pin`) |
| **Token renewal** | None | None | None | Proactive at 50% access-token life (min 60s before expiry) via `POST /api/v2/auth/refresh` |
| **Sync token behavior** | Full token uploaded | Full token uploaded | Full server token uploaded | **Refresh token only** uploaded (`access=""`); uploads refreshed copy at most every `7 days` (`ACCOUNT_REFRESH_MS`) |
| **Libraries** | `GET /UserViews` | `GET /emby/Users/{uid}/Views` | `GET /library/sections` | `GET /api/v2/user/libraries` |
| **Paging** | `startIndex`/`limit` (50/page) | `startIndex`/`limit` | `X-Plex-Container-Start/Size` | Cursor + `seek` (`TRAVERSAL_TTL_MS = 2h`, max 32 traversals) |
| **Continue Watching** | `GET /UserItems/Resume` | `GET /emby/Users/{uid}/Items/Resume` | `/hubs/continueWatching/items` (fallback `/library/onDeck`, `viewOffset > 0`) | Home layout `continue_watching` section (excludes `next_up`) |
| **Title ID Lookup** | `searchTerm` (fallback `originalName`) | `anyProviderIdEquals=imdb.x,tmdb.y,tvdb.z` | `title` + `year` (`type`, `includeGuids=1`) | Direct `/api/v2/catalog/items/<contentId>` then `q=<name year>` |
| **Direct Play** | `/Videos/{id}/stream?static=true&api_key=...` | Same | `part.key` (probes `Range: bytes=0-0` to detect remote playback 403 block) | `original_http` delivery |
| **Transcode** | `POST /Items/{id}/PlaybackInfo` -> HLS `.ts` (`hevc,h264` + `aac,mp3,ac3`) | Same | `GET /video/:/transcode/universal/decision` -> `start.m3u8` (`X-Plex-Client-Profile-Extra`, `copyts=1`) | `POST /api/v2/playback/start` (protocol v3, legacy fallback on 422); replans non-seekable `server_remux` (up to `3` replans) |
| **Playback Reporting** | `POST /Sessions/Playing`, `/Progress`, `/Stopped` (ticks = `ms * 10_000`) | Same | `GET /:/timeline` (`playing|paused|stopped`, `time` ms) + `GET /video/:/transcode/universal/stop` | `POST /api/v2/playback/{sid}/progress` + `DELETE /api/v2/playback/{sid}` (sequenced, 3 stop retries; skips `START`) |
| **Mark Watched** | `POST`/`DELETE /UserPlayedItems/{id}` | `POST`/`DELETE /emby/Users/{uid}/PlayedItems/{id}` | `GET /:/scrobble` / `/:/unscrobble` | `POST`/`DELETE /api/v2/watched/{id}` |
| **Download URL** | `/Items/{mediaSourceId ?: itemId}/Download` | `/emby/Items/{itemId}/Download` | `part.key?download=1` | `/api/v2/direct-download?file_id=<fileId>` |

> **Desktop Note**: `PlexClient.kt:37` and `SiloClient.kt:40-47` report platform as `if (isIos) "iOS" else "Android"` (inherited mobile code; desktop currently identifies itself as `"Android"` to Plex/Silo, and `ServerPlayback.kt:150-153` sets `directPlayAll = isIos || androidPlaybackEngine == Libmpv` — so **on desktop**, unless `androidPlaybackEngine` happens to be `Libmpv`, `directPlayAll` evaluates `false` and sends ExoPlayer codec restrictions to Jellyfin/Emby/Plex/Silo!). Verify whether `PlayerSettingsRepository` defaults `androidPlaybackEngine` to `ExoPlayer` (`PlayerSettingsRepository.kt:60` — **YES, it defaults to `ExoPlayer`!**). Huge rebuild detail to fix cleanly on desktop.

### 7.2 Matching, Playback Reporting & Sync
- **`ServerMatcher`** (`ServerMatcher.kt`):
  - Parses IMDb/TMDB/TVDB/anime external IDs; converts IMDb <-> TMDB via `TmdbService` (`5s` timeout).
  - Runs `lookupTitle` (`6s` wait, cache `300` entries, `10m` TTL) first; falls back to full library `externalIdIndex` (`500`/page, `12s` wait, `10m` TTL).
  - Validates episode air-date drift `<= 2 days` (`MAX_AIR_DATE_DRIFT_DAYS = 2L`).
  - `verifiedTitleMatches` checks IMDB match or year diff `<= 1`.
- **`ServerPlayback`** (`ServerPlayback.kt`):
  - Tracks active sessions by URL. Control events (`START`, `PAUSE`, `RESUME`, `STOP`) use `Channel.UNLIMITED`; `PROGRESS` uses bounded buffer `8` with `DROP_OLDEST` and sequence guard against stale updates.
  - Emits `PROGRESS` every `10_000ms` or on seek `> 5_000ms`; report timeout `10_000ms`.
  - Reads newer server resume position before launching (`RESUME_TIMEOUT_MS = 2_000ms`).
  - If `DIRECT_PLAY` fails, `fallback()` restarts with `allowDirectPlay = false` to trigger server transcoding.
  - Supports mid-playback audio track switching and burn-in subtitle switching for non-DirectPlay sessions.
- **`ServerWatched`** (`ServerWatched.kt`): writes watched state in batches of `6`; reverts local state + resyncs on failure; mirrors watched state to connections with `useCatalogMetadata == true`.
- **Storage & Sync**: `DesktopStorage.store("server_credentials")` stores `profile.<id>.connections`, `profile.<id>.sync`, and `credential.<ref>` (`ServerStorage.desktop.kt:5-25`). `RefusedServerTypes` (`ServerSync.kt:59-109`) backs off any provider rejected by backend (`"Unsupported media server provider: <id>"`) for `24h` so other servers keep syncing.

---

## 8. Downloads Subsystem

Sources:
- `composeApp/src/commonMain/kotlin/com/nuvio/app/features/downloads/` (`DownloadsModels.kt`, `DownloadsRepository.kt`, `DownloadsPlatformDownloader.kt`, `DownloadSubtitles.kt`, `DownloadTorrentTransfer.kt`, `DownloadSpeeds.kt`)
- `composeApp/src/desktopMain/kotlin/com/nuvio/app/features/downloads/` (`DownloadsPlatformDownloader.desktop.kt`, `DownloadSubtitleStorage.desktop.kt`, `DownloadsStorage.desktop.kt`, `DownloadsClock.desktop.kt`, `DownloadsLiveStatusPlatform.desktop.kt`)
- Offline playback integration: `composeApp/src/commonMain/kotlin/com/nuvio/app/MainAppContent.kt:942, 1050-1070`, `StreamDestination.kt`, `PlaybackAvailability.kt:49-54`

### 8.1 Supported Formats & Engine (Desktop)
- **HTTP(S) engine**: `java.net.http.HttpClient` (`connectTimeout = 60s`, `followRedirects = NORMAL`, per-request `timeout = 60s`, `DownloadsPlatformDownloader.desktop.kt:23-26, 232-246`). **NOT** OkHttp.
- **NO HLS / DASH segment downloader**: `isSupportedDownloadUrl()` (`DownloadsRepository.kt:611-618`) explicitly **rejects** `.m3u8`, `.mpd`, `.torrent`, `magnet:` (unless P2P enabled), and any stream with `behaviorHints.clearKeys != null` (`DownloadsRepository.kt:153-155`).
- **Torrent / P2P downloads**: when `directUrl == null` and `p2pInfoHash != null` and `p2pEnabled`, builds `DownloadTorrentSource(infoHash, fileIdx, filename, trackers)` -> `transferFromTorrentStream()` (`DownloadTorrentTransfer.kt:19-73`) serializes downloads per canonical `infoHash` with a `Mutex`, opens `P2pStreamingEngine.openDownloadStream(request)` (`NuvioStreamMode.DOWNLOAD`), streams local HTTP URL into `transferToTempFile(...)`, and polls peer/seed/rate stats every `1_000ms` into `DownloadTorrentStatsStore`.
- **Media server downloads**: `ServerStreams.prepareDownload()` resolves original download URL (`/Download`, `?download=1`, `/api/v2/direct-download?file_id=...`) with auth headers and sidecar subtitles (`ServerStreams.kt:116-127`).

### 8.2 Queue, Pause, Resume & Retry
- **No global concurrency queue limit** on desktop — every `Downloading` item launches its own `CoroutineScope(SupervisorJob() + Dispatchers.IO)` (only identical torrent `infoHash`es serialize via `torrentLocks`).
- **Duplicate replacement**: enqueueing a title/episode matching an existing `logicalContentKey` (`"$parentMetaId|$season|$episode"` or `"$parentMetaId|movie"`) cancels and deletes the existing file & `.part` file (`DownloadsRepository.kt:163-173`).
- **App restart restoration**: `DownloadsPlatformDownloader.restoreItem` (`DownloadsPlatformDownloader.desktop.kt:32-37`) transitions any `Downloading` item to `Paused` on reload (does NOT auto-resume on desktop launch).
- **Pause / Cancel / Resume**:
  - `pauseDownload` cancels the `Job`; `invokeOnCompletion` sets status `Paused` when `CancellationException` fires (keeps `.part` file).
  - `resumeDownload` / `retryDownload` re-launches download resuming from `.part` byte length via HTTP `Range: bytes=<start>-`.
  - Handles HTTP `416` or mismatched `206 Content-Range` start by closing and restarting from byte `0` (`DownloadsPlatformDownloader.desktop.kt:155-161`). Validates `206` fresh range end and rejects truncated transfers (`downloadedBytes < totalBytes`).
- **Two-layer retry logic**:
  1. Inner transient `IOException` loop (`DownloadsPlatformDownloader.desktop.kt:54-97`): `MaxTransientRetries = 10` consecutive failures *without progress* (resets counter to `0` whenever `tempFile.partialLength() > bytesBeforeAttempt`); exponential backoff `2s, 4s, 8s, 16s, 30s...` (cap `30s`). Also retries HTTP `408`, `429`, `5xx`.
  2. Outer repository retry (`DownloadsRepository.kt:21, 377-382`): `MaxDownloadAttempts = 3` on `onFailure` while status is still `Downloading`.
- **Progress throttling**: emits progress at most once per `1s` (`ProgressIntervalNanos`); UI computes EMA download speed (`0.7 * old + 0.3 * new`, `DownloadSpeeds.kt:27`).

### 8.3 Subtitle Bundling & Desktop Parity Gaps
- `DownloadSubtitles` (`DownloadSubtitles.kt:20-108`) downloads `sourceSubtitles` + addon subtitle requests in batches of `4` (`15s` timeout each), validates non-empty parsed cues via `PlayerSubtitleCueParser.parse()`, writes `<index>.<ext>` + `manifest.json` (`{ complete, tracks: [{ sourceUrl, fileName, language, name }] }`) inside `<videoPath>.subtitles/` (`DownloadSubtitleStorage.desktop.kt:7`).
- **CRITICAL DESKTOP PARITY GAPS** (confirmed via full-source grep):
  1. **`DownloadSubtitles.prepare()` is NEVER called on Desktop!** Both Android (`AndroidDownloadScheduler.kt:154`) and iOS (`DownloadsPlatformDownloader.ios.kt:123`) call it after completion, but `DownloadsPlatformDownloader.desktop.kt` never invokes it — even though `DownloadSubtitleStorage.desktop.kt` exists and offline playback calls `DownloadSubtitles.localSubtitles(...)`.
  2. **Orphaned subtitle cleanup**: `DownloadsPlatformDownloader.desktop.kt` `removeFile()` deletes only the video file, never `DownloadSubtitleStorage(localVideoUri).remove()` (unlike `AndroidDownloadScheduler.kt:127`).

### 8.4 Storage Layout & Offline Playback Integration
- Metadata store: `DesktopStorage.store("nuvio_downloads")`, profile-scoped key `"downloads"` containing JSON `StoredDownloadsPayload { items: List<DownloadItem> }`.
- File directory: `DesktopStorage.rootDir/downloads/` (`DownloadsPlatformDownloader.desktop.kt:29-30`), opened in OS file manager via `Desktop.open` / `open` / `explorer` / `xdg-open`.
- File naming (`DownloadsRepository.kt:565-597`):
  - `<sanitizedTitle [S01E02 epTitle] (max 92 chars)>_<base36EpochMs>_<base36Ordinal>.<ext>` (fallback `.mp4`).
  - Temp file during transfer: `<fileName>.part`.
  - Subtitle sidecar folder: `<filePath>.subtitles/` (with `manifest.json` and `0.srt`, `1.ass`, ...).
- Offline playback integration:
  - `PlaybackAvailability.canPlay()` (`PlaybackAvailability.kt:43-54`) returns `true` when `DownloadsRepository.findPlayableDownload(...)` finds a completed local file.
  - `MainAppContent.kt:1050-1070`: when `!manualSelection`, checks `DownloadsRepository.findPlayableDownload(parentMetaId, season, episode, videoId)` *before* opening stream picker; launches `PlayerLaunch` directly with `sourceUrl = file:///...`, empty headers, and `externalSubtitles = DownloadSubtitles.localSubtitles(localSourceUrl)`.
  - `ExternalPlayerLaunchCoordinator.kt:52` and `PlayerNextEpisodeAutoPlay.kt:99` also integrate local downloads and local subtitles.
  - `mpvPlaybackSource()` (`PlaybackSource.kt:7-22`) converts `file:` URIs to native filesystem paths before handing them to libmpv.

---

## 9. Cross-Cutting Rebuild Checklist (Notable Gaps / Bugs Found in Reference)

Items in NuvioDesktop 0.1.45-beta to either fix deliberately or match intentionally:
1. **`AddonPlatform.desktop.kt:134-143`**: `httpRequestRaw` omits `bodyBytes`, corrupting binary `fetch().arrayBuffer()` responses in QuickJS plugins on desktop.
2. **`PluginRuntime.desktop.kt:9`**: `configurePluginRuntime()` sets zero QuickJS memory/stack/interrupt limits; `WasmBridge.kt` is an empty stub; `TMDB_API_KEY` is exposed to every plugin; `cheerio` polyfill has broken `parent()`, descendant-matching `children()`, and no-op `filter(selector)`.
3. **`ServerPlayback.kt:150-153` + `PlexClient.kt:37` + `SiloClient.kt:40-47`**: desktop misidentifies as `"Android"` to Plex/Silo and inherits `androidPlaybackEngine == ExoPlayer` default, disabling `directPlayAll` even though desktop always uses libmpv.
4. **`DownloadsPlatformDownloader.desktop.kt`**: never invokes `DownloadSubtitles.prepare()` on download completion and never deletes `.subtitles/` directory on remove/cancel.
5. **`StreamParser.kt` / `AddonManifestParser.kt`**: `countryWhitelist` is not implemented; no cross-addon stream deduplication exists.
6. **Desktop P2P & Usenet binaries**: `nuvio_engine` (`nuvio-engine-jvm-0.1.9.jar`) and `nuvio-usenet` (`usenet-desktop-7aa1cabcf859a259`, distinct from Android `native/usenet/prebuilt/manifest.json`) are external native artifacts — rebuild must either reuse those exact ABI binaries/protocols or reimplement compatible engines.
7. **Media servers**: WebDAV, SMB, and local filesystem libraries do **not** exist in 0.1.45-beta (only Jellyfin, Emby, Plex, Silo).
8. **HTTP proxy**: no local HTTP header-injection proxy exists for `proxyHeaders` on desktop; headers pass straight to libmpv `http-header-fields`.
