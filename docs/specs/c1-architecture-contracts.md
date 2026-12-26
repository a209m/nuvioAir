# C1 — NuvioAir System Architecture, Monorepo Layout, IPC/Data Contracts, Native Video Compositing & Visual Design System Parity Specification

> **Target:** 1:1 from-scratch rebuild of `NuvioDesktop 0.1.45-beta` (`VERSION_CODE=45`, `com.nuvio.media.desktop`)  
> **Primary Stack (Stack A):** Rust Core + Tauri v2 (WebView2 / WKWebView / WebKitGTK 4.1) + SolidJS + Native `libmpv` + `nuvio_engine` C ABI FFI + optional on-demand `nuvio-usenet` Go sidecar  
> **Pivot Path (Stack C):** Rust Core (`CXX-Qt` 0.10+) + Qt 6.8/6.9+ QML (`QRhi`) + `QQuickRhiItem` `libmpv` — **95% Rust core reused unchanged**  
> **Grounded Sources:** [a1-shell-design.md](./a1-shell-design.md), [a2-player-media.md](./a2-player-media.md), [a3-discovery-catalog.md](./a3-discovery-catalog.md), [a4-sources-streaming.md](./a4-sources-streaming.md), [a5-accounts-sync-tracking.md](./a5-accounts-sync-tracking.md), [a6-settings-packaging.md](./a6-settings-packaging.md), [b1-tech-stack-eval.md](./b1-tech-stack-eval.md), [b2-native-optimization-triage.md](./b2-native-optimization-triage.md)  
> **Design Discipline:** Ponytail minimalism (fewest crates, fewest deps, native CSS/platform primitives over JS libs, zero speculative abstractions) without compromising 1:1 parity or security.

---

## Reconciliation Notes (`b1` vs `b2` Findings)

Direct binary inspection in `b2` superseded one assumption in `b1`:

| Topic | `b1` Assumption | `b2` Verified Fact | Architectural Decision in `C1` |
| :--- | :--- | :--- | :--- |
| **P2P Engine (`nuvio_engine`)** | Treated as opaque binary; proposed `librqbit` | Wraps **`libtorrent/2.0.12.0`** + **`OpenSSL 3.5.7`** behind **26 clean C ABI exports** (`nuvio_engine_*`); zero JVM required | **v1 uses `nuvio_engine` C ABI FFI** directly (split macOS fat dylib via `lipo -thin`), isolated inside `crates/nuvio-p2p` behind a minimal `P2pEngine` module boundary. Swap to `librqbit` **only** if `nuvio_engine` wrapper redistribution license (`b2` P0-12) cannot be cleared. |
| **FFmpeg / `libmpv` License** | GPLv2+/GPLv3 note | `OpenSSL 3.5.7` (Apache-2.0) + root `LICENSE` (GPL-3.0) + `nuvio-usenet` (GPL-3.0) require **GPLv3** compatibility | Build custom trimmed `libmpv` / FFmpeg with **`--enable-gpl --enable-version3`** (never GPLv2-only). |
| **Icon `.icns` Integrity** | Missing Gold assets | **All 6** existing colorway `.icns` have corrupt little-endian lengths inside big-endian Apple ICNS headers; Gold `.png`/`.icns` missing; `282,158 B` cross-root dup PNGs | Regenerate all 7 colorways from one vector master in CI with strict big-endian header validation. |

---

## 1. Workspace & Crate Architecture

### 1.1 Ponytail Consolidation: 18 Candidate Crates → 11 Core Crates + 1 App Shell

Splitting every feature into its own crate creates circular DTO shims, duplicate error/HTTP glue, and slow linker overhead with zero benefit. Only crates earning a **hard boundary** (C-FFI/unsafe quarantine, heavy C build/optional Cargo feature, license isolation, or reusable UI-agnostic orchestration root) remain separate:

| Candidate Name(s) | Final Crate | Why Merged / Why Boundary Earned |
| :--- | :--- | :--- |
| `nuvio-domain`, `nuvio-storage`, `nuvio-network` | **`crates/nuvio-core`** | Merged: every crate needs domain DTOs, SQLite WAL, `keyring`, `reqwest`, dual DNS, rate-limiter, and `DesktopCache` pruning. Splitting produces 3 tiny leaf crates + trait boilerplate. |
| `nuvio-sync`, `nuvio-trackers`, `nuvio-party` | **`crates/nuvio-cloud`** | Merged: all share Supabase Auth/PostgREST/Storage/Realtime WS, `SyncClientIdentity`, profile-switch/auth lifecycle, Trakt/Simkl/MDBList OAuth+scrobbling, and completion thresholds (`90%`/`80%`/`5s`). |
| `nuvio-metadata`, `nuvio-addons` | **`crates/nuvio-catalog`** | Merged: Home, Catalog, Discover, Search, Details, Person, EntityBrowse, Library, Collections, Calendar, Shuffle, TMDB, MDBList ratings, SeriesGraph, and Stremio addon protocol share one dependency graph with zero unsafe code. |
| `nuvio-streams`, `nuvio-servers`, `nuvio-downloads` | **`crates/nuvio-streams`** | Merged: `ServerItemRef`/`ServerStreams`/`ServerPlayback` and `Downloads` directly consume `StreamItem`, `StreamSearchSessions`, Debrid/Cloud resolvers, and HTTP Range transfer logic. |
| `nuvio-plugins` | **`crates/nuvio-plugins`** | **Separate:** compiles `quickjs-ng` C sources (`rquickjs`), enforces isolated memory/stack/interrupt/SSRF sandbox, optional feature `plugins`. |
| `nuvio-p2p` | **`crates/nuvio-p2p`** | **Separate:** unsafe C ABI FFI to `nuvio_engine` (`libtorrent 2.0.12` + `OpenSSL 3.5.7`), distinct license verification boundary (`P0-12`), optional feature `p2p` (+ clean `librqbit` fallback swap point). |
| `nuvio-usenet` | **`crates/nuvio-usenet`** | **Separate:** isolated GPL-3.0 `nuvio-usenet` Go sidecar process manager + anti-XXE Newznab XML client + linear-time RE2 ranking engine, optional feature `usenet`. |
| `nuvio-mpv` | **`crates/nuvio-mpv`** | **Separate:** unsafe `libmpv` C FFI + OS surface hosting (Win32 HWND/D3D11, macOS `CAMetalLayer`, Linux Wayland/XComposite) + headless `sw`/`bgr0` trailer surface + external player IPC/telnet monitors. |
| `nuvio-autosync` | **`crates/nuvio-autosync`** | **Separate:** pure-Rust EBML/MP4 Range indexer + banded DP + retimer + Silero VAD v5 + `rustfft`; optional feature `autosync-asr` gates `sherpa-onnx` FFI. |
| `nuvio-os` | **`crates/nuvio-os`** | **Separate:** quarantines non-video OS crates (`windows-sys`/`objc2`/D-Bus MPRIS2/SMTC/NowPlaying, keep-awake, tray, Discord IPC, `gilrs`, `rodio` WAV SFX, single-instance, Ed25519 updater, Sentry, `AppIcon` updater, artwork dominant palette extractor). |
| *(orchestration root)* | **`crates/nuvio-app`** | **Separate (critical for Stack C pivot):** owns `AppFacade`, unified `UiHost` & `VideoSurfaceHost` traits, exact 9-step `switch_profile()` reset order, `tokio::sync::broadcast<AppEvent>`, compiled 32-locale i18n table, and deep-link router. Both Tauri v2 and future CXX-Qt wrap `nuvio-app` identically. |
| `apps/desktop-tauri` | **`apps/desktop-tauri`** | Thin Tauri v2 host (~500–800 LoC Rust glue) + SolidJS UI (`apps/desktop-tauri/ui/`). Zero business logic. |
| *(future pivot only)* | `apps/desktop-qt6` | **Not scaffolded now (YAGNI).** Added only if Phase 0 Linux Wayland+NVIDIA spike fails; consumes `crates/nuvio-app` unchanged via `CXX-Qt`. |

### 1.2 Monorepo Layout & Dependency DAG

```text
NuvioAir/
├── Cargo.toml                     # Workspace root (resolver = "2", edition = "2024", lto = "thin"/"fat" release)
├── Cargo.lock
├── crates/
│   ├── nuvio-core/                # domain, models, ids, errors, sqlite (WAL), keyring, legacy_import,
│   │                              # http (dual DNS, rate-limit, fallback rewrite), cache_dir (SHA-256 pruned),
│   │                              # logging/redaction, i18n (build.rs compiles 31 canonical XML locales -> phf/bincode)
│   ├── nuvio-cloud/               # supabase (auth, postgrest, storage, realtime WS + Phoenix heartbeat replay),
│   │                              # device_link, server_discovery (/.well-known/nuvio), profiles, pin_cache,
│   │                              # membership, sync_engine (Settings v4, Credentials, Library, Progress, Watched,
│   │                              # Collections, HomeCatalog, Calendar, MediaServers), trackers (trakt, simkl, mdblist),
│   │                              # watch_party (NTP clock, drift loop, buffering coordinator, chat)
│   ├── nuvio-catalog/             # addons (Stremio manifest/resources/tracking events), tmdb (LRU+TTL+429),
│   │                              # mdblist_ratings (50ms/200-ID batch), series_graph, home, catalog, discover,
│   │                              # search, details, person, entity_browse, library, collections, calendar, shuffle,
│   │                              # skip_segments (IntroDB, AniSkip, Anime-Skip, SimklIdResolver, chapter regex)
│   ├── nuvio-plugins/             # rquickjs (quickjs-ng, heap/stack/interrupt/SSRF sandbox, bytecode cache),
│   │                              # cheerio (scraper DOM fixed), crypto (ring/rustcrypto), fetch_bridge (raw bytes)
│   ├── nuvio-p2p/                 # nuvio_engine 26-symbol C ABI FFI (libloading/linked), magnet/btih/btmh/base32,
│   │                              # memory/disk cache caps, 250ms stats poller
│   ├── nuvio-usenet/              # nuvio-usenet Go sidecar host (stdin JSON pipe tether + loopback Bearer v1),
│   │                              # newznab (anti-XXE XML, caps TTL, cooldowns), ranking (RE2 linear regex),
│   │                              # nntp_tester/tuner, unplayable_releases, fallback_controller
│   ├── nuvio-streams/             # stream_sessions (12 LRU/15m), parsers (Debrid decimal GB + Release binary GiB),
│   │                              # template_engine, regex_badges, autoplay/binge/link_cache,
│   │                              # debrid (torbox, premiumize, hidden realdebrid + cloud_library),
│   │                              # servers (jellyfin, emby, plex, silo + matcher + playback reporter),
│   │                              # downloads (HTTP Range + P2P + server + .subtitles/ bundler + cleanup),
│   │                              # trailer_resolver (InnerTube visionOS/android/ios + mn Range CDN race)
│   ├── nuvio-mpv/                 # libmpv C FFI (LoadLibraryExW Win / rpath Mac / sys Lin, setlocale "C"),
│   │                              # unified options/ClearKey/EDL/UA fallback/ASS styling,
│   │                              # surface/{windows.rs, macos.rs, linux.rs} (incl. PiP & Tier-2 XComposite),
│   │                              # trailer_surface (sw/bgr0 capped 1280x720/1920x1080),
│   │                              # external_player (discovery + mpv/IINA pipe/socket + VLC telnet monitors)
│   ├── nuvio-autosync/            # container_index (EBML/Matroska + MP4 moov over Range), delay_preflight,
│   │                              # dp_retime (BAND_RADIUS=28), text_retimer (SRT/VTT/ASS + chardetng + Ktuvit fix),
│   │                              # audiosync (headless mpv ao=pcm, Silero VAD v5 pure-Rust, rustfft,
│   │                              # optional sherpa-onnx Zipformer ASR + SubtitleBridge)
│   ├── nuvio-os/                  # window_chrome (DWM/AppKit/WM, -1px Win fullscreen, multi-monitor bounds),
│   │                              # tray, media_controls (SMTC / NowPlaying+MPRemote / MPRIS2 complete),
│   │                              # keep_awake (ES_* / caffeinate / D-Bus+systemd-inhibit),
│   │                              # discord_ipc (8-byte LE pipe/unix), input_gamepad (gilrs + foreground gate),
│   │                              # sfx (rodio 3 WAVs @ -15dB + PCM synth fallback), single_instance,
│   │                              # updater (GitHub Releases + Ed25519 + SHA256SUMS + atomic AppImage mv),
│   │                              # sentry (crash-only, sanitized), app_icon (7 valid colorways), palette (dominant RGB)
│   └── nuvio-app/                 # AppFacade, UiHost trait, VideoSurfaceHost trait, AppEvent broadcast,
│                                  # profile-switch coordinator, deep-link dispatcher, asset cache protocol resolver
├── apps/
│   └── desktop-tauri/
│       ├── Cargo.toml             # Binary crate: tauri v2 + thin command/event/protocol bindings
│       ├── tauri.conf.json        # Bundle ID com.nuvio.media.desktop, CSP, custom schemes, updater pubkey
│       ├── capabilities/default.json
│       ├── src/                   # main.rs, commands/*.rs, protocols.rs, tauri_ui_host.rs, linux_boot.rs
│       └── ui/                    # SolidJS + TypeScript + Vite + Vanilla CSS Modules
│           ├── package.json
│           ├── index.html
│           ├── src/
│           │   ├── styles/        # tokens.css, themes.css, typography.css, glass.css, motion.css, focus.css
│           │   ├── core/          # ipc.ts (typed wrappers), events.ts, i18n.ts, focus.ts, router.ts, icons.tsx
│           │   ├── components/    # Shell (Sidebar/TopBar/JellyNav), PosterCard, HoverPreview, Dialog, Sheet,
│           │   │                  # Toast, FloatingPrompt, PosterZoomOverlay, SplashLottie, ControllerHints
│           │   ├── routes/        # All 26 AppRoute views (lazy-imported chunks)
│           │   └── player-ui/     # Ported controls.{html,css,js}, party.{css,js}, loading-indicator.js (bug-fixed)
│           └── public/fonts/      # jetbrains_sans_{400,600,700}.woff2
├── assets/                        # Single source of truth (no duplicates!)
│   ├── icons/                     # 1 SVG master -> generated 7x {.png, .ico, big-endian .icns}
│   ├── splash/                    # 1 parameterized splash.json (1536x1536 60fps 1.2s)
│   ├── ratings/                   # 13 rating SVGs (replaces 65 Android DPI PNGs)
│   ├── logos/                     # 1 wordmark SVG + partner SVGs (mdblist/simkl/trakt/plex/emby/silo) + WebP
│   ├── sfx/                       # navigate.wav, select.wav, back.wav (17.9 KB mono 44.1kHz PCM)
│   ├── models/                    # silero_vad_v5_16k.bin (487 KB, or inside optional audiosync pack)
│   └── locales/                   # 31 canonical XML sets (values-iw & values-in dropped; ta merged)
└── scripts/                       # build-libmpv-{win,mac,linux}.sh, gen-icons.py, size-budget-check.py
```

**Strict Acyclic Dependency Graph:**
```text
L0:  nuvio-core
L1:  nuvio-plugins   nuvio-p2p   nuvio-usenet   nuvio-mpv   nuvio-autosync   nuvio-os   (all -> nuvio-core only)
L2:  nuvio-cloud (-> nuvio-core)     nuvio-catalog (-> nuvio-core)
L3:  nuvio-streams (-> nuvio-core, nuvio-catalog, nuvio-plugins?, nuvio-p2p?, nuvio-usenet?)
L4:  nuvio-app (-> all L0–L3 crates)
L5:  apps/desktop-tauri (-> nuvio-app)   [future Stack C: apps/desktop-qt6 (-> nuvio-app)]
```

### 1.3 Stack A ↔ Stack C Pivot Boundary (`crates/nuvio-app/src/host.rs`)

Zero Tauri types (`tauri::*`), WebView types, or Qt types may appear inside `crates/*`. Only two tiny traits isolate the UI shell (~5% of total codebase):

```rust
/// Implemented by TauriUiHost (Stack A) or QtUiHost (Stack C).
pub trait UiHost: Send + Sync + 'static {
    fn emit_event(&self, event: AppEvent);
    fn push_telemetry(&self, frame: PlayerTelemetry); // 4 Hz idle/track, 15 Hz active seek/time
    fn push_trailer_frame(&self, frame: TrailerFrame); // raw BGRA slice, Stack A sw fallback only
    fn request_window_action(&self, action: WindowAction); // Fullscreen, Pip, Tray, Focus, Icon
    fn open_file_dialog(&self, spec: FileDialogSpec) -> BoxFuture<'static, Option<PathBuf>>;
    fn open_external_url(&self, url: String) -> Result<(), AppError>;
    fn clipboard_write(&self, text: String) -> Result<(), AppError>;
    fn locale_changed(&self, tag: String, is_rtl: bool);
}

/// Platform video surface handle passed to nuvio-mpv.
/// Stack A uses NativeHandle (Win HWND / Mac NSView / Linux XID or wl_surface);
/// Stack C uses QQuickRhiItem texture handle (D3D11Texture2D / MTLTexture / VkImage).
pub enum VideoSurfaceTarget {
    Win32Hwnd(isize),
    MacOsView(usize),      // NSView* hosting CAMetalLayer
    LinuxWayland { display: usize, surface: usize },
    LinuxX11Window(u64),   // XID (Tier-2 XComposite or X11 fallback)
    ExternalTexture { backend: GpuBackend, handle: usize }, // Stack C QQuickRhiItem seam
}
```

### 1.4 Minimal Justified Rust Crate List (`Cargo.toml`)

Every crate below maps directly to an audited requirement — no redundant HTTP clients, no full-feature-kitchen-sink crates, no unused async frameworks:

| Crate | Workspace Feature / Scope | Justification |
| :--- | :--- | :--- |
| `tokio` (`rt-multi-thread`, `net`, `time`, `sync`, `process`, `io-util`, `fs`) | Core | Single async runtime across HTTP, WS, timers, Go sidecar pipes, IPC |
| `serde`, `serde_json` | Core | Wire-exact DTOs for 50+ Supabase RPCs, Stremio, Trackers, Settings v4 |
| `thiserror` | Core | Typed `AppError` across FFI/IPC boundaries without heap-stringly errors |
| `tracing`, `tracing-subscriber` | Core | Structured diagnostics w/ credential/ClearKey redaction layer |
| `rusqlite` (`bundled`) | `nuvio-core` | Single WAL database replacing 60+ plaintext `.properties` files |
| `keyring` | `nuvio-core` | OS credential vault: DPAPI/CredMan, macOS Keychain, Linux SecretService (`P0-01`/`P0-02`) |
| `aes-gcm`, `argon2`, `rand`, `sha2`, `hex`, `base64`, `uuid` | `nuvio-core` / `plugins` | Keyring fallback cipher, PIN salted SHA-256, CSPRNG tokens/nonces, SHA-256 cache pruning & updater verify, Base64url chat/ClearKey |
| `reqwest` (`rustls-tls`, `http2`, `stream`, `json`, `multipart`) | `nuvio-core` | Single HTTP client (replaces Ktor + OkHttp + `java.net.http`!) |
| `hickory-resolver` | `nuvio-core` | Custom DNS sorter: IPv4-first (general) + IPv6-aligned (Win dual-stack YouTube) |
| `tokio-tungstenite` (`rustls-tls-webpki-roots`) | `nuvio-cloud` | Supabase Realtime WS + Phoenix heartbeat replay |
| `url`, `percent-encoding` | `nuvio-core` | Strict RFC-3986 addon/extra encoding, `/.well-known/nuvio` validation, SSRF IP checks |
| `chrono` *(no serde/clock bloat)* | `nuvio-core` / `catalog` | Calendar ISO/zoned/naive timezone math (`EpisodeReleaseDateParser`), `Retry-After` HTTP-date |
| `lru` | `nuvio-core` / `catalog` | Bounded LRU caches fixing TMDB leaks (`P0-09`), `fallbackUaHosts` (64), `StreamSearchSessions` (12), `backdropCache` (256) |
| `image` *(minimal: `png`, `jpeg`, `webp`, `gif`)* | `nuvio-core` / `os` | Card/hero resize (`640`/`2048`), 112×112 avatar data URI, `kmpalette` dominant color extraction |
| `quick-xml` | `nuvio-usenet` | Streaming Newznab parser with explicit `<!DOCTYPE`/`<!ENTITY` rejection (`P0-13`) |
| `regex`, `fancy-regex` | `nuvio-usenet` / `streams` | Linear-time NFA (RE2 parity, max 256 chars) + `fancy-regex` *solely* for `StreamAutoPlaySelector` negative-lookahead quirk |
| `rquickjs` (`bindgen`, `futures`) | `nuvio-plugins` | `quickjs-ng` engine with real memory/stack/interrupt limits (`P0-05`) |
| `scraper` | `nuvio-plugins` | CSS-selector HTML DOM fixing ref `cheerio` `parent`/`children`/`filter` bugs (`P1-18`) |
| `hmac`, `pbkdf2`, `md-5`, `sha1`, `cbc`, `ecb`, `rsa`, `p256` | `nuvio-plugins` | Exact `CryptoJS` (incl. OpenSSL `Salted__` MD5) & WebCrypto `crypto.subtle` parity |
| `libloading` | `nuvio-mpv` / `p2p` | Windows `LoadLibraryExW` (`libmpv-2.dll`, `nuvio_engine.dll`) & optional `sherpa-onnx` lazy load |
| `rustfft` | `nuvio-autosync` | Masked Pearson cross-correlation for AudioSync speech envelopes |
| `chardetng` | `nuvio-autosync` | Legacy subtitle encoding detection (Win-1250..1256, KOI8, CJK, etc.) + Ktuvit fixer |
| `ed25519-dalek` | `nuvio-os` | Detached Ed25519 release signature verification (`P0-03`) |
| `souvlaki` | `nuvio-os` | Windows SMTC + macOS `MPNowPlayingInfoCenter`/`MPRemoteCommandCenter` + Linux MPRIS2 (fork/patch only if seek/position missing on Linux) |
| `zbus` *(Linux only)* | `nuvio-os` | Full MPRIS2 completion (`P1-06`) + `org.freedesktop.ScreenSaver` + `org.gnome.SessionManager` idle inhibit |
| `keepawake` *(or thin Win/Mac/Lin ~100 LoC)* | `nuvio-os` | `SetThreadExecutionState` / `caffeinate -d -i -w` / dual D-Bus + `systemd-inhibit` |
| `gilrs` | `nuvio-os` | Multi-pad hotplug gamepad polling (XInput / IOKit / evdev) |
| `rodio` *(minimal: `wav`)* | `nuvio-os` | Plays 3 bundled mono 44.1kHz WAVs at `-15 dB` + procedural PCM fallback |
| `sentry` *(minimal: `panic`, `reqwest`, `rustls`)* | `nuvio-os` | Crash-only (`traces_sample_rate: 0.0`), zero PII, event sanitizer |
| `windows-sys` *(Win only)* | `nuvio-mpv` / `os` | DWM chrome, `-1px` borderless fullscreen, PiP subclass (`WM_NCHITTEST`/`WM_SIZING`), `GetForegroundWindow`, named pipe, registry |
| `objc2`, `objc2-app-kit`, `objc2-quartz-core`, `objc2-metal`, `objc2-web-kit` *(Mac only)* | `nuvio-mpv` / `os` | `CAMetalLayer`, `CAEDRMetadata`, `WKWebView` transparency, traffic-light insets, titlebar dblclick, PiP |
| `gtk`, `gdk`, `webkit2gtk`, `x11` *(Linux only, optional `linux-xcomposite`)* | `nuvio-mpv` | Tier-1 Wayland/X11 guard + Tier-2 XComposite `webkit_web_view_get_snapshot` → `overlay-add` |
| `tauri`, `tauri-plugin-single-instance`, `tauri-plugin-deep-link` | `apps/desktop-tauri` | Shell, single-instance lock + URI forwarding (`P1-04`), custom asset protocols (`tauri-plugin-tray` built into Tauri v2 `tray-icon` feature!) |

*Deliberately excluded (Ponytail):* `axum`/`hyper` server unless loopback trailer proxy is triggered (if triggered, raw `tokio::net::TcpListener` 80-line HTTP/1.1 Range forwarder suffices!), `diesel`/`sqlx` (overkill vs `rusqlite`), `supabase-rs` (incomplete; thin 200-LoC wrapper over `reqwest` guarantees 100% wire parity), Discord SDK (pure stdlib 120-LoC pipe/socket!), `tauri-plugin-window-state` (custom validator required for `MinUsableSize = 200` + center-in-monitor check), `tauri-plugin-updater` (custom GitHub Releases + `SHA256SUMS.txt` + `ed25519-dalek` handles AppImage/DEB/RPM/Flatpak/MSI/DMG identically with exact ref UX).

### 1.5 Minimal Frontend Package List (`apps/desktop-tauri/ui/package.json`)

| Package | Kind | Size (gz) | Justification |
| :--- | :--- | ---: | :--- |
| `solid-js` | `dependencies` | ~7 KB | Fine-grained signals map 1:1 to 4Hz/15Hz telemetry & spring animations with zero VDOM churn |
| `@tauri-apps/api` | `dependencies` | ~4 KB | Typed `invoke`, `Channel`, `listen` bindings |
| `@tanstack/solid-virtual` | `dependencies` | ~4 KB | Virtualized stream rows (`116px` est., `720px` overscan), catalogs, & large libraries |
| `lottie-web` *(light SVG/canvas build)* | `dependencies` | ~45 KB | Plays single parameterized `1536×1536` 60fps `1.2s` splash JSON with exact fidelity |
| `vite`, `vite-plugin-solid`, `typescript` | `devDependencies` | 0 KB runtime | Build & typecheck only |

**Zero Tailwind, zero UI component kit, zero icon-pack mega-bundle, zero state-management library, zero router library, zero i18n runtime library:**
- **Vanilla CSS + CSS Modules** (`.module.css` built into Vite) implements all 13 palettes, `haze` blur tokens, `CardDepthEffect`, Perlin masks, RTL logical properties (`margin-inline-start`), and springs with zero utility-compiler abstraction or runtime bloat.
- **Icons:** Inline tree-shaken SVG sprite (`src/core/icons.tsx` — only the ~85 icons actually used + 8 custom player SVGs + 13 rating SVGs, replacing full `materialIconsExtended`!).
- **State:** Built-in SolidJS `createStore` / `createSignal` (`solid-js/store`).
- **Router:** ~100-LoC SolidJS stack router supporting `launchSingleTop`, `popUpTo`, `preferredTabName`, retained 4 tabs (`display: none` + inert/aria-hidden, unmount on `profileId` change), and `Escape`/mouse-Back LIFO modal stack.
- **i18n:** ~40-LoC synchronous dictionary lookup + CLDR plural rule function over the lazy-loaded JSON/binary locale from Rust (`nuvio-core`).

---

## 2. Unified Rendering, `libmpv` Surface & Transparent UI Architecture

### 2.1 Single-WebView Layered Window Model (Core Design)

- **Stack A eliminates JVM + Skiko + the duplicate player WebView process:** One Tauri main window hosts **one** WebView layered over **one** native `libmpv` surface.
  - Non-player routes: `html, body { background: var(--color-bg); }` (`#0D0D0D` or `#000000` AMOLED). `libmpv` surface is unmapped/destroyed.
  - Player route: `html, body { background: transparent; }` exposes GPU-composited `libmpv` directly beneath the ported `player-ui/` overlay.
- **No WebView warmup required** on Windows or macOS (main WebView is already live!).

### 2.2 Per-OS Window, Graphics, Compositing & OS Integration Matrix

| Layer | Windows (x64 / arm64) | macOS (arm64 / x64, min 12.0) | Linux (x64 / arm64, Wayland + X11) |
| :--- | :--- | :--- | :--- |
| **`libmpv` Video Output** | Child Win32 `HWND` (`WS_CHILD \| WS_VISIBLE \| WS_CLIPSIBLINGS`), `wid`, **`vo=gpu-next,gpu,`**, **`gpu-api=d3d11`**, **`hwdec=d3d11va`** (if RTX) / `auto` / `no`. Dynamic `vf` on `MPV_EVENT_VIDEO_RECONFIG`: VSR `d3d11vpp=scale=2:scaling-mode=nvidia`; True HDR `d3d11vpp=format=x2bgr10:nvidia-true-hdr,format=x2bgr10:transfer=pq:primaries=bt.2020` **only when** `video-params/gamma` ∉ `{pq, hlg}`. Non-UMA GPU: `deband=yes,scale=spline36,cscale=spline36`; UMA (`D3D11 UnifiedMemoryArchitecture`): `profile=fast`. | **`vo=gpu-next` + MoltenVK/Metal (`CAMetalLayer`)** — **replaces ref's deprecated `CAOpenGLLayer`!** (`gpu-api=vulkan`, `gpu-context=macvk` / `libplacebo` Metal interop, `hwdec=videotoolbox` / `auto`, `kCAContentsFormatRGBA16Float`, `CAEDRMetadata.HDR10Metadata...`, `kCGColorSpaceITUR_2100_PQ` / `DisplayP3_PQ`, peak nits via `CoreDisplay` → `IOMobileFramebuffer` → `edrMax*100` clamped `100..10000`). **Driver-bug fallback:** if `gpu-next`/MoltenVK init fails, retry `vo=gpu,gpu-context=cocoa` (and env override `NUVIO_MPV_MAC_FALLBACK=gl`). | **Runtime probe BEFORE `gtk_init()` / Tauri init:** inspect `WAYLAND_DISPLAY`, `XDG_SESSION_TYPE`, `NUVIO_LINUX_TIER`, DRM PCI vendor `0x10de` (`/sys/class/drm/*/device/vendor`) & `/proc/driver/nvidia/version`.<br>**Tier 1 (Default when Wayland/X11 transparent compositing healthy):** `libmpv` `wl_subsurface` (`vo=gpu-next,gpu,`, `gpu-context=waylandvk,wayland,x11egl,x11vk`, `hwdec=auto` → fallback `nvdec-copy`/`vaapi-copy`).<br>**Tier 2 (Auto-fallback on broken NVIDIA/XWayland or user toggle):** `wid` on X11 XID (`vo=gpu`, `x11egl`→`x11vk` + `nvdec-copy`) + XComposite overlay. |
| **Transparent UI Overlay** | **WebView2** child `HWND` above video with `ICoreWebView2Controller2::put_DefaultBackgroundColor({0,0,0,0})`, context menus & status bar disabled, `VK_F11` trapped in `AcceleratorKeyPressed`. DWM composites alpha natively over DX11 video with zero CPU copy. | **`WKWebView`** (`drawsBackground = NO`, `NSWindowAbove` `CAMetalLayer`). Core Animation composites natively over Metal HDR/EDR video. Custom `hitTest:`/`mouseDown:` delegates top `y <= 28dp && x >= 80dp` to `performWindowDragWithEvent:`. | **Tier 1:** Transparent `WebKitGTK 4.1` (`gtk_widget_set_visual(rgba)`, `webkit_web_view_set_background_color({0,0,0,0})`). Env guards (`overwrite=0`): `__NV_DISABLE_EXPLICIT_SYNC=1` on NVIDIA+Wayland; `WEBKIT_DISABLE_DMABUF_RENDERER=1` *only* on detected crash/env fallback. **Never** set `WEBKIT_DISABLE_COMPOSITING_MODE=1` in Tier 1 (kills alpha!).<br>**Tier 2 (Player route only):** Detached `gtk_main` forced X11 (`gdk_set_allowed_backends("x11")`), `WEBKIT_DISABLE_COMPOSITING_MODE=1` allowed, `gdk_x11_window_set_frame_sync_enabled(FALSE)`, `XCompositeRedirectWindow(Manual)`, 33ms `compositeTick` gated by active UI state, `webkit_web_view_get_snapshot(VISIBLE, TRANSPARENT_BACKGROUND)` → `memcmp` skip (90-tick backoff w/ `overlayDirty`) → double-retained Cairo BGRA → `mpv overlay-add` w/ `MPV_EVENT_COMMAND_REPLY` sequence barrier + 30-tick watchdog + X error handler save/restore. |
| **Audio Quirks** | Default WASAPI, `volume-max=200`. | **`ao=avfoundation,coreaudio,`** — when `current-ao=="avfoundation"`, split volume (`ao-volume = min(100, p)`, softvol `volume = max(100, p)`) via async set; flush buffered audio on `|Δspeed| >= 0.25` via `seek 0 relative+exact`. | Default PipeWire/Pulse/ALSA (`$NUVIO_MPV_AUDIO_DEVICE` override), `volume-max=200`. |
| **Window Chrome & Fullscreen** | Native titlebar styled dark via DWM (`caption/border=#0D0D0D`, `text=#F5F7F8`). Borderless fullscreen strips `WS_CAPTION\|WS_THICKFRAME`, disables redraw, **nudges height `-1px` then back** (recomputes insets from maximized!), reapplies DWM colors. Multi-monitor `maximizedBounds` fix (subtract `MonitorInfo.rcWork` per monitor). | `NSAppearanceNameDarkAqua`, `fullWindowContent`, `transparentTitleBar`, `windowTitleVisible=false`, `28dp` top inset (`0` fullscreen), native `NSVisualEffectView` under optional frosted chrome, macOS menu bar (`Cmd+W` Close, `Cmd+M` Minimize), titlebar double-click honoring `AppleActionOnDoubleClick`. Fullscreen via native `toggleFullScreen:` (avoids restore-to-maximized race). | Native WM titlebar; `StartupWMClass=com.nuvio.media.desktop`. Standard Wayland/X11 fullscreen (`F11`). Enforces main window `minimumSize = 800×520` (all OSes). Persists geometry only when floating/non-minimized/non-fullscreen; `MinUsableSize = 200px` + center-inside-connected-monitor check. |
| **PiP Window (`>= 320×180`, default `480px` wide, `24px` BR inset)** | Borderless topmost native tool window; reparents `libmpv` child `HWND`. Subclass handles `WM_NCCALCSIZE=0`, 8px `WM_NCHITTEST` resize edges, aspect-locked `WM_SIZING`, DWM `DWMWCP_ROUND`, `RGB(65,65,65)` border. | Clean **AppKit `NSPanel`** (`NSFloatingWindowLevel`, `contentAspectRatio`, `fullSizeContentView`), reparents `CAMetalLayer` view via `dispatch_async(main_queue)` (**zero `AWTRunLoopMode` hacks!**). Local `NSEvent` monitor projects diagonal drag onto aspect diagonal clamped to `visibleFrame`. | **X11:** Borderless topmost floating window (`_NET_WM_STATE_ABOVE`) reparenting `libmpv` XID w/ aspect hints (`WM_NORMAL_HINTS`).<br>**Wayland:** Compositors prohibit client-side global positioning/always-on-top; expose **in-window docked mini-player** corner mode OR `xdg_toplevel` resizable aspect-hinted PiP window when compositor supports it, gated via capability flag `supportsOsPip` (no silent empty label bug). |
| **OS Media Controls** | **WinRT `SystemMediaTransportControls` (SMTC)** — fixes ref missing Windows media keys! Play/pause/stop/seek ±10s + title/subtitle/artwork. | **`MPNowPlayingInfoCenter`** (throttled: state / dur `>0.5s` / speed `>0.01` / title / drift `>3s`) + **`MPRemoteCommandCenter`** (`next`/`prev` → ±10s seek) + `NSSystemDefined` fallback when inactive. | **Complete D-Bus MPRIS2** (`org.mpris.MediaPlayer2.nuvio`): fixes all ref stubs (`P1-06`) — live `Position`, `Volume`, `Rate`, `CanSeek=true`, `CanGoNext`/`CanGoPrevious=true` (±10s), `CanRaise=true`, `CanQuit=true`, `Seek`, `SetPosition`, `Raise`, `Quit`, `OpenUri`. |
| **Keep-Awake** | Dedicated thread `SetThreadExecutionState(ES_CONTINUOUS \| ES_DISPLAY_REQUIRED \| ES_SYSTEM_REQUIRED)`. | `/usr/bin/caffeinate -d -i -w <pid>`. | Dual D-Bus (`org.freedesktop.ScreenSaver` + `org.gnome.SessionManager` flags `4\|8`) **AND** `systemd-inhibit --what=idle:sleep --mode=block cat` (stdin EOF auto-cleanup). |
| **System Tray** | `tauri` `tray-icon` (`Open`, separator, `Quit`), opt-in `close_to_tray` (default `false`), valid multi-size `.ico` (fixes Gold tray-disable bug!). | Optional tray (default `false`, template icon) + Dock reopen. | Optional SNI/AppIndicator tray (default `false`, graceful no-op if compositor lacks tray). |
| **Single-Instance & Deep Links** | Named pipe via `tauri-plugin-single-instance`; installer registers **`HKCU\Software\Classes\{nuvio,stremio}`** (`P1-04`). | LaunchServices `CFBundleURLTypes` (`nuvio`, `stremio`) + single-instance forwarding. | `nuvio.desktop` `x-scheme-handler/nuvio;x-scheme-handler/stremio;` + Unix socket single-instance forwarding. |
| **Mouse / Input Fixes** | Single-finger touch-to-wheel drag (`nuvio-os` / WebView2 native touch) + Chromium-curve middle-click autoscroll (`dead_zone=15`, `0.04*\|d\|^2.2`). | Native trackpad smooth scroll & gestures. | **X11 mouse button normalization:** thumb Back button `6` → Back; X11 horizontal wheel buttons `4`/`5` → horizontal wheel (`±1`, never Back/Forward!); thumb buttons `8`/`9` inside player → seek `-10s`/`+10s`. Middle-click autoscroll enabled. |

> **Linux Graphics Tier-2 Trigger Details:** Auto-select Tier 2 if: (a) `NUVIO_LINUX_TIER=2`, (b) Tier 1 transparent init reports GTK/EGL/Wayland `Error 71` / context failure (persisted `tier2_auto_reason` in SQLite until user resets or driver version changes), or (c) user toggles *Settings → Advanced → Compatibility Overlay Mode*. Note: Tier 2 can run either **under XWayland** (`GDK_BACKEND=x11`) or native X11; **only the player overlay** uses XComposite — the rest of the app stays a normal opaque WebKitGTK window.

### 2.3 Unified `libmpv` Configuration & Parity Fixes (All 3 OSes Identical)

Applied identically inside `crates/nuvio-mpv/src/options.rs` (eliminating all 7 Linux bridge gaps from `b2` `P1-11`):

- **Locale guard:** `setlocale(LC_NUMERIC, "C")` **immediately before every `mpv_create()`**.
- **Core options:** `config=no`, `osc=no`, `osd-level=0`, `input-default-bindings=no`, `input-vo-keyboard=no`, `input-cursor=no`, `cursor-autohide=no`, `keep-open=yes`, `idle=yes`, `stop-playback-on-init-failure=no`, `force-window=immediate`, `force-seekable=yes`, `dither-depth=auto`, `tone-mapping=bt.2390`, `target-colorspace-hint=yes`, `target-colorspace-hint-mode=source`, `target-colorspace-hint-strict=no`, `hdr-compute-peak=no`, `hwdec-codecs=all`, `gpu-hwdec-interop=auto`, `demuxer-max-bytes=150MiB`, `demuxer-max-back-bytes=50MiB`, `demuxer-seekable-cache=yes`, `gpu-shader-cache-dir=<cacheDir>/mpv-shaders`, `audio-channels=auto`, `volume-max=200`.
- **Fixed `stream-lavf-o` (`P1-12`):** `reconnect=1,reconnect_on_network_error=1,reconnect_on_http_error=408,429,500,502,503,504,reconnect_delay_max=15` (replaces `%23%408` bug!).
- **Seek / Speed / Subtitles unified:** `seekTo` = **`absolute+exact`** (fixes Linux keyframe seek), `seekBy` = `relative+exact`, `speed` clamped `0.25..4.0`, `clearExternalSubtitles` loops and removes **all** `external==yes` subtitle tracks, `adjustVolume` normalized `0..100%` everywhere, codec names beautified identically via shared Rust `codec_display_name()`.
- **Separate audio:** `edl://!no_clip;%<byteLen>%<videoPath>;!new_stream;!no_clip;%<byteLen>%<audioPath>` (`file:` URIs normalized to native paths).
- **ClearKey DRM (secret, never logged):** `demuxer-lavf-o` → `cenc_decryption_keys=%n%<keys>,decryption_keys=%n%<keys>,seg_format_options=%n%<escaped>[,cenc_decryption_key=<k>,decryption_key=<k>]` (single-key appended only when 1 pair).
- **UA Fallback (`DesktopPlaybackUserAgent`):** Default Chrome 133 UA if absent; single retry with `NuvioPlayer/1.0` on HTTP `403` or `428`; remembers host in 64-entry non-loopback LRU.
- **Error parity (`P1-13`):** Both `mpvEndFileError` and `mpvEndFileAudioError` feed the inline player error state machine.
- **Closed desktop control gaps (`P1-14`):** Wire `audio-delay` (`±50ms` steps, per-device memory), `af=volume=<dB>` (amplification), `af=dynaudnorm` (night mode `light/medium/strong`), `secondary-sid` (dual subs), `deinterlace`, `screenshot`, `frame-step`/`frame-back-step`, and lightweight dropped-frame/stats overlay alongside the existing 4-section Stream Info modal.
- **`player-ui/` port fixes (`P0-10`):** Port existing `controls.{html,css,js}`, `party.{css,js}`, `loading-indicator.js` directly into `ui/src/player-ui/`, **deleting** the duplicate `nuvioNativeViewportChanged`/`nuvioNativeResizeEnded` overwrites at `controls.js:3924-3936`, replacing `window.webkit`/`window.chrome.webview` `send()` with typed `ipc.player.action(...)` calls, and replacing 165-field string pushes with diffed SolidJS signal updates (keeping CSS/DOM visuals 100% identical).
- **Custom trimmed `libmpv` CI build:** GPLv3 (`--enable-gpl --enable-version3`), OS TLS (`schannel` / `securetransport`), zero X11/GnuTLS/JXL/Lua/mujs/libbluray/librubberband on Win/Mac, CoreText/DirectWrite `libass`, `libdav1d` + `libxml2` (DASH MPD) + `crypto` protocol (ClearKey). Targets: Win `~24–32 MiB` raw (`~9–12 MiB` MSI), Mac `~14–22 MiB`/arch raw (`~5–9 MiB` DMG), Linux DEB/RPM `0 MiB` (system `libmpv2`).

### 2.4 Hybrid Inline Hero & `420dp` Hover Trailer Strategy

Trigger timing matches ref verbatim:
- **Home Hero:** `HERO_TRAILER_START_DELAY_MS = 800ms` after settled, paused on scroll `>35%`, drags, or inactive screen; pre-resolves next item; `30 min` source cache; `480ms` alpha fade.
- **Hover Preview (`420dp` card):** `HoverTrailerExtractionDebounceMillis = 1000ms` while hovering anchor (card opens after user's `hoverPreviewOpenDelayMillis`, default `2000ms`, `500..5000ms` step `500ms`); immediate cancel on scroll/mouse-out; `480ms` fade.
- **Max 1 active preview instance** across the whole app (Hero pauses if Hover Preview opens).

```mermaid
flowchart TD
    A["InnerTube Extractor (visionOS -> android -> ios, 10m cache)\nWin dual-stack: IPv6-aligned DNS + mn Range CDN race (64KB head/tail)"] --> B{"Single muxed MP4/H.264/VP9/AV1\nOR HLS supported by WebView?"}
    B -- "Yes & no custom headers needed\n(or CORS-allowed)" --> C["Tier A: HTML5 <video muted playsinline>\nZero extra libmpv, GPU-composited under CSS masks/radius"]
    B -- "Yes, custom headers / CORS block only" --> D["Loopback 127.0.0.1:0 80-LoC HTTP Range forwarder\n-> feeds HTML5 <video> with Bearer session token"]
    B -- "No: split adaptive video+audio (visionOS),\nunsupported codec (e.g. WKWebView VP9/AV1),\nor GStreamer missing codec" --> E["Tier B: Embedded headless libmpv\n(vo=libmpv, sw/bgr0, hwdec=auto-copy, audio-files-append,\ncapped 1280x720 hover / 1920x1080 hero, 64MiB cache, 15s timeout)"]
    E --> F["ipc::Response raw BGRA frame pull / binary Channel\n-> 2D <canvas> ImageData (zero base64!)"]
    E --> G["Stack C pivot: QQuickRhiItem GPU texture (zero CPU copy)"]
```

*Letterbox detection parity:* Sample `64×120` frames every `400ms` over first `20%` duration; luma `<= 40`, `<3%` bright pixels, bar `3..20%` + `1%` pad, `4` stable samples (`±1.5%`) → CSS `transform: scale(1 / (1 - 2 * bar))`.

---

## 3. IPC Command, Event & Binary Channel Contract (Rust Core ↔ SolidJS UI)

All IPC definitions derive `serde::{Serialize, Deserialize}` in `crates/nuvio-app/src/ipc/`. Tauri v2 exposes thin `#[tauri::command]` wrappers forwarding 1:1 to `AppFacade`; TypeScript mirrors are generated once via a tiny `cargo test` export or maintained alongside `ui/src/core/ipc.ts` (avoid adding `specta` unless schema drift occurs — Ponytail!).

### 3.1 Grouped Command Namespaces

| Namespace | Key Commands (1:1 Parity Scope) | Transport / Notes |
| :--- | :--- | :--- |
| **`app.*`** | `get_bootstrap_state`, `get_feature_policy`, `get_locale_bundle(code)`, `set_locale(code)`, `set_window_mode(fullscreen\|maximized\|normal)`, `minimize_window`, `close_or_hide_to_tray`, `open_external_url(url)`, `copy_clipboard(text)`, `get_deep_links_pending`, `consume_resume_prompt`, `export_debug_logs`, `set_app_icon(key)`, `list_app_icons`, `check_updates`, `download_update`, `install_update`, `ignore_update(tag)` | Synchronous startup reads served from warm SQLite snapshot so Home renders in `<450ms`. |
| **`auth.*`** | `get_state`, `sign_in_email(email,pw)`, `sign_up_email(email,pw)`, `sign_in_offline_guest`, `sign_out`, `delete_account` *(if enabled)*, `device_link_start`, `device_link_poll`, `device_link_cancel`, `server_discover(url)`, `server_use_custom(cfg)`, `server_use_official` | Tokens stored **exclusively** in OS keyring; never returned to JS! Returns redacted `{userId, email, isAnonymous, serverCaps}`. |
| **`profile.*`** | `list`, `create(input)`, `update(input)`, `delete(index)`, `switch(index)`, `preload(index)`, `verify_pin(index,pin)`, `set_pin(index,pin,cur?)`, `clear_pin(index,cur?)`, `clear_pin_with_password(pw,index)`, `list_avatars`, `list_backgrounds`, `set_remember_last(bool)` | `switch(index)` executes exact 9-step reset order under `profile_switch_mutex` inside `nuvio-app` before emitting `profile:switched`. |
| **`settings.*`** | `get_all`, `patch(section, json_patch)`, `reset_section(section)`, `clear_cw_cache`, `set_renderer_tier(auto\|tier1\|tier2)`, `set_tray_enabled(bool)`, `set_discord_enabled(bool)`, `set_sentry_enabled(bool)`, `set_controller_enabled(bool)`, `set_controller_sound(bool)` | Typed sections: `theme`, `poster_card`, `card_depth`, `custom_poster`, `home_catalog`, `continue_watching`, `meta_screen`, `season_view`, `streams_badge`, `player`, `autosync`, `audiosync`, `p2p`, `usenet_perf`, `tmdb`, `mdblist`, `debrid`, `tracking`, `library_display`, `collection_mobile`. Secrets use dedicated `settings.set_secret(provider, value)` / `clear_secret(provider)` returning masked `hasKey: bool` + last-4 hint only! |
| **`catalog.*`** | `home_load(force)`, `home_complete_desktop_rows`, `hero_meta_load(ids[])`, `catalog_open(target)`, `catalog_load_more(launch_id)`, `discover_init`, `discover_query(type,catalog,genre,skip)`, `search_start(query)`, `search_cancel`, `search_history_get/remove/clear`, `details_load(type,id)`, `details_episode_ratings(tmdb_id,imdb_id?)`, `person_load(id)`, `entity_browse_load(kind,id,media_type)`, `extract_palette(url)` | `search_start` streams incremental addon/server hits via `catalog:search_section` event matching ref `Channel<IndexedSearchResult>`. |
| **`library.*`** | `get_state(view_mode)`, `add/remove/set_status(item,status?)`, `list_create/update/delete`, `toggle_watched(target,watched)`, `mark_previous_watched`, `mark_season_watched`, `toggle_rewatch`, `collections_list/save/delete/reorder/import_json/export_json`, `folder_detail_load(col_id,folder_id,source_idx,skip)`, `calendar_get(mode)`, `calendar_refresh`, `shuffle_pick(content_id,surface,include_watched)`, `shuffle_set(content_id,cfg)`, `cloud_library_list(provider,type,query)`, `cloud_library_resolve(item)` | Server IDs (`srv1:*`) filtered from Supabase/tracker pushes inside Rust. |
| **`sources.*`** | `addons_list/add/confirm_tracking/remove/move/set_enabled/refresh/refresh_all`, `plugins_list/add_repo/refresh/set_enabled/remove/test(id)/get_settings_layout(id)/save_settings(id,map)`, `streams_open(launch_req)`, `streams_cancel`, `streams_prepare_debrid(items)`, `streams_resolve_debrid(stream)`, `debrid_validate_key/device_start/device_poll/disconnect`, `usenet_status/install_sidecar/get_sources/save_sources/test_nntp/tune_nntp/get_diagnostics/get_stats/clear_unplayable`, `p2p_status/install_engine/clear_cache/set_consent`, `servers_list/sign_in_jellyfin_emby/plex_pin_start/silo_login/toggle/remove/select_libraries` | `streams_open` creates `StreamSearchSessions` slot (`12` LRU / `15m` TTL) and streams group results + deferred badge updates (`BATCH_SIZE=8`). Optional packs (`nuvio-usenet`, `audiosync-asr`) expose SHA-256 progress via `pack:progress`. |
| **`downloads.*`** | `list`, `enqueue(stream_req)`, `pause(id)`, `resume(id)`, `retry(id)`, `cancel(id)`, `remove(id)`, `open_folder`, `find_playable(meta_id,s?,e?,video_id?)` | Concurrent cap `default = 3`, resumes `.part` via `Range`, runs `DownloadSubtitles.prepare()` on finish, deletes `.subtitles/` on remove (`P1-08`). |
| **`player.*`** | `open(launch_req, surface_rect)`, `close`, `set_rect(rect)`, `action(PlayerAction)` *(all 67 `player-ui` actions typed as tagged enum!)*, `toggle_pip`, `set_pip_locked(bool)`, `drag_pip_start`, `resize_pip(edge)`, `set_audio_delay(ms)`, `set_audio_boost(db)`, `set_night_mode(mode)`, `set_deinterlace(bool)`, `set_secondary_subtitle(id?)`, `screenshot`, `frame_step(dir)`, `get_stream_info`, `autosync_install_asr`, `autosync_override(mode)`, `external_players_list`, `external_player_launch(player_id,req)`, `external_player_pick_custom` | `PlayerAction` enum carries exact typed payloads (e.g. `{ kind: "ScrubFinish", positionMs: 12000 }`, `{ kind: "PartyChatSend", text: "..." }` — **no Base64-in-type-string hack!**). |
| **`trailer.*`** | `resolve(youtube_url_or_key, is_hover)`, `open_embedded(req, rect)`, `set_muted(bool)`, `close`, `detect_letterbox` | Returns `{ mode: "html5_direct" \| "html5_proxy" \| "mpv_frames", url?, proxyToken?, aspectRatio }` so UI mounts `<video>` or `<canvas>` cleanly. |
| **`party.*`** | `get_state`, `is_available`, `create(media)`, `join(code)`, `preview(code)`, `link_profile`, `leave`, `end`, `set_host_only(bool)`, `set_sharing(bool)`, `remove_member(id)`, `switch_media`, `catch_up`, `chat_send(text)`, `chat_retry(client_key)`, `chat_load_history` | All Realtime WS framing, NTP 4-sample clock sync, 250ms loop, drift math, and auth-token share guard (`P0-11`) run strictly in Rust. |
| **`tracking.*`** | `trakt_device_start/poll/disconnect`, `simkl_pin_start/poll/disconnect`, `mdblist_oauth_start/poll/disconnect`, `get_status`, `force_sync(provider?)`, `set_rating(media,score?)`, `fetch_comments(media,page)`, `answer_rewatch_prompt(accepted)` | Tokens never cross IPC to JS. |

### 3.2 Push Event Streams & Telemetry Cadences

Tauri v2 **`Channel<T>`** streams are used for high-frequency data (zero global event-bus fan-out overhead); `app.emit` is used for low-frequency lifecycle broadcasts:

| Stream / Event Name | Mechanism | Cadence / Trigger | Payload Shape (Summary) |
| :--- | :--- | :--- | :--- |
| `player:telemetry` | `Channel<PlayerTelemetry>` | **4 Hz (`250 ms`)** steady playback / paused; **15 Hz (`66 ms`)** while actively scrubbing, holding speed, or during skip/opening fade | `{ posMs, durMs, bufferedMs, paused, loading, speed, volume, hdrActive, droppedFrames, audioTracks?, subTracks?, structuralDelta? }` (omits unchanged track lists!) |
| `player:state` | `Channel<PlayerUiPatch>` | Event-driven (diffed structural fields only) | Chapters, skip prompt, next episode, still watching, sources, episodes, subtitles, AutoSync status, parental warnings, submit intro, error (`mpvEndFileError` + `mpvEndFileAudioError`), toast |
| `trailer:frame` | Binary `Channel<Vec<u8>>` / `ipc::Response` | Up to 30 fps (capped) *only* when Tier B headless `libmpv` fallback active | Header `12B` LE `[seq:u32][w:u32][h:u32]` + raw `BGRA8` pixels (zero JSON/Base64!) |
| `download:progress` | `Channel<DownloadProgressEvent>` | Throttled **1 Hz (`1000 ms`)** per active item | `{ id, status, bytes, totalBytes?, emaBps, peers?, seeds?, error? }` |
| `p2p:stats` | `Channel<P2pStatsEvent>` | **4 Hz (`250 ms`)** while P2P stream active | `{ downloadBps, uploadBps, peers, seeds, bufferPct, totalPct, downloaded, verified, delivered }` |
| `party:state` | `Channel<PartyUiEvent>` | Immediate on WS event / **2 Hz (`500 ms`)** when status/waiting changes | `{ snapshot, synced, behind, waitingMembers, pill, notice?, chatDelta? }` |
| `sync:status` | `app.emit("sync:status")` | State transitions only (start/done/error) | `{ scope: "full"\|"activity"\|"tracker", profileId, source, refreshing, lastOk, network: "Online"\|"NoInternet"\|"ServersUnreachable" }` |
| `input:gamepad` | `Channel<GamepadEvent>` | Immediate on button/stick edge (`8 ms` poll in Rust) | `{ kind: "button"\|"axis"\|"connected"\|"disconnected", code, repeated, navActive, controllerActive, scrollY? }` |
| `catalog:search_section` | `Channel<SearchSectionEvent>` | Incremental per addon/server completion | `{ reqId, sectionIndex, section?, done }` |
| `streams:update` | `Channel<StreamsEvent>` | Incremental per group + badge batch (`8`) | `{ launchId, group?, badges?, done, autoPlayWinner? }` |
| `pack:progress` | `app.emit("pack:progress")` | Throttled **4 Hz** during optional download | `{ pack: "usenet"\|"audiosync-asr", phase: "download"\|"verify"\|"extract"\|"done"\|"error", bytes, totalBytes }` |
| `app:deeplink` / `app:auth` / `app:updater` / `app:profile` | `app.emit(...)` | Event-driven | Parsed `AppDeepLink`, `AuthState`, `UpdaterState`, `{ activeProfileIndex }` |

### 3.3 Custom Tauri Protocols (Zero Disk-Path Leaks, Zero Base64 Bloat)

| Protocol Scheme | Handler (`protocols.rs`) | Behavior & Caching |
| :--- | :--- | :--- |
| **`nuvio-img://localhost/<encoded-url>?w=<640\|2048>`** | Fetches via shared `reqwest` (HTTP/2 pool, IPv4-first DNS, `16 MiB` cap), disk-caches in `<cacheDir>/images/` (512 MB LRU cap), decodes/downscales via `image` crate (`640px` card prefetch / `2048px` hero, `128px` for palette), serves `image/webp`/`png`/`gif` with `Cache-Control: immutable`. | Replaces Coil 3 + OkHttp + Skia decoders (`256 MB` Coil heap → bounded `64–96 MB` OS WebView cache + disk cache). |
| **`nuvio-asset://localhost/<bucket>/<key>`** | Serves authenticated Supabase Storage downloads (`membership-profile-avatars`, `membership-profile-backgrounds`) from `<cacheDir>/member_assets/`, injecting user's keyring Bearer token server-side in Rust. | Never exposes Supabase Bearer tokens to JS or image URLs. |
| **`nuvio-sub://localhost/<session>/<file>`** | Serves staged active subtitle font (`.ttf`/`.otf`) for CSS preview & parsed local subtitle assets. Path-normalized strictly under `<cacheDir>/subtitle-font-active/` and `<dataDir>/downloads/`. | Blocks directory traversal (`..` / symlink escapes). |
| **`nuvio-palette://localhost/<encoded-url>`** | Computes/caches `112×112` dominant RGB swatch JSON (`{ rgb: "#RRGGBB" }`) from `nuvio-img` cache (`256`-entry LRU). | Replaces Kotlin `kmpalette` (`HeroArtwork`, `MetaDetailsScreen`, `StreamsTabletLayout`). |
| **`http://127.0.0.1:<port>/proxy/<token>`** *(on-demand only)* | Spawns **only** when Tier A `<video>` trailer requires custom headers/Range bypass. Ephemeral `256`-bit CSPRNG token in path, strict upstream allowlist (active trailer URL only — zero open proxy!). | Drops down to zero open listening ports whenever idle. |

---

## 4. Storage, Security & 100% Cloud Compatibility Architecture

### 4.1 Local SQLite Schema (`<dataDir>/nuvio.db`, `PRAGMA journal_mode=WAL; foreign_keys=ON;`)

Replaces 60+ scattered plaintext `.properties` files. **Zero secrets or OAuth tokens are ever stored in SQLite.**

| OS | `dataDir` | `cacheDir` |
| :--- | :--- | :--- |
| **Windows** | `%APPDATA%\NuvioAir` *(legacy import reads `%APPDATA%\Nuvio`)* | `%LOCALAPPDATA%\NuvioAir\Cache` |
| **macOS** | `~/Library/Application Support/NuvioAir` *(reads `.../Nuvio`)* | `~/Library/Caches/NuvioAir` |
| **Linux** | `$XDG_CONFIG_HOME/nuvio-air` *(reads `.../nuvio`)* | `$XDG_CACHE_HOME/nuvio-air` |

*(Versioned native payload dir inside `cacheDir/<namespace>/<sha256-24hex>/` keeps ref's exact `DesktopCache` sibling-pruning & path-traversal guard for `nuvio-usenet`, `audiosync-asr`, and `nuvio-engine`.)*

```sql
-- Schema v1 (tracked via PRAGMA user_version = 1)
CREATE TABLE kv_global (
    key         TEXT PRIMARY KEY,
    value_json  TEXT NOT NULL,
    updated_at  INTEGER NOT NULL
); -- holds: server_configuration, sync_client_identity, member_access_cache,
   --        window_state, app_icon, selected_app_language, desktop_tray, renderer_tier,
   --        discord_rpc, sentry, controller_input, controller_sound, updater,
   --        resume_prompt, player_runtime_volume, usenet_perf, legacy_import_v1,
   --        auth_flags (anonymous_user_id, had_account_session, signed_out_notice)

CREATE TABLE profiles (
    profile_index           INTEGER PRIMARY KEY CHECK(profile_index BETWEEN 1 AND 6),
    id                      TEXT NOT NULL,
    user_id                 TEXT,
    name                    TEXT NOT NULL,
    avatar_color_hex        TEXT NOT NULL,
    avatar_id               TEXT,
    avatar_url              TEXT,
    profile_background_id   TEXT,
    profile_background_url  TEXT,
    uses_primary_addons     INTEGER NOT NULL DEFAULT 0,
    uses_primary_plugins    INTEGER NOT NULL DEFAULT 0,
    pin_enabled             INTEGER NOT NULL DEFAULT 0,
    pin_locked_until        TEXT,
    pin_cache_salt          TEXT,
    pin_cache_digest        TEXT, -- SHA-256("profile:<idx>:<salt>:<pin>")
    pin_cache_profile_ts    TEXT,
    created_at              TEXT,
    updated_at              TEXT
);

CREATE TABLE profile_settings (
    profile_index  INTEGER NOT NULL REFERENCES profiles(profile_index) ON DELETE CASCADE,
    namespace      TEXT NOT NULL, -- theme, poster_card, card_depth, custom_poster, player,
                                  -- stream_badge, debrid, tmdb, mdblist, meta_screen,
                                  -- collection_mobile, continue_watching, trakt, trakt_comments,
                                  -- notifications, home_catalog, library_display, season_view,
                                  -- discover_selection, episode_shuffle, autosync, audiosync,
                                  -- torrent, player_tracks, usenet_sources_nonsecret
    payload_json   TEXT NOT NULL, -- NO API keys or passwords!
    updated_at     INTEGER NOT NULL,
    PRIMARY KEY (profile_index, namespace)
);

CREATE TABLE addons (
    profile_index  INTEGER NOT NULL REFERENCES profiles(profile_index) ON DELETE CASCADE,
    manifest_url   TEXT NOT NULL,
    name           TEXT,
    enabled        INTEGER NOT NULL DEFAULT 1,
    sort_order     INTEGER NOT NULL,
    manifest_json  TEXT,
    refreshed_at   INTEGER,
    PRIMARY KEY (profile_index, manifest_url)
);

CREATE TABLE plugins (
    profile_index  INTEGER NOT NULL REFERENCES profiles(profile_index) ON DELETE CASCADE,
    manifest_url   TEXT NOT NULL,
    name           TEXT,
    enabled        INTEGER NOT NULL DEFAULT 1,
    sort_order     INTEGER NOT NULL,
    repo_json      TEXT,
    refreshed_at   INTEGER,
    PRIMARY KEY (profile_index, manifest_url)
);

CREATE TABLE plugin_scrapers (
    profile_index  INTEGER NOT NULL REFERENCES profiles(profile_index) ON DELETE CASCADE,
    scraper_id     TEXT NOT NULL,
    manifest_url   TEXT NOT NULL,
    code_sha256    TEXT NOT NULL,
    code_js        TEXT NOT NULL,
    settings_json  TEXT NOT NULL DEFAULT '{}', -- non-secret scraper settings; secret keys live in keyring
    PRIMARY KEY (profile_index, scraper_id)
);

CREATE TABLE library_items (
    profile_index      INTEGER NOT NULL REFERENCES profiles(profile_index) ON DELETE CASCADE,
    content_id         TEXT NOT NULL,
    content_type       TEXT NOT NULL,
    name               TEXT NOT NULL,
    poster             TEXT,
    poster_shape       TEXT NOT NULL DEFAULT 'POSTER',
    background         TEXT,
    logo               TEXT,
    description        TEXT,
    release_info       TEXT,
    imdb_rating        REAL,
    genres_json        TEXT NOT NULL DEFAULT '[]',
    addon_base_url     TEXT,
    added_at           INTEGER NOT NULL,
    status             TEXT,
    status_updated_at  INTEGER,
    dirty              INTEGER NOT NULL DEFAULT 0, -- 1=upsert, -1=delete tombstone, 0=clean
    PRIMARY KEY (profile_index, content_id, content_type)
);

CREATE TABLE watch_progress (
    profile_index  INTEGER NOT NULL REFERENCES profiles(profile_index) ON DELETE CASCADE,
    progress_key   TEXT NOT NULL, -- opaque server key or "<content_id>_s<S>e<E>" / "<content_id>"
    content_id     TEXT NOT NULL,
    content_type   TEXT NOT NULL,
    video_id       TEXT,
    season         INTEGER,
    episode        INTEGER,
    position_ms    INTEGER NOT NULL, -- raw preserved (no 94%->100% rewrite!)
    duration_ms    INTEGER NOT NULL,
    last_watched   INTEGER NOT NULL,
    dirty          INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (profile_index, progress_key)
);

CREATE INDEX idx_wp_recent ON watch_progress(profile_index, last_watched DESC);

CREATE TABLE watched_items (
    profile_index  INTEGER NOT NULL REFERENCES profiles(profile_index) ON DELETE CASCADE,
    watch_key      TEXT NOT NULL, -- "<content_id>|<s|movie>|<e>"
    content_id     TEXT NOT NULL,
    content_type   TEXT NOT NULL,
    title          TEXT,
    season         INTEGER,
    episode        INTEGER,
    watched_at     INTEGER NOT NULL,
    provider       TEXT NOT NULL DEFAULT 'local', -- local | trakt | simkl | mdblist
    dirty          INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (profile_index, watch_key, provider)
);

CREATE TABLE sync_cursors (
    profile_index   INTEGER NOT NULL,
    entity          TEXT NOT NULL, -- library | watch_progress | watched | calendar | home_catalog
    cursor_event_id INTEGER NOT NULL DEFAULT 0,
    initialized     INTEGER NOT NULL DEFAULT 0,
    last_push_ms    INTEGER NOT NULL DEFAULT 0,
    last_pull_ms    INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (profile_index, entity)
);

CREATE TABLE collections (
    profile_index  INTEGER NOT NULL REFERENCES profiles(profile_index) ON DELETE CASCADE,
    raw_json       TEXT NOT NULL, -- preserves unknown JSON fields verbatim (CollectionJsonPreserver!)
    updated_at     INTEGER NOT NULL,
    PRIMARY KEY (profile_index)
);

CREATE TABLE calendar_series (
    profile_index  INTEGER NOT NULL REFERENCES profiles(profile_index) ON DELETE CASCADE,
    content_id     TEXT NOT NULL,
    payload_json   TEXT NOT NULL,
    fetched_at     INTEGER NOT NULL,
    retry_after    INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (profile_index, content_id)
);

CREATE TABLE media_servers (
    profile_index        INTEGER NOT NULL REFERENCES profiles(profile_index) ON DELETE CASCADE,
    connection_id        TEXT NOT NULL,
    provider_id          TEXT NOT NULL, -- jellyfin | emby | plex | silo
    name                 TEXT NOT NULL,
    address              TEXT NOT NULL,
    user_name            TEXT,
    enabled              INTEGER NOT NULL DEFAULT 1,
    use_catalog_metadata INTEGER NOT NULL DEFAULT 0,
    import_watch_state   INTEGER NOT NULL DEFAULT 0,
    libraries_json       TEXT NOT NULL DEFAULT '[]',
    credential_ref       TEXT NOT NULL, -- pointer into OS keyring only!
    PRIMARY KEY (profile_index, connection_id)
);

CREATE TABLE downloads (
    id                 TEXT PRIMARY KEY,
    profile_index      INTEGER NOT NULL REFERENCES profiles(profile_index) ON DELETE CASCADE,
    logical_key        TEXT NOT NULL,
    local_path         TEXT NOT NULL,
    status             TEXT NOT NULL, -- Downloading | Paused | Completed | Failed
    source_json        TEXT NOT NULL, -- sanitized (creds/keys referenced, not inline)
    downloaded_bytes   INTEGER NOT NULL DEFAULT 0,
    total_bytes        INTEGER,
    created_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL
);

CREATE TABLE local_caches (
    namespace    TEXT NOT NULL, -- binge_group, stream_link, search_history, usenet_caps,
                                -- usenet_unplayable (cap 2000), usenet_stats, avatar_catalog,
                                -- trakt_snapshot, trakt_playback, trakt_mappings, simkl_snapshot,
                                -- mdblist_snapshot, cw_enrichment, tmdb_id_map (TTL 7d)
    cache_key    TEXT NOT NULL,
    value_json   TEXT NOT NULL,
    expires_at   INTEGER, -- NULL = manual/evict
    PRIMARY KEY (namespace, cache_key)
);

CREATE INDEX idx_cache_exp ON local_caches(expires_at) WHERE expires_at IS NOT NULL;
```

### 4.2 Secure OS Keyring (`keyring` Crate — Fixes `P0-01` & `P0-02`)

Service name: `com.nuvio.media.desktop`. Backends: **Windows DPAPI / Credential Manager**, **macOS Keychain**, **Linux Secret Service (`libsecret`)**.
- *Headless Linux fallback:* If no Secret Service D-Bus daemon responds, fall back to AES-256-GCM encrypted vault file `<dataDir>/vault.enc` keyed via `argon2id` + machine-id/user salt (emit non-blocking warning in Settings → Security; never silent plaintext!).
- **Every secret stored exclusively in keyring (never SQLite, never logs, never JS):**
  - `supabase:session:<server_hash>` — access_token, refresh_token, expires_at, user_id
  - `p<idx>:provider:tmdb_api_key`, `p<idx>:provider:mdblist_api_key`, `p<idx>:provider:animeskip_client_id`, `p<idx>:provider:introdb_api_key`
  - `p<idx>:debrid:torbox_api_key`, `p<idx>:debrid:premiumize_api_key`, `p<idx>:debrid:realdebrid_api_key`, `p<idx>:debrid:pending:<id>`
  - `p<idx>:tracker:trakt_auth`, `p<idx>:tracker:simkl_auth` (incl. `code_verifier`), `p<idx>:tracker:mdblist_auth`
  - `p<idx>:server:<connection_id>` — Jellyfin/Emby/Plex tokens; Silo `access_token` + `refresh_token` + `profile_token`
  - `p<idx>:usenet:provider:<id>` — NNTP username/password; `p<idx>:usenet:indexer:<id>` — Newznab API key
  - `p<idx>:plugin:<scraper_id>:<key>` — fields marked `isPassword: true`
- **Sign-out / `wipe()` guarantee (`P1-25`):** Explicitly deletes (1) all matching `keyring` entries, (2) `nuvio.db` + `-wal`/`-shm`, and (3) `cacheDir` contents (`images/`, `member_assets/`, `subtitle-font-active/`, `subtitles/`, `usenet-nzb/`).

### 4.3 One-Time Non-Destructive Legacy NuvioDesktop Importer (`nuvio-core/src/legacy_import.rs`)

Runs **once** on first launch if `kv_global["legacy_import_v1"]` is absent and the legacy directory exists (`%APPDATA%\Nuvio`, `~/Library/Application Support/Nuvio`, or `$XDG_CONFIG_HOME/nuvio`):
1. **Strictly read-only** — never modifies, moves, or deletes legacy files or `java.util.prefs` (user can safely keep running NuvioDesktop side-by-side).
2. Parses Java `.properties` (`ISO-8859-1` + `\uXXXX` unescaping) for all non-secret stores listed in `a5` §2.3 into `nuvio.db`, enforcing the `4 MB` guard on `nuvio_watched.properties` and dropping invalid/corrupt entries with a summary count.
3. Migrates all legacy plaintext API keys, OAuth tokens, NNTP passwords, and `server_credentials` directly into the **OS keyring**.
4. **Supabase session extraction from `java.util.prefs`** (`SettingsSessionManager`):
   - **Windows:** Read-only `RegOpenKeyExW(HKEY_CURRENT_USER, L"Software\\JavaSoft\\Prefs\\...")` decoding Java uppercase-escape keys (`/A` → `a` / `_`).
   - **macOS:** Read-only parse of `~/Library/Preferences/com.apple.java.util.prefs.plist` (or matching node key).
   - **Linux:** Read-only XML parse of `~/.java/.userPrefs/.../prefs.xml`.
   - Validates JSON shape (`access_token`, `refresh_token`), writes to keyring key `supabase:session:<hash>`. (If missing/unreadable, skips cleanly and shows normal sign-in screen.)
5. **Rewrites `legacy_import_v1` marker** `{ completedAt, importedStores[], skippedStores[], secretsMigratedCount, sessionMigrated: bool }`. Never auto-deletes legacy plaintext; prompts user optionally with a one-line notice in Settings → Account (*"Imported from NuvioDesktop; legacy plaintext files remain untouched."*).

### 4.4 100% Supabase Cloud Compatibility Contract

#### A. Endpoint Config, Fallback Rewrite & Rate-Limit Rules (`nuvio-core/src/http.rs`)
- **Official + Custom Server Discovery (`/.well-known/nuvio`):** Validate `version == 1`, `service.eq_ignore_ascii_case("nuvio")`, `self_hosted == true`, `backend_url` HTTP(S) without userinfo/query/fragment, non-blank `publishable_key`, `capabilities.email_password_auth == true`; reject `SupabaseConfig.URL` & `https://api.nuvio.tv`; max `64 KB`, `15 s` timeout.
- **Fallback URL rewrite:** Active only when `fallback_backend_url` is set and differs from `backend_url`. Prefix-replaces origin keeping path+query.
  - Eligible HTTP statuses: `502`, `503`, `504`, `520..=526`.
  - Eligible transport error markers (case-insensitive): `ssl`, `tls`, `certificate`, `certpath`, `handshake`, `timeout`, `timed out`, `connection reset`, `failed to connect`, `unable to resolve host`, `network is unreachable`, `closed`.
  - **CRITICAL:** **Suppress fallback URL rewrite** when `should_apply_backend_cooldown` is true (HTTP `429` or `503` with non-blank `Retry-After`)!
- **Global cooldown & safe retry:** Max `1` retry. Retry delay `(1000ms << retry.min(5)).min(30_000ms)` overridden by `Retry-After` (int seconds or HTTP GMT date, fallback `1000ms`) + `0..1000ms` jitter. **Safe-read retry whitelist ONLY:** `GET`, `HEAD`, or `POST /rpc/<name>` where `<name>` starts with `sync_pull_` or `sync_get_`, OR is one of: `get_avatar_catalog`, `get_member_profile_avatar_catalog`, `get_member_profile_background_catalog`, `get_my_member_access`, `get_my_membership_overview`, `get_sync_code`, `get_sync_overview`, `get_sync_owner`. Never auto-retry writes/pushes/deletes!
- **Compatibility wire literals (keep until server confirms `"desktop"` — `b2` `P1-19`):**
  - `start_device_login_session`: `"p_device_type": "mobile"`
  - `SyncClientIdentity`: `"nuvio-mobile-" + 32 random [a-z0-9]`
  - `MdbListScrobbleService`: `"app_name": "NuvioMobile"`
  - `register_current_device`: `"p_client_name": "Nuvio Desktop"`, `"p_platform": "<os> <version>"`

#### B. Complete Supabase Surface (Tables, Edge Functions, Storage, Realtime, All 50+ RPCs)
- **Direct PostgREST tables:** `addons` (`eq("profile_id")`, `order("sort_order", asc)`), `plugins` (`eq("profile_id")`, `order("sort_order", asc)`).
- **Edge Functions:** `tv-logins-exchange` (`{code, device_nonce}` → `{access_token, refresh_token, token_type?, expires_in?, user?}`), `delete-account` (Bearer header).
- **Storage buckets:** `avatars` (public), `membership-profile-backgrounds` (auth `<id>-v<ver>.png` & `-portrait-v<ver>.png`), `membership-profile-avatars` (auth + `createSignedUrl` 1 day for Watch Party).
- **Realtime (`watch-party:<partyId>`):** `wss://.../realtime/v1?nuvio_realtime=1`, `reconnectDelay=3s`, private channel, `receiveOwnBroadcasts=false`, `acknowledgeBroadcasts=false`, presence `key=memberId`, `PARTY_EVENTS`: `[state, state_request, status, control, member_joined, member_left, ended, media, stream, chat]`, `COMPANION_EVENTS`: `[chat, media, member_left, ended]`. **Phoenix heartbeat replay:** retain unanswered heartbeat `ref` and replay verbatim on WebSocket reconnect.

| Domain | Exact RPC Names (Preserved Verbatim) |
| :--- | :--- |
| **Auth / Device (3)** | `start_device_login_session`, `poll_tv_login_session`, `register_current_device` |
| **Profiles & PIN (8)** | `sync_pull_profiles`, `sync_push_profiles` (`p_client_max_profiles=6`), `sync_delete_profile_data`, `verify_profile_pin`, `set_profile_pin`, `clear_profile_pin`, `clear_profile_pin_with_account_password`, `sync_pull_profile_locks` |
| **Avatars / Membership (5)** | `get_avatar_catalog`, `get_member_profile_avatar_catalog`, `get_member_profile_background_catalog`, `get_my_member_access`, `get_my_membership_overview` |
| **Settings & Creds (4)** | `sync_pull_profile_settings_blob` (`p_platform="desktop"`), `sync_push_profile_settings_blob` (`p_platform="desktop"`, v4), `sync_pull_provider_credentials`, `sync_push_provider_credentials` *(guard against accidental empty-remote wipe — `P0-14`!)* |
| **Addons / Plugins / Servers (4)** | `sync_push_addons`, `sync_push_plugins` *(check `PGRST202` before sending `p_origin_client_id` — `P0-06`!)*, `sync_pull_media_servers`, `sync_push_media_servers` |
| **Library (5)** | `sync_pull_library` (500), `sync_get_library_delta_cursor`, `sync_pull_library_delta` (500), `sync_push_library_items` (500), `sync_delete_library_items` (500) |
| **Watch Progress (5)** | `sync_get_watch_progress_delta_cursor`, `sync_pull_watch_progress_delta` (900), `sync_pull_watch_progress`, `sync_push_watch_progress`, `sync_delete_watch_progress` |
| **Watched (5)** | `sync_get_watched_items_delta_cursor`, `sync_pull_watched_items_delta` (900), `sync_pull_watched_items` (1-indexed, 900), `sync_push_watched_items`, `sync_delete_watched_items` |
| **Collections / Home / Calendar (6)** | `sync_pull_collections`, `sync_push_collections`, `sync_pull_home_catalog_settings` (`p_platform="home_catalog_shared"`), `sync_push_home_catalog_settings` (`p_platform="home_catalog_shared"`), `sync_pull_calendar_series`, `sync_push_calendar_series` (chunk 100) |
| **Watch Party (14)** | `watch_party_create`, `watch_party_join`, `watch_party_link_profile`, `watch_party_preview`, `watch_party_heartbeat` (2m), `watch_party_update` (1.5s debounce), `watch_party_leave`, `watch_party_end`, `watch_party_set_host_only`, `watch_party_remove_member`, `watch_party_send_message`, `watch_party_list_messages`, `watch_party_clock`, `watch_party_enabled` *(keep `PGRST202` fallback when `p_profile_index` absent)* |

#### C. `ProfileSettingsSync` v4 Payload Schema (Exact Keys & Credential Policy)
- Typed envelope: `{ "<key>": { "type": "string" | "boolean" | "int" | "float" | "string_set", "value": ... } }` (`string_set` sorted, trimmed, blanks dropped).
- Top-level blob: `{ "version": 4, "features": { ...16 exact keys... } }`:
  - Typed maps: `theme_settings` *(omits `selected_app_language`)*, `player_settings`, `stream_badge_settings` *(omits `show_addon_logo`)*, `debrid_settings`, `tmdb_settings`, `mdblist_settings`, `trakt_comments_settings`, `notifications_settings`.
  - Raw JSON string payloads: `poster_card_style_settings_payload`, `card_depth_style_settings_payload`, `meta_screen_settings_payload`, `collection_mobile_settings_payload`, `continue_watching_settings_payload`, `trakt_settings_payload`.
  - Flat strings: `custom_poster_url_pattern`, `custom_poster_enabled_screens` (CSV).
- **Credential strip policy:** Strip on push & preserve local on pull: `animeskip_client_id`, `introdb_api_key`, `debrid_torbox_api_key`, `debrid_premiumize_api_key`, `debrid_real_debrid_api_key`, `mdblist_api_key`. Strip **both** directions: `tmdb_api_key`.
- **Sync ordering & cadences:** Serial Phase 1 (`ProfileSettings` → `ProviderCredentials` → `Addons` → `Plugins`), Parallel Phase 2 (`Library`, `ActiveWatchSource`, `Collections`, `HomeCatalogSettings`, `MediaServers`). Push debounce `500ms` (`1500ms` collections); `FOREGROUND_PULL_DELAY_MS=2500`, `MIN_ACTIVITY_INTERVAL=120s`, `MIN_FULL_INTERVAL=10s`, `PERIODIC_PULL=15m`.

---

## 5. 1:1 Visual Design System & Input Architecture

### 5.1 CSS Custom Property Token System (`ui/src/styles/`)

**Dark-only.** Zero light theme. `[data-amoled="true"]` overrides **only** `--color-bg` and native window chrome to `#000000` (elevated/card/sheet/popover surfaces stay palette-tinted!).

#### Core Scale, Fixed Semantic Colors, Surfaces, Radii, Motion & Glass Tokens (`tokens.css`)
```css
:root {
  /* Desktop scaling (a1 §1.2) — exact parity with NuvioTheme */
  --font-scale: 1.08;
  --ui-scale: clamp(1, min(100vw / 1280px, 100vh / 820px), 1.18);
  font-size: calc(16px * var(--font-scale) * var(--ui-scale));

  /* Typography */
  --font-sans: "JetBrains Sans", system-ui, -apple-system, sans-serif;

  /* Fixed semantic colors (identical across all 13 themes) */
  --text-primary: #F5F7F8;
  --text-secondary: #B8BEC5;
  --text-muted: #969CA3;
  --text-disabled: rgb(150 156 163 / 0.38);
  --text-inverse: #111111;
  --border-default: #252A2A;
  --border-subtle: rgb(37 42 42 / 0.55);
  --border-strong: #3A4040;
  --border-selected: color-mix(in srgb, var(--accent) 75%, transparent);
  --color-success: #66BB6A;
  --color-warning: #FFC857;
  --color-danger: #E36A8A;
  --color-on-danger: #FCE5EC;
  --color-info: #42A5F5;
  --color-parental-guide: #5D1F1F;

  /* Overlays & player tokens */
  --overlay-scrim: rgb(0 0 0 / 0.56);
  --overlay-hover: rgb(255 255 255 / 0.08);
  --overlay-pressed: rgb(255 255 255 / 0.12);
  --overlay-selected: rgb(255 255 255 / 0.15);
  --overlay-disabled: rgb(0 0 0 / 0.38);
  --shimmer: rgb(255 255 255 / 0.10);
  --skeleton: rgb(255 255 255 / 0.06);
  --player-controls-bg: rgb(0 0 0 / 0.72);
  --player-controls-fg: #FFFFFF;
  --player-timeline-track: rgb(255 255 255 / 0.30);
  --player-subtitle-preview: rgb(0 0 0 / 0.55);

  /* Surface rim highlight (SurfaceEdge) & CardDepthEffect defaults */
  --surface-edge-grad: linear-gradient(to bottom, rgb(255 255 255 / 0.16), rgb(255 255 255 / 0.04));
  --card-depth-edge: 0.28;
  --card-depth-sheen: 0.10;
  --card-depth-coverage: 0;

  /* Radii (rendered parity values!) */
  --radius-xs: 4px;  --radius-sm: 6px;  --radius-md: 8px;  --radius-lg: 12px;
  --radius-xl: 16px; --radius-popover: 20px; --radius-card: 24px; --radius-xxl: 24px;
  --radius-dialog: 28px; --radius-sheet: 28px; /* modal sheet renders 28px, token alias 24px */
  --radius-chip: 8px;    /* Chip renders 8px, pill alias 999px */
  --radius-button: 16px; --radius-poster: 12px; --radius-full: 999px;

  /* Spacing (semantic) */
  --space-screen-x: 16px; /* 24px @1024, 28px @1280, 32px @1440 */
  --space-screen-top: 10px; --space-screen-bottom: 18px;
  --space-section-gap: 24px; --space-list-gap: 12px; --space-rail-gap: 14px;
  --space-card-pad: 18px; --space-dialog-pad: 20px; --space-player-pad: 24px;

  /* Haze glassmorphism blur tokens (exact a1 §1.5 parity) */
  --glass-blur-bar: 14px;      /* DesktopNavigationBar / TabletFloatingTopBar */
  --glass-blur-nav: 24px;      /* NavigationBar pill & ProfilePopup */
  --glass-blur-zoom: 36px;     /* PosterZoomActionOverlay (+ rgb(0 0 0 / 0.45) scrim) */
  --glass-blur-streams: 56px;  /* StreamsTabletLayout (+ rgb(0 0 0 / 0.36) scrim, 24px radius) */
  --glass-bg-frosted: rgb(28 28 30 / 0.30);
  --glass-bg-idle: rgb(15 15 17 / 0.20);
  --glass-bg-popup: rgb(28 28 30 / 0.55);

  /* Motion & easing */
  --dur-fast: 150ms; --dur-normal: 220ms; --dur-sheet-in: 300ms; --dur-sheet-out: 250ms;
  --dur-slow: 400ms; --dur-cinematic: 700ms;
  --ease-standard: cubic-bezier(0.2, 0, 0, 1);
  --ease-decel: cubic-bezier(0, 0, 0, 1);
  --ease-accel: cubic-bezier(0.3, 0, 1, 1);

  /* Z-index layers */
  --z-base: 0; --z-sticky: 2; --z-nav: 4; --z-sheet: 8; --z-dialog: 10;
  --z-player: 12; --z-prompt: 15; --z-toast: 20; --z-hints: 100;

  /* Canonical gradients */
  --grad-overlay: linear-gradient(122deg, #21113B 0%, #21113B 12%, #1A0E2F 24%, #130A23 34%, #0A060F 44%, #050408 58%, #000000 64%, #000000 100%);
  --grad-backdrop-scrim: linear-gradient(to bottom, rgb(0 0 0 / 0.34) 0%, rgb(0 0 0 / 0.48) 55%, rgb(0 0 0 / 0.64) 100%);
}

[data-amoled="true"] { --color-bg: #000000; }

/* Raw unscaled density escape hatch (matches LocalNuvioPlatformDensity) */
.nuvio-raw-density { font-size: 16px; }
```

#### All 13 Theme Palettes (`themes.css` — Verbatim from `a1` §1.1)

| `data-theme` | Tier | `--accent` | `--accent-var` | `--on-accent` / `--on-var` | `--accent-gradient` | `--focus-ring` | `--focus-bg` | `--color-bg` | `--surface-elevated` | `--surface-card` |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `white` *(def)* | Std | `#F5F5F5` | `#E0E0E0` | `#111111` / `#111111` | solid | `#FFFFFF` | `#303030` | `#0D0D0D` | `#1A1A1A` | `#222222` |
| `gold` | Sup | `#E8A91C` | `#9A6200` | `#111111` / `#FFFFFF` | `#8A5700,#E8A91C,#FFF1A8,#FFD45C,#9A6200` | `#FFD45C` | `#3D2D1A` | `#0F0E0B` | `#1D1A14` | `#262116` |
| `jade` | Sup | `#22D37C` | `#0BBF9A` | `#111111` / `#111111` | `#7BF08D,#22D37C,#0BBF9A` | `#7BF08D` | `#153A2C` | `#0B0F0D` | `#141D18` | `#16251D` |
| `rose_gold` | Sup | `#EC70A9` | `#B75AFF` | `#111111` / `#FFFFFF` | `#B75AFF,#EC70A9,#FFB37A` | `#FFB37A` | `#442037` | `#100C0F` | `#1F161D` | `#281A24` |
| `arctic_blue` | Sup | `#3185F5` | `#4D55E8` | `#FFFFFF` / `#FFFFFF` | `#4DE3FF,#3185F5,#4D55E8` | `#4DE3FF` | `#172844` | `#0B0E14` | `#141A24` | `#161E2A` |
| `graphite` | Sup | `#AAB2BE` | `#687381` | `#111111` / `#FFFFFF` | `#F3F5F7,#AAB2BE,#687381` | `#F3F5F7` | `#30343A` | `#0C0D0F` | `#17191D` | `#20242A` |
| `crimson` | Std | `#E53935` | `#C62828` | `#FFFFFF` / `#FFFFFF` | solid | `#FF5252` | `#3D1A1A` | `#0D0D0D` | `#1A1A1A` | `#241A1A` |
| `ocean` | Std | `#1E88E5` | `#1565C0` | `#FFFFFF` / `#FFFFFF` | solid | `#42A5F5` | `#1A2D3D` | `#0D0D0F` | `#1A1A1E` | `#1A1F24` |
| `violet` | Std | `#8E24AA` | `#6A1B9A` | `#FFFFFF` / `#FFFFFF` | solid | `#AB47BC` | `#2D1A3D` | `#0D0D0F` | `#1A1A1E` | `#1F1A24` |
| `emerald` | Std | `#43A047` | `#2E7D32` | `#FFFFFF` / `#FFFFFF` | solid | `#66BB6A` | `#1A3D1E` | `#0D0D0D` | `#1A1A1A` | `#1A241A` |
| `amber` | Std | `#FB8C00` | `#EF6C00` | `#FFFFFF` / `#FFFFFF` | solid | `#FFA726` | `#3D2D1A` | `#0F0D0D` | `#1E1A1A` | `#24201A` |
| `rose` | Std | `#D81B60` | `#C2185B` | `#FFFFFF` / `#FFFFFF` | solid | `#EC407A` | `#3D1A2D` | `#0D0D0D` | `#1A1A1A` | `#241A1F` |
| `custom` | Free=solid / Mem=3-stop | `g[1]` | `g[2]` | `lum>0.179?#111:#FFF` | default `#B75AFF,#EC70A9,#FFB37A` | `maxLum(g)` | `mix(#242424,a,18%)` | `mix(#0C0D0F,a,2.5%)` | `mix(#17191D,a,4.5%)` | `mix(#20242A,a,6%)` |

- **Bundled `JetBrainsSans` (`typography.css`):** `400`, `600`, `700` `.woff2` (~150 KB total; no italic/medium/extrabold). Exact type slots: M3 (`displayLarge 38/42/700/-1.2`, `headlineLarge 26/30/600/-0.8`, `titleLarge 18/24/600`, `titleMedium 16/20/600`, `bodyLarge 15/22/400`, `bodyMedium 14/20/400`, `labelLarge 14/18/600`, `labelMedium 12/14/600/+0.8`) + custom scale (`labelXs 11/14`, `labelSm 12/15`, `bodySm 13/18`, `bodyMd 14/20`, `bodyLg 16/22`, `titleSm 18/22`, `titleMd 22/26`, `titleLg 28/32`, `displaySm 32/36`, `displayMd 48/52`).
- **Key visual effects implemented in native CSS/Canvas:**
  - `featherArtwork()`: CSS `mask-image: linear-gradient(...)` with 17-stop Ken Perlin smootherstep (`6t^5 - 15t^4 + 10t^3`) starting at `58%` height.
  - `desktopHeroGradients()`: `160px` top fade (`tint@0.82→0`) + `54%` left side fade (`0.96,0.90,0.76,0.54,0.30,0.12,0`), scroll parallax `0.38`, zoom `min(1.3, 1 + offset*0.0001)` down / `0.002` up.
  - `ProfileMeshBackground`: 4 layered CSS `radial-gradient(...)` with `520ms` color transition.
  - `JellyNavigationBar`: Analytical damped harmonic spring loop (`rAF`, zero JS physics library!) with exact ref constants: pos `(1000,1.0)`, vel `(300,0.5)`, press `(1000,1.0)`, pill scaleX `(250,0.6)`, pill scaleY `(250,0.7)`, panel `(300,1.0)`, glow `(216, ~0.612)`.
  - `PosterZoomActionOverlay`: Shared-element lift (`spring(stiff=340)` open / `460` close), `36px` blur + `0.45` scrim, staggered rows, Canvas ash disintegration burn on destructive remove.
  - `Skeleton` / `LoadingIndicator`: Shared `2400ms` CSS `@keyframes` paused via `[data-screen-active="false"]`; `2000ms` accent-gradient SVG arc spinner.
  - **Responsive layout parity:** `DesktopHoverSidebar` (`68px ↔ 192px`, `200ms`) when `>=768px && layout=Sidebar`; `DesktopNavigationBar` (`48+64=112px`) below `768px` or `TopBar`; Settings split-pane `>=960px`; grid cols `3/4/5/6/7` (`840/1000/1200/1400px`); `desktopCatalogPosterScale = 1.4`, `4ms` frame prefetch budget.

### 5.2 Single Parameterized Lottie Splash & Rust Palette Extractor

- **Splash (`SplashLottie.tsx`):** Ships **1** minified `assets/splash/splash.json` (`1536×1536`, `60fps`, `op=72`, `1.2s`, 12 layers, 0 raster assets — saves **`1.15 MB`** raw!). At launch (`220px × 220px`), applies a 20-line recursive JSON color-slot substitution table keyed by `AppIconOption.key` before passing to `lottie-web` (plays once unless `prefers-reduced-motion: reduce`; fallback SVG wordmark until parsed).
- **Artwork Palette (`nuvio-os/src/palette.rs`):** Downscales cached `128px` thumbnail to `<= 12,544 px²` (`~112×112`), runs deterministic median-cut quantizer (no `kmpalette` dep!) picking dominant swatch RGB, cached in `256`-entry LRU exposed via `nuvio-palette://`. UI blends at **`0.42`** fraction over `320ms cubic-bezier(0,0,0.2,1)` at the exact 3 call sites (`HeroArtwork`, `MetaDetailsScreen`, `StreamsTabletLayout`).

### 5.3 Root RTL & Build-Time Compiled 32-Locale i18n (`P1-01`, `P1-21`, `P1-22`)

- **Fixed root RTL:** On boot and locale change, `nuvio-app` emits `UiHost::locale_changed(tag, is_rtl)` and SolidJS updates `<html lang="{tag}" dir="{is_rtl ? 'rtl' : 'ltr'}">` immediately — **live flip without restart** for `ar`, `he`, `ur`!
- **Explicit LTR lock:** Player timeline, scrub bar, gesture zones, and modern player controls keep `dir="ltr"` verbatim (matching `a1` §5.3).
- **Build-time locale compiler (`crates/nuvio-core/build.rs`):**
  - Drops drifted legacy Android alias dirs (`values-iw` `-80` strings, `values-in` dup); maps runtime `iw → he` and `in → id`.
  - Merges `values-ta`'s 32 fragmented XMLs (`strings_main_001..026.xml` + 6) and base 10 XMLs (`3,478` strings, `10` plurals).
  - Emits compact Zstd/gzip-compressed JSON bundles (~60 KB gz `en`, ~1.0–1.5 MB total for remaining 30 locales — down from `8.68 MiB` raw XML!).
  - Synchronous in-memory lookup table (`t(key, args?)`, `tp(key, count, args?)`) — **zero `runBlocking`** (`P1-21`), zero runtime XML parsing, automatic fallback to `en`.

### 5.4 Unified Spatial Focus Engine, Input & WAV SFX (`ui/src/core/focus.ts`, `nuvio-os`)

- **Dual Activity Mode (exact `a1` §4.3 split):**
  - `isNavigationActive` = gamepad OR arrow keys / nav shortcuts → shows focus ring, sibling dim (`0.82`), hides cursor (`cursor: none` class), clears hover.
  - `isControllerActive` = gamepad **only** → additionally renders `ControllerHintToolbar` (bottom-right `end:24px; bottom:20px; z:100`, hidden on `PlayerRoute`; colors `A=#38D430, B=#FF3B30, X=#2899FF, Y=#FFC800`, `rgba(16,16,18,0.68)`, `8px` radius, `A/DPad/LS` hidden; exact per-screen hints).
  - Any genuine pointer move/wheel/press restores cursor and clears `isControllerActive`.
- **Rust `gilrs` poller (`nuvio-os/src/input_gamepad.rs`):** Active `8ms`, idle `250ms`, rescan `1000ms`, repeat `320ms` initial / `105ms` interval, left-stick hysteresis enter `0.50` / exit `0.32`, right-stick scroll deadzone `0.28`, triggers `LT`/`RT` `0.55`. **Foreground gate** drops held inputs on blur & ignores held buttons on refocus until released.
- **Hybrid routing (exact `a1` §4.3):**
  - Spatial engine owns: `TabsRoute`, `CatalogRoute`, `FolderDetailRoute`, `EntityBrowseRoute` + modal overlays (`Navigation` / `Content` / `Overlay` zones, per-route focus memory).
  - Native DOM focus bridged on: `DetailRoute`, `StreamRoute`, `PlayerRoute`, `Settings*`, `ProfileSelection` (gamepad `A` dispatches click/Enter; `B` runs global LIFO Escape stack).
- **Focus visuals (`focus.css`):** `150ms` scale (`1.03` sidebar), **`opacity: 0.82`** on non-focused siblings inside same `[data-focus-group]`, `180ms` diagonal white sheen, standard ring (`5px` black@0.5 + `3.5px` ring@0.45 + `1.6px` `focusRingBrush`), halo ring (`#090A10` + `#FFF` + glow + shadow).
- **Global shortcuts:** `Escape` (300ms debounce, LIFO modal stack), `F11` / `Ctrl+Cmd+F`, `Cmd+W`/`Cmd+M` (macOS), `Ctrl+Tab`/`Ctrl+Shift+Tab` (tabs), `Ctrl+K`/`Cmd+K` (Search), `Ctrl+B`/`Cmd+B` (Nav), `Shift+F10`/`ContextMenu` (secondary action), plus all 27 player shortcuts verbatim from `a2` §5.6.
- **WAV SFX (`nuvio-os/src/sfx.rs`):** `rodio` dedicated audio thread plays bundled mono 44.1 kHz 16-bit PCM `navigate.wav` (`2,866 B`, `60ms` debounce), `select.wav` (`7,982 B`), `back.wav` (`7,100 B`) at **`-15.0 dB` gain** — with exact ref PCM chirp synth fallback if missing.
- **Custom scrollbar:** `6px` pill, `min-height: 48px`, `180ms` hover, luminance-adaptive (`lum > 0.179 ? black : white` at `0.72/0.94` when tinted backdrop active). `ClickableHandCursor` handled natively by CSS `cursor: pointer` (no AWT semantics tree walk needed!).

### 5.5 Fixed 7 App Icon Colorways (`assets/icons/`, `scripts/gen-icons.py`, `P1-02`, `P1-27`)

- **Single vector master** generates ALL 7 colorways (`original`, `gold` [`GOLD_THEME` gated], `arctic_blue`, `emerald`, `rose_gold`, `copper`, `graphite`) into **one canonical directory** (eliminates `282,158 B` cross-root dup PNGs):
  - `256×256` RGBA `.png` (incl. **missing Gold `.png`**)
  - Multi-size `.ico` (11 sizes `16..256`)
  - **Valid big-endian Apple `.icns`** (fixes all 6 corrupt LE-header `.icns` + **missing Gold `.icns`**; CI validates big-endian magic `icns` + chunk-length sum == file size + `iconutil` check on macOS!)
- **Runtime activation (`nuvio-os/src/app_icon.rs`):**
  - **Windows:** Extracts `.ico` to `%LOCALAPPDATA%\NuvioAir\icons\`, updates **per-user** `.lnk` shortcuts (Desktop/Programs/TaskBar pinned) via native Win32 `IShellLinkW` (`IPersistFile`) — **zero PowerShell COM script spawning, zero UAC prompt** (replaces ref's `-Verb RunAs` hack!) — updates tray icon immediately, relaunches.
  - **macOS:** Copies validated `.icns` into bundle `Contents/Resources/nuvio-app-icon.icns` + sets `NSApp.applicationIconImage` immediately (with optional relaunch for Dock).
  - **Linux:** Copies `.png` to `~/.local/share/icons/hicolor/256x256/apps/nuvio-air.png` and updates user `~/.local/share/applications/nuvio-air.desktop` `Icon=` line (`P1-27`).
- **Wordmark/Rating cleanup:** 7× `app_logo_wordmark_*.png` (`416 KB`) → 1 SVG tinted by `--accent` (preserving `COPPER` icon / `JADE→EMERALD` symmetry); 65 rating PNGs → 13 SVGs; delete dead `compose-multiplatform.xml`, `trailer_play_button.svg`, `app_logo_wordmark.png`, `sidebar_{home,settings}.xml`.

---

## 6. Appendix: P0/P1 Fix Traceability & Phase 0 Linux Spike Gate

### 6.1 Mandatory `b2` Fixes Built In From Day 1

| `b2` ID | Enforcing Crate | Verification Check |
| :--- | :--- | :--- |
| `P0-01`, `P0-02` | `nuvio-core` (`keyring` + SQLite split) | Grep `nuvio.db` after auth/debrid/NNTP save → 0 plaintext secrets |
| `P0-03`, `P0-08` | `nuvio-os` (`updater` + `ed25519-dalek`) + CI | Unit test rejects unsigned/bad-SHA256 update; Authenticode + notary wired |
| `P0-04`, `P0-05`, `P0-06`, `P1-18` | `nuvio-plugins` (`rquickjs` + `scraper`) | Binary `arrayBuffer()`, infinite-loop interrupt, private-IP SSRF block, masked `isPassword`, gated `TMDB_API_KEY`, `cheerio` `parent`/`children`/`filter` test |
| `P0-07` | `apps/desktop-tauri` installer | Fresh NuvioAir `UpgradeCode` (zero `WixRemoveFoldersEx`) |
| `P0-09`, `P1-16` | `nuvio-catalog` (`lru` + 429 limiter) | Bounded LRU + TTL + `Retry-After` test |
| `P0-10`, `P1-11`, `P1-12`, `P1-13` | `nuvio-mpv` + `ui/src/player-ui` | Single hook def; unified Linux opts/`absolute+exact`/sub-clear; `408` typo fixed; `mpvEndFileAudioError` inline UI |
| `P0-11`, `P0-13`, `P0-14` | `nuvio-cloud` / `nuvio-usenet` | Auth-token & loopback share guard test; `<!ENTITY` reject test; empty-remote-cred preservation test |
| `P0-12` | `nuvio-p2p` + CI size/license audit | Verify `nuvio_engine` wrapper license pre-release (else swap `librqbit`!); build FFmpeg GPLv3; bundle all notices |
| `P1-01`..`P1-10`, `P1-14`, `P1-15`, `P1-17`, `P1-21`, `P1-22`, `P1-24`, `P1-25`, `P1-27` | `nuvio-app` / `mpv` / `os` / `streams` / `core` | Root RTL flip, valid BE `.icns` + Gold, live `PersonDetail` date, Win URI + single-instance, SMTC, full MPRIS2, `directPlayAll=true`, `.subtitles/` bundle+delete, SeriesGraph IMDb fallback, Metal `CAMetalLayer`, atomic AppImage `mv`, base32→hex, sync i18n, full wipe |

### 6.2 Phase 0 Exit Gate (3–5 Day Vertical Spike — De-Risks Stack A Before UI Build)

1. **Linux Wayland + NVIDIA + Intel/AMD transparency spike:** Run minimal `apps/desktop-tauri` + `nuvio-mpv` playing 4K HDR10 HEVC with `backdrop-filter: blur(36px)` overlay at 60fps pointer scrub.
   - **Pass criteria:** Tier 1 clean on Intel/AMD + Wayland (zero `Error 71`, zero black corners/ghosting) **and** NVIDIA either passes Tier 1 with `__NV_DISABLE_EXPLICIT_SYNC=1` OR auto-engages Tier 2 XComposite `<10%` CPU cleanly across resize/fullscreen/episode-switch.
   - **Pivot trigger → Stack C (`CXX-Qt` + Qt 6 QML `QRhi`):** If Tier 1 fails broadly across Linux GPUs *and* Tier 2 exhibits unfixable tearing/input bugs/crashes, add `apps/desktop-qt6` directly over unchanged `crates/nuvio-app` (implementing `UiHost` + `VideoSurfaceTarget::ExternalTexture` via `QQuickRhiItem` for D3D11/Metal/Vulkan).
2. **Trimmed GPLv3 `libmpv` regression suite:** Verify H.264, HEVC HDR10/HLG/DV5/8, AV1 (`dav1d`+HW), TrueHD/E-AC-3/DTS-HD/Opus, ASS/PGS, ClearKey single/multi-key, `ao=pcm` 16 kHz spot read, Windows `d3d11vpp` RTX VSR + True HDR, macOS `CAMetalLayer` EDR.
3. **Legacy importer smoke test:** Snapshot real NuvioDesktop `0.1.45-beta` `.properties` + `java.util.prefs` session → assert SQLite + OS keyring parity and zero legacy file mutation.
4. **CI guard script (`scripts/size-budget-check.py`):** Enforce core targets (`Win <= 28 MB`, `Mac arm64 <= 22 MB`, `Linux DEB/RPM <= 14 MB`), zero duplicate SHA-256 assets, zero fat Mach-O (`CAFEBABE`) in single-arch DMGs, strict BE `.icns` check, and complete license bundle.
