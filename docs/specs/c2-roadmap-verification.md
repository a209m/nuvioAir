# C2 — NuvioAir End-to-End Implementation Roadmap, 1:1 Feature Parity Matrix, Verification Strategy & CI/Packaging Pipeline

> **Target:** From-scratch rebuild of **NuvioDesktop `0.1.45-beta`** (`VERSION_CODE=45`, `com.nuvio.media.desktop`) as **NuvioAir**.  
> **Primary Architecture (Stack A):** Rust Core + Tauri v2 (single transparent OS WebView: WebView2 / WKWebView / WebKitGTK 4.1) + SolidJS + `@tanstack/solid-virtual` + native `libmpv` surface + direct Rust FFI to `nuvio_engine` (`lipo`-split macOS) + lazy-downloaded `nuvio-usenet` Go sidecar & `sherpa-onnx` ASR pack.  
> **Contingency Pivot (Stack C):** Rust Core (`CXX-Qt` 0.10+) + Qt 6.8/6.9+ QML (`QRhi`: D3D11/Metal/Vulkan) + `QQuickRhiItem` `libmpv` (triggered only by Phase 0 Go/No-Go gate).  
> **Grounded Sources:** [a1-shell-design.md](./a1-shell-design.md), [a2-player-media.md](./a2-player-media.md), [a3-discovery-catalog.md](./a3-discovery-catalog.md), [a4-sources-streaming.md](./a4-sources-streaming.md), [a5-accounts-sync-tracking.md](./a5-accounts-sync-tracking.md), [a6-settings-packaging.md](./a6-settings-packaging.md), [b1-tech-stack-eval.md](./b1-tech-stack-eval.md), [b2-native-optimization-triage.md](./b2-native-optimization-triage.md).  
> **Direct Repo Verification:** Reference checkout contains **36** shared feature dirs (`commonMain` + `fullCommonMain`) + **1** desktop-only (`discordrpc`) = **37** feature dirs, **16** `core/*` subsystems, `controller`, `navigation`, **26** `AppRoute` types, **110** settings files, **14** P0 defects, and **27** P1 fixes.

---

## 0. Audit Reconciliations & Key Upfront Truths

Surface conflicts between `b1`, `b2`, and target CI budgets before writing line 1 of code (Karpathy Rule 1):

1. **P2P Engine (`nuvio_engine` vs `librqbit`):** `b1` assumed `nuvio_engine` lacked a documented C ABI and picked `librqbit`. Direct binary inspection in `b2` proved `nuvio_engine` wraps **`libtorrent/2.0.12.0` + `OpenSSL 3.5.7`** behind **26 clean C ABI exports** (`nuvio_engine_*`). **Roadmap commits to direct Rust FFI to `nuvio_engine` (`lipo`-split macOS, optional lazy download on P2P consent)** for day-one BTv2/swarm/seek parity. **Contingency:** swap to `librqbit` only if Phase 0 legal check (`P0-12`) flags `nuvio_engine`'s unvendored wrapper license as incompatible with GPLv3 redistribution.
2. **Budget Realism Check (Stack A vs Aggressive `b2` Gates):** Target CI gates (`<=28 MB` Win, `<=22 MB` macOS arm64, `<=14 MB` Linux DEB/RPM, `<=110 MB` idle RAM, `<=450 ms` cold start) match `b2` §4 (written assuming zero-WebView GPU UI). `b1` §2 honestly estimates **Stack A** at `~95–175 MB` idle RAM, `~0.5–1.1 s` cold start, and `~40–65 MB` Win / `~58–75 MB` macOS if `libmpv` lands at `35–50 MB` raw. **How both coexist:**
   - **Installer math** hits `<=28 MB` Win / `<=22 MB` macOS arm64 **only if** (a) custom `libmpv` hits `b2`'s `20–30 MiB` Win / `14–22 MiB` macOS raw target (`~8–11 MB` / `~5–8 MB` compressed), **and** (b) `nuvio_engine` (~4 MB gz), `nuvio-usenet`, and `sherpa-onnx` are **lazy-downloaded** (keeping core lean; if `nuvio_engine` stays bundled, core Win sits near `23–30 MB`). Phase 0 measures exact compressed bytes before locking CI thresholds.
   - **RAM/Startup math:** Single-WebView + zero idle background tabs + compiled locale JSON targets the bottom of `b1`'s range (`~95–110 MB`, `~450 ms` warm OS cache). **Phase 0 measures real RSS/startup on WebView2, WKWebView, and WebKitGTK 4.1**; if WebView baseline alone exceeds `110 MB` idle or `500 ms` start on target hardware, either ratify revised Stack A budgets (`<=160 MB` / `<=750 ms` hard gates) or pivot to **Stack C (Qt 6 QML `QRhi`)**.
3. **GPLv3 Mandate:** Root `LICENSE` + `nuvio-usenet` are **GPL-3.0**, and `nuvio_engine` embeds **OpenSSL 3.5.7 (Apache-2.0)**. Apache-2.0 is incompatible with GPLv2-only, so FFmpeg/`libmpv` **must** compile with `--enable-gpl --enable-version3` (GPLv3).
4. **Source vs Stale Docs:** Trust source code over `docs/subtitle-autosync.md` (AutoSync defaults `true`, `true`, `300 ms`, wired with `MpvSpotAudioSyncFallback`). Root `store.json` / `store-beta.json` are AltStore iOS IPA feeds, **not** JS plugin manifests.
5. **Cloud Wire Compatibility:** Keep `"p_device_type": "mobile"`, `"nuvio-mobile-<32>"`, and `"app_name": "NuvioMobile"` (`P1-19`) until upstream backend acceptance of `"desktop"` is verified.

---

## 1. Dependency Graph, Parallel Workstreams & Effort Summary

```mermaid
flowchart LR
    P0["Phase 0: Risk Spikes and Go/No-Go Gate"] --> P1["Phase 1: Shell, Design System, Input, Storage"]
    P0 --> P5A["Phase 5a: libmpv Core Engine"]
    P0 --> P9A["Phase 9a: Custom GPLv3 libmpv CI Recipe"]
    P1 --> P2["Phase 2: Auth, Profiles, Sync, TMDB/MDBList/SeriesGraph"]
    P1 --> P4A["Phase 4a: Stremio Addons and QuickJS Sandbox"]
    P2 --> P3["Phase 3: Discovery, Home, Catalog, Details, Library, Collections, Calendar, Shuffle"]
    P2 --> P4B["Phase 4b: Stream Parser, Ranking, Auto-Play, Debrid"]
    P4A --> P4B
    P3 --> P5["Phase 5: Embedded libmpv Player, OSD, PiP, External, Trailers"]
    P4B --> P5
    P5A --> P5
    P4B --> P6["Phase 6: P2P nuvio_engine, Usenet Sidecar, 4 Media Servers, Downloads"]
    P5 --> P6
    P5 --> P7["Phase 7: AutoSync V2, AudioSync VAD/ASR, Watch Party"]
    P2 --> P7
    P3 --> P8["Phase 8: 110 Settings, Trackers, OS Media, Discord, Diagnostics"]
    P6 --> P8
    P7 --> P8
    P8 --> P9["Phase 9: Signing, Verified Updater, Perf Gates, 1:1 QA Sign-Off"]
    P9A --> P9
```

### Realistic Effort Estimates (Calendar Weeks / Person-Weeks)

| Phase | Solo Engineer | Small Team (2–3 Devs) | Parallel Workstreams (Team Mode) | Critical Path? |
| :--- | :---: | :---: | :--- | :---: |
| **Phase 0:** Risk Spikes & Foundation Gate | 1.5–2 wk | 1 wk | Dev A: Linux Wayland/NVIDIA + Mac/Win spikes; Dev B: GPLv3 `libmpv` CI build + license check | **Yes** |
| **Phase 1:** Shell, Design System, Windowing, i18n, Input, Storage | 3–4 wk | 1.5–2 wk | Dev A: Tauri window/tray/IPC/SQLite/keyring; Dev B: SolidJS tokens/themes/RTL/32 locales/gamepad | **Yes** |
| **Phase 2:** Auth, Profiles, Cloud Sync & Metadata Engine | 2.5–3.5 wk | 1.5–2 wk | Dev A: Supabase auth/50+ RPCs/`SyncManager`; Dev B: TMDB/MDBList/SeriesGraph + golden tests | **Yes** |
| **Phase 3:** Discovery, Home, Catalog, Search, Details, Library, Collections, Calendar, Shuffle | 5–6.5 wk | 2.5–3.5 wk | Dev A: Home/Hero/Catalog/Search/Details; Dev B: Library/Collections/Calendar/Shuffle | **Yes** |
| **Phase 4:** Addons, QuickJS Sandbox, Stream Parsers/Badges & Debrid | 3.5–4.5 wk | 2–2.5 wk | Dev A: `rquickjs` sandbox + polyfills + SSRF; Dev B: Addons/parsers/templates/badges/Debrid | Parallel w/ P3 |
| **Phase 5:** Embedded `libmpv` Player, OSD, PiP, External Players & Trailers | 4–5.5 wk | 2.5–3 wk | Dev A: Rust `libmpv` + Win/Mac/Lin surfaces + PiP; Dev B: `player-ui` port + External + InnerTube | **Yes** |
| **Phase 6:** P2P (`nuvio_engine`), Usenet (`nuvio-usenet`), 4 Media Servers, Downloads | 3.5–4.5 wk | 2–2.5 wk | Dev A: `nuvio_engine` FFI + Usenet sidecar/Newznab; Dev B: Jellyfin/Emby/Plex/Silo + Downloads | Parallel w/ P7 |
| **Phase 7:** AutoSync V2, AudioSync (VAD/FFT/ASR) & Watch Party | 4–5 wk | 2–2.5 wk | Dev A: EBML/MP4 + DP + Silero VAD + `sherpa-onnx`; Dev B: Watch Party Realtime/NTP/chat | Parallel w/ P6 |
| **Phase 8:** Full Settings (110 Files), Trackers, OS Integrations & Diagnostics | 4–5 wk | 2–3 wk | Dev A: 5 settings roots + search; Dev B: Trakt/Simkl/MDBList + Discord/SMTC/MPRIS2/NowPlaying/Sentry | **Yes** |
| **Phase 9:** Packaging, Signing, Verified Updater, Perf CI & 1:1 Parity QA | 2.5–3.5 wk | 1.5–2 wk | Dev A: Signing/notarization/MSI/DMG/Flatpak/updater; Dev B: Perf gates + 1:1 parity QA matrix | **Yes** |
| **Total Person-Effort** | **33.5–44 wk** (~8–10 mo) | **18.5–24 wk** (~4.5–6 mo calendar) | *Stack C pivot adds **+4–6 person-wk** (QML `player-ui` rewrite + 3-API `QQuickRhiItem`)* | |

*(Note: Estimates assume experienced Rust/TypeScript desktop engineers and zero scope creep beyond 1:1 parity + listed P0/P1 fixes. Solo calendar time is linear ~8–10 months; 2–3 devs overlap P3/P4 and P6/P7 for ~4.5–6 months.)*

---

## 2. Phased Implementation Plan (Phase 0 -> Phase 9)

Every phase uses Karpathy Rule 4 format: `step -> verify: check`. Exit requires all gates green.

### Phase 0 — Technical Risk Spikes & Foundation Gate
**Goal:** Retire the 4 existential risks (Linux transparency, macOS Metal HDR, Windows RTX VSR/WebView2, trimmed GPLv3 `libmpv` size/ABI) + verify `nuvio_engine` license & baseline metrics before building 26 routes.  
**Effort:** Solo `1.5–2 wk` | Team `1 wk` | **Dependencies:** None.

**Workstreams & `step -> verify: check` Gates:**
1. **Linux Wayland + NVIDIA + Transparent WebKitGTK Spike** -> verify: Prototype Tauri v2 window + `libmpv` Wayland subsurface (`gpu-context=waylandvk`/`wayland`) + CSS `backdrop-filter: blur(36px)` over 4K HDR10 HEVC stream. Test on NVIDIA (Wayland + XWayland), AMD/Intel Mesa (Wayland), and GNOME Mutter + KDE KWin. Zero `Error 71`, zero black corners/ghosting, smooth 60 fps pointer scrub, resize/fullscreen without crash.
2. **Linux Tier-2 XComposite Fallback Proof** -> verify: Automated compositor/driver quirk flag (`__NV_DISABLE_EXPLICIT_SYNC=1`, optional `WEBKIT_DISABLE_DMABUF_RENDERER=1`; **never** `WEBKIT_DISABLE_COMPOSITING_MODE=1` on Tier 1) switches cleanly to offscreen XComposite + `webkit_web_view_get_snapshot()` -> `mpv overlay-add` on `PlayerRoute` only (opaque main window elsewhere). Measure CPU% at 4K60 (target `<=12%` fallback, `<=5%` Tier 1) and verify zero `BadWindow` crash on 50 rapid create/destroy cycles.
3. **macOS Metal `vo=gpu-next` `libmpv` + Transparent `WKWebView` Spike** -> verify: Render 4K10 HDR10 + HLG + DV Profile 5/8 via `CAMetalLayer` (replacing deprecated `CAOpenGLLayer`) beneath `WKWebView` (`drawsBackground=NO`) on Apple Silicon M-series (and x86_64/Rosetta check). Verify `CAEDRMetadata` / `kCGColorSpaceITUR_2100_PQ` peak brightness, `avfoundation` `ao-volume` (`0..100`) + softvol (`>100`) split, zero airspace jitter on resize/fullscreen.
4. **Windows DX11 `libmpv` + RTX VSR/True HDR + Transparent WebView2 Spike** -> verify: Child `libmpv` HWND (`vo=gpu-next,gpu,`, `gpu-api=d3d11`, `d3d11va`) underneath single transparent WebView2 (`DefaultBackgroundColor={0,0,0,0}`). Verify `d3d11vpp` RTX VSR (`scale=2:scaling-mode=nvidia`) and True HDR (`format=x2bgr10:nvidia-true-hdr` on SDR only), `setlocale(LC_NUMERIC,"C")`, DWM dark chrome `#0D0D0D`, and borderless fullscreen `-1px` nudge fix.
5. **Minimal GPLv3 `libmpv` + FFmpeg Build Proof** -> verify: Compile trimmed `--enable-gpl --enable-version3` FFmpeg + `libmpv` (per `b2` §1.4: no encoders/muxers/JXL/Lua/JS/GnuTLS/X11-on-macOS; test `glslang` vs `shaderc` delta on Windows) and pass media fixture matrix: H.264, HEVC 10-bit HDR10/HLG/DV5/DV8, AV1 (`libdav1d` + HW), E-AC-3/TrueHD/DTS-HD/Opus, ASS/SSA + PGS subs, ClearKey CENC single- & multi-key DASH/MP4 (`demuxer-lavf-o`), `ao=pcm` 16 kHz mono spot extract, HTTPS TLS 1.3 (SChannel / SecureTransport). Measure raw & compressed bytes against budgets (`<=30 MiB` raw / `<=11 MB` comp Win; `<=22 MiB` raw / `<=8 MB` comp macOS arm64).
6. **Stack A Idle Baseline Measurement** -> verify: Measure empty+Home-shell Tauri v2 RSS (all OS subprocesses summed!) and cold start to first interactive paint on Win/macOS/Linux reference laptops (16 GB RAM, NVMe). Compare honestly against `<=110 MB` idle / `<=450 ms` cold start target and `<=160 MB` / `<=750 ms` hard gate.
7. **Legal & Upstream Pre-Flight (`P0-12`, `P1-19`)** -> verify: Written determination on `nuvio_engine` wrapper license/redistribution rights (if blocked -> slot `librqbit` spike immediately!). Probe upstream Supabase staging/account (non-destructive read) for `"p_device_type": "desktop"` tolerance; default to preserving `"mobile"` if rejected/unconfirmed.
8. **Asset Cleanup Inventory** -> verify: Script verifies deduplication savings (`~342 KB` dups/dead files, `~408 KB` `values-iw`/`values-in`, 6 corrupt `.icns` flagged for regeneration).

**Phase 0 Exit — Explicit Go/No-Go Pivot Gate (Stack A -> Stack C Qt 6 QML):**

| Metric / Condition | Stay on **Stack A** (Tauri v2 + SolidJS) | **Pivot to Stack C** (`CXX-Qt` + Qt 6.8/6.9+ QML `QRhi`) |
| :--- | :--- | :--- |
| Linux Wayland + NVIDIA + Intel/AMD | Tier 1 works cleanly **OR** Tier 2 XComposite fallback is tear-free, crash-free across 50 player cycles, `<=12%` CPU at 4K60, accepted by maintainer | Tier 1 fails broadly with unfixable `Error 71`/black corners **AND** Tier 2 fails stability/UX/CPU checks |
| Single-WebView Idle RSS (all subprocesses) | `<=110 MB` target (or `<=160 MB` if maintainer ratifies `b1` budget trade-off) | Unexplained `>180 MB` idle baseline on Win/macOS even with empty SolidJS shell |
| Cold Start (warm OS cache) | `<=450 ms` target (or `<=750 ms` if ratified) | `>1,000 ms` on reference NVMe laptop |
| Custom `libmpv` Size (Win / macOS arm64) | Raw `<=32 MiB` / `<=22 MiB` (compressed `<=12 MB` / `<=8 MB`), ClearKey + RTX VSR pass | *(Applies to both stacks — if `libplacebo`+shader compiler exceeds cap, test `vo=gpu` D3D11 tradeoff vs raising MSI budget explicitly)* |
| `nuvio_engine` Wrapper License | Redistribution confirmed (GPLv3-compatible notice attached) | Closed/incompatible -> switch P2P engine to **`librqbit`** (timeboxed 3-day BTv2/206-Range/RAM-cap check) |

*(If pivoting to Stack C: Rust core, DB, sync, scrapers, AutoSync, AudioSync, Watch Party, and CI `libmpv` build remain 100% unchanged. Replace SolidJS UI + `player-ui/` with QML + `MultiEffect` + `lottietoqml` + `LayoutMirroring` + 3-API `QQuickRhiItem`, adding ~4–6 person-weeks.)*

---

### Phase 1 — Core Workspace, Design System, Shell, Windowing, i18n & Input Engine
**Goal:** Production Tauri v2 + Rust workspace + SolidJS UI foundation with 1:1 visual tokens, all 13 palettes + AMOLED + `CUSTOM`, 32-locale RTL-capable i18n, custom OS chrome, single-instance deep links, tray, gamepad + WAV SFX, SQLite + OS keyring + `.properties` legacy importer.  
**Effort:** Solo `3–4 wk` | Team `1.5–2 wk` | **Dependencies:** Phase 0 Go decision.

**Deliverables & `step -> verify: check` Gates:**
1. **Cargo/Vite Workspace & Build Config** (`crates/core`, `crates/mpv`, `crates/plugins`, `src-tauri`, `ui/`) -> verify: `cargo check --workspace` + `pnpm build` pass on Win/macOS/Linux; `AppFeaturePolicy` + `AppVersionPolicy` compile cleanly; generated runtime config module supports env/`.env` secrets without committing keys.
2. **Design System Tokens & 13 Palettes + AMOLED + `CUSTOM`** (dark-only, `JetBrains Sans` 400/600/700, `NuvioDesktopFontScale = 1.08`, `desktopUiScaleForWindow(w,h) = clamp(min(w/1280,h/820), 1.0, 1.18)`, `SurfaceEdge` 1dp gradient, `CardDepthEffect`, 4 blur radii `14/24/36/56px`, Perlin 17-stop `featherArtwork`, `ProfileMeshBackground`, `JellyNavigationBar` damped springs, `NuvioScreen`, `Dialog`, `BottomSheet` 28dp, `Menu`, `Chip` 8dp, `ToastHost`, `FloatingPrompt` 15s, `PosterZoomActionOverlay` + ash disintegration, skeleton/shimmer paused when inactive, loading arc, 1 template SVG/JSON Lottie splash tinted for all 7 colorways) -> verify: Visual snapshot diff passes across `WHITE`, `GOLD`, `CUSTOM` (solid + 3-stop gradient), AMOLED `#000000` bg-only check, and scale factors `1.0x`/`1.08x`/`1.18x`.
3. **Asset Pipeline & Valid Icons (`P1-02`, P2 cleanup)** -> verify: Single source of truth for 7 transparent icon colorways; build script outputs valid multi-size `.ico`, valid big-endian `.icns` (all 7 incl. `GOLD`!), and `.png`; automated validator rejects LE-corrupt `.icns`, duplicate SHA-256s, and drops dead assets (`compose-multiplatform.xml`, `trailer_play_button.svg`, `app_logo_wordmark.png`, `sidebar_{home,settings}.xml`, 52 redundant DPI badge PNGs). Rating badges = 13 SVGs/`@3x` WebP.
4. **32-Locale i18n Compiler + Root RTL Fix (`P1-01`, `P1-21`, `P1-22`)** -> verify: Build script compiles XMLs (dropping `values-iw`/`values-in`, merging `values-ta` 32 XMLs, mapping `iw->he`, `in->id`) into compact per-locale binary/JSON (`en` always bundled ~60 KB gz; lazy-load active locale). Zero `runBlocking` lookups (sync in-memory table). Switching to `ar`/`he`/`ur` sets `<html dir="rtl">` live with zero restart, while player timeline/controls/gestures remain pinned `dir="ltr"`. Test Tamil (`ta`), Bengali (`bn`), `zh-Hant`, `ja` glyph shaping.
5. **Navigation Shell & Routing Scaffold** (all 26 `AppRoute` stubs, 4 retained tabs `Home`/`Search`/`Library`/`Settings` with unmounted/inactive suspension, `DesktopHoverSidebar` `68<->192dp` + `TopBar` `112dp` fallback `<768dp`, `NavBarStyle` `adaptive`/`expanded`/`compact`, `drawsUnderVerticalBar`, unified LIFO Escape/mouse-Back stack with `300ms` debounce, `StreamRoute` 160ms fade) -> verify: Automated route test opens/pops all 26 routes with dispose callbacks firing exactly once and double-pop guards verified; profile-switch resets tab state cleanly.
6. **OS Windowing, Chrome, Tray, Fullscreen & Bounds** (`1280×820` default, `minimumSize = 800×520` [`P1-15`], `MinUsableSize = 200f` + center-in-screen validation, Windows multi-monitor `maximizedBounds` fix, DWM dark chrome `#0D0D0D`/`#F5F7F8`, Windows emulated borderless fullscreen `-1px` nudge, macOS `fullWindowContent`/`transparentTitleBar`/traffic-light `28dp` inset/`MacosAppMenuBar` `Cmd+W`/`Cmd+M`/titlebar double-click honoring `AppleActionOnDoubleClick`, Linux `StartupWMClass`, system tray on Win/Mac/Linux [`P1-15`], `GOLD` icon no longer disables `closeToTray` [`P1-02`], Linux `.desktop` icon updater [`P1-27`]) -> verify: Manual/automated multi-monitor save/restore test (rejects `1×38` sliver + offscreen coords), `F11`/`Ctrl+Cmd+F` round-trip preserves prior maximized/floating state, `closeToTray` works on all 7 icon colorways.
7. **Single-Instance Lock, IPC & Deep Links (`P1-04`)** -> verify: `tauri-plugin-single-instance` forwards `nuvio://` and `stremio://` CLI/OS URI launches to running instance; Windows installer script registers `HKCU\Software\Classes\{nuvio,stremio}`, macOS `Info.plist`, Linux `.desktop` `x-scheme-handler/*`. Automated parser tests cover all `parseAppDeepLink` variants (`AddonInstall`, `Meta`, `Downloads`, `Party`, `auth` return null, `https://` filtered except party).
8. **Input Engine, Spatial Focus & Audio SFX** (dual mode: `isNavigationActive` hides cursor + dims siblings `0.82f` + shows focus/halo ring; `isControllerActive` adds Xbox `ControllerHintToolbar`; `gilrs` hotplug multi-pad polling `8ms` active / `250ms` idle, hysteresis `0.50/0.32`, triggers `0.55`, repeat `320ms/105ms`, foreground release gate; spatial focus on `Tabs`/`Catalog`/`FolderDetail`/`EntityBrowse` + overlays, native DOM focus elsewhere; global shortcuts `Ctrl/Cmd+K`, `Ctrl/Cmd+B`, `Ctrl+Tab`, `Shift+F10`, arrows; `MiddleClickAutoscroll` Blink curve, `SecondaryClick`, custom `6dp` contrast scrollbar, Linux X11 button 4/5/6 remap, Win touch scroll; `rodio`/`cpal` plays 3 mono 44.1 kHz WAVs at `-15 dB` w/ `60ms` debounce + PCM synth fallback) -> verify: Unit tests for `gilrs` hysteresis/repeat/foreground-gate + spatial focus transitions; manual test w/ Xbox/DualSense + keyboard + mouse wheel/middle-click/right-click.
9. **SQLite Storage, OS Keyring, Content-Addressed Cache & Legacy `.properties` Importer (`P0-01`, `P0-02`, `P1-25`)** -> verify: Bundled `rusqlite` (WAL mode, profile-scoped tables matching all `nuvio_*` stores), `keyring` (Win DPAPI/CredMan, macOS Keychain, Linux SecretService w/ encrypted-file fallback only if headless keyring absent), versioned `cacheDir` pruning (`<sha256-24>/`, traversal guard). One-shot importer reads existing NuvioDesktop `%APPDATA%\Nuvio\*.properties` (+ `java.util.prefs` if opted) into SQLite + keyring without mutating reference files. `wipe()` clears SQLite + keyring + `cacheDir` + temp dirs completely. Verify via test that **zero plaintext tokens/API keys/passwords appear anywhere on disk** after save/restart.

**Exit Criteria:** App boots `<450 ms` (or ratified Phase 0 gate) into dark themed shell, switches all 13 palettes + 32 locales (live RTL flip), accepts single-instance `nuvio://` deep links, navigates via keyboard + gamepad with WAV SFX, zero plaintext secrets on disk.

---

### Phase 2 — Auth, Profiles, Cloud Sync & Metadata Engine
**Goal:** 100% Supabase wire compatibility (50+ RPCs, fallback URL, rate-limit cooldown, Phoenix WS heartbeat), 6-profile system + offline PIN, `SyncManager`, TMDB (with `P0-09`/`P1-16` fixes), MDBList (8 rating sources + OAuth + batch coalescing), SeriesGraph (with `P1-09` fix).  
**Effort:** Solo `2.5–3.5 wk` | Team `1.5–2 wk` | **Dependencies:** Phase 1.

**Deliverables & `step -> verify: check` Gates:**
1. **Network Layer & Supabase Client** (`reqwest` `rustls`, IPv4-first DNS sorter, `BackendRateLimit` global `429`/`503+Retry-After` cooldown, fallback URL rewrite **suppressed** during cooldown, safe-read retry whitelist max 1 retry, `NetworkStatus` gstatic/cloudflare + `/rest/v1/` probes, `/.well-known/nuvio` custom server discovery v1 refusing official hosts, `tokio-tungstenite` Realtime socket replaying unanswered Phoenix heartbeat) -> verify: Golden HTTP mock tests assert cooldown suppresses fallback rewrite, non-read RPCs never retry, discovery rejects userinfo/query/official host, WS reconnect replays exact heartbeat `ref`.
2. **Auth State Machine, Device-Link + QR & Device Registration (`P0-02`, `P1-23`)** (email/password min 6 chars, local-only anonymous UUID mode skipping cloud RPCs, device-link `start_device_login_session` -> poll `2..10s` max 120/3 consecutive fails -> `tv-logins-exchange` Edge Fn + **optional QR bitmap renderer** for `verification_uri_complete` [`P1-23`], `AuthSessionErrors` invalid-vs-transient refresh logic, `register_current_device` every `15 min` monotonic, `delete-account` behind `AppFeaturePolicy`) -> verify: Golden mock tests for login/refresh/401-wipe/transient-keep/device-link expiry/server-switch clearing keyring + resetting client.
3. **Multi-Profile System, Avatars, Backgrounds & Offline PIN** (`MAX_PROFILES = 6`, `sync_pull_profiles`/`sync_push_profiles`/`sync_delete_profile_data`, `usesPrimaryAddons`/`usesPrimaryPlugins` -> profile `1`, `get_avatar_catalog` + member avatars/backgrounds authenticated bucket download + 1-day signed URL cache, 4-digit PIN online RPCs + lockout countdown + offline salted SHA-256 `profile:<idx>:<salt>:<pin>`, `rememberLastProfileEnabled` routing, full ordered `switchToProfile` reset cascade + preload slot) -> verify: Unit tests verify PIN digest compatibility with NuvioDesktop, lockout propagation, `skipNextPushSignature` prevents echo push on profile switch, and zero cross-profile state bleed.
4. **`SyncManager` & All Cloud Sync Services (`P0-14`, `P0-06`)** (serial Phase 1: `ProfileSettings` v4 w/ typed JSON envelopes + `ProfileSettingsCredentialPolicy` stripping -> `ProviderCredentials` [guard empty remote pull against accidental wipe! `P0-14`] -> `Addons` -> `Plugins` [add anon guard, `500ms` debounce, `p_origin_client_id` w/ `PGRST202` fallback! `P0-06`]; parallel Phase 2: `Library` 500-batch, `ActiveWatchSource`, `Collections` `1500ms` debounce + unknown-field preserver, `HomeCatalogSettings` `home_catalog_shared`, `MediaServers` + `RefusedServerTypes` 24h backoff; `CalendarSync` 100-batch + 120s overlap; `ProfileSyncRequestGate` coalescing; `2.5s` foreground delay / `2 min` activity min / `15 min` periodic pull; delta dirty-key persistence) -> verify: Golden JSON tests round-trip `MobileProfileSettingsBlob` v4, all 50+ RPC parameter names/types, credential stripping, and dirty-key conflict tolerance (`1,000 ms`).
5. **TMDB Service & Enrichment (`P0-09`, `P1-16`)** (all 20+ endpoints in `a3` §8.2, 12 toggles, CJK fallback, 37-region age rating map, addon `released` date preservation, writers rule, **thread-safe bounded LRU + TTL caches** replacing all 7 unsynchronized unbounded maps [`P0-09`], **bounded concurrency + HTTP `429`/`Retry-After` + 5xx exponential backoff** [`P1-16`]) -> verify: Concurrent stress test (50 parallel lookups, zero data race under `loom`/TSan/runtime checks, bounded cache size <= cap, `429` triggers exact backoff).
6. **MDBList Service, Ratings Batch Coalescer & OAuth** (API key + OAuth device flow locked to `https://mdblist.com:443`, `50ms` / `200`-ID batch coalescing, 8 rating sources + RT `certified-fresh`/`certified-hot` keyword parsing, global `Mutex`, `Retry-After`/`X-RateLimit-*` blocking, 5xx retry max 3, `order=asc`/`desc` reversal verification) -> verify: Golden tests assert 250 concurrent rating requests coalesce into 200+50 batches, RT badge tiers exact, `429` sets `blockedUntil`.
7. **SeriesGraph Episode Ratings (`P1-09`)** (`GET /api/shows/{tmdbId}/season-ratings`, 30m TTL, in-flight dedup, `alignEpisodeRatings` direct/positional/air-date `±1d` alignment, **add `imdbId` -> `tmdbId` resolution fallback** so ratings work even when TMDB enrichment toggle is off) -> verify: Golden test covers anime season mismatch alignment and `imdbId`-only fallback.

**Exit Criteria:** Full sign-in (email + device-link + anonymous), profile switch/PIN, bidirectional cloud sync against golden mock + test Supabase account, and zero-race metadata/ratings enrichment green.

---

### Phase 3 — Discovery, Home, Catalog, Search, Details, Library, Collections, Calendar & Shuffle
**Goal:** Build 100% of browse/discovery/library UI across all 26 routes (player/streams stubs connect in Phases 4–5).  
**Effort:** Solo `5–6.5 wk` | Team `2.5–3.5 wk` | **Dependencies:** Phase 2.

**Deliverables & `step -> verify: check` Gates:**
1. **Home Screen & Hero Carousel** (desktop `LazyLayoutCacheWindow` + `4ms`/frame prefetch scheduler, offline recovery auto-refresh, skeleton hero + 3 rows, hero carousel max `8` items from `2` catalog / `6×8` collection sources w/ deterministic seed + `keepHeroItems`, infinite swipe `0.16f`/`300f`, **`8,000 ms` auto-rotate pausing on trailer/drag/scroll/`index>0`**, `ultrawide` height interpolation `460..640dp`, parallax `0.055/0.18`, `original/` backdrop, `Normal`/`Cinematic`/`DominantColor` 42% blend, `400ms` meta debounce + 5s MDBList, **1 CTA pill `View Details`** + mute/fullscreen, **inline muted trailer preview slot** `800ms` settle / 30m cache [player surface wired in Phase 5]) -> verify: Snapshot tests at `1280×820`, `1920×1080`, `2560×1080`, `768×820`; unit tests verify pause conditions & deterministic shuffle seed.
2. **Continue Watching, Upcoming, Premieres & `completeDesktopRows`** (`300` max recent, `32` initial next-up, `4` concurrent, `400ms` publish interval, `3` retries, `0.995` hide rule, `DEFAULT`/`SPLIT_UPCOMING`/`STREAMING_STYLE`, Simkl rewatch override, `7d` premiere window + `6h` recheck, shuffle badge, `Card`/`Wide`/`Poster` 3 styles w/ `18dp` spoiler blur & status badges, `DisintegratingContainer`, `HOME_CATALOG_FETCH_BATCH_SIZE=4`, **`DESKTOP_HOME_ROW_ITEM_LIMIT=64` / `MAX_PAGES=4` via `completeDesktopRows`**, `enforcePinnedCollectionsAtTop`, `FollowAddonsOrder` block drag, FNV-1a 64-bit invariant cache key, `HideUnreleased` filter, `80ms`/`60ms` settle prefetch w/ 200-key LRU) -> verify: Unit tests for `completeDesktopRows` non-shrinking merge, pinned collection immovability, premiere dedup, and 3 CW sort modes.
3. **Poster Cards & `420dp` Desktop Hover Preview Popup** (`0.675`/`1`/`16:9` shelves, `0.68`/`1`/`1.78` grids, watched + library badges, `HoverPreview` popup width `420dp`, `500..5000ms` delay def `2000ms`, `120ms` exit grace, `260ms`/`170ms` anim, immediate dismiss on scroll/controller/zoom-overlay, `1000ms` hover trailer debounce [wired in Phase 5], `View Details` / `Mark Watched` / `Add-Remove Library` w/ tracking removal confirmation, `PosterZoomActionOverlay`) -> verify: Visual snapshot + interaction test for delayed open, immediate scroll close, and controller suppression.
4. **Catalog Screen & Search/Discover** (`CatalogTarget`: `Addon`/`Library`/`Server`/`CollectionSource`, `100`/page, `DUPLICATE_CATALOG_PAGE_ADVANCE_LIMIT=3`, RFC-3986 extra segment order `search&genre&skip`, `FixedSize` desktop grid, infinite scroll `max(18, cols*3)`, scroll position LRU restore; `SearchScreen` blank = Discover 3 dropdown chips Type/Catalog/Genre only, non-blank = `350ms` debounce streaming parallel results across addon `search` catalogs + `ServerCatalog.searchTargets()` only [no TMDB/people/collection search], `MAX_RECENT_SEARCHES=10` min len `2`, `Ctrl/Cmd+K` focus) -> verify: Unit tests for duplicate-page loop guard, RFC-3986 encoding, incremental streaming merge, and recent-search dedup.
5. **Details, Person Detail & Entity Browse (`P1-03`)** (`>=1000dp` desktop `660dp` hero, `DominantColor` def / `Cinematic` / `Normal`, year line, 8 rating badges w/ RT `CERTIFIED_FRESH`/`VERIFIED_HOT`, personal `RatingChip` twirl+spring, expandable `...` menu w/ pinned Shuffle, `400ms` tooltip, **all 10 configurable sections** [`ACTIONS`, `OVERVIEW`, `EPISODES`, `PRODUCTION`, `CAST`, `COMMENTS`, `TRAILERS`, `DETAILS`, `COLLECTION` movies-only, `MORE_LIKE_THIS` Simkl->Trakt->TMDB], drag reorder + `tabGroup` 1..3, Series multi-addon episode merge, `SeasonViewMode` Posters/Text, `Horizontal`/`List` episode cards, `18dp` spoiler blur, bulk mark-previous/season watched, `UNAVAILABLE` badge, anime `imdbSeason`/`imdbEpisode`, `PersonDetail` `392dp` sidebar **using live `todayIsoDate()` instead of hardcoded `2026-04-03` [`P1-03`]**, `TmdbEntityBrowse` `392dp` sidebar w/ `vote_count>=200`, `Manual stream pick` long-press/right-click) -> verify: Golden test for `MetaDetails` merge + `PersonDetail` age calc; snapshot tests for all 10 sections & tabbed mode.
6. **Library Screen** (`Saved`/`Cloud`/`Servers`, `HORIZONTAL` 18-cap vs `VERTICAL` grid, `All` + 5 status tabs `WATCHING`/`PLAN_TO_WATCH`/`ON_HOLD`/`COMPLETED`/`DROPPED`, `1500ms` auto-status transitions, provider-specific sort options, cross-dimensional faceted filters `Genre`/`Year`/`Watched`, custom list editor `PRIVATE`/`PUBLIC`/`LINK`/`FRIENDS`, disintegration removal) -> verify: Unit tests for auto-status rules (`+1ms` tiebreak, series-only tabs) + faceted filter counts.
7. **Collections & Folder Detail** (data model w/ `pinToTop`, `TABBED_GRID`/`ROWS`/`FOLLOW_LAYOUT`, `showAllTab`, TMDB presets + 18 Discover filters + company/collection/keyword search, Trakt public lists import/search/sort, **JSON copy/export & paste/import w/ `validateImportModel` + `CollectionJsonPreserver`**, `FolderDetail` `28dp` blurred cover + round-robin `All` tab) -> verify: Golden round-trip test for JSON export/import preserving unknown fields; unit test for `pinToTop` enforcement.
8. **TV Calendar** (series-only, max `150` targets + `50` premiere candidates, `60` eps/show, `62d` past / `60d` stale, `3h`/`2d`/`7d`/`14d`/`30d` refresh policy, `30m->24h` backoff, `MONTH` 42-cell grid + `320dp` day panel & `AGENDA` `today-7..+120d`, `EpisodeReleaseDateParser` plain-date/zoned/naive timezone rules, spoiler blur, `Premiere`/`New Season` badges; desktop OS alerts remain off unless `P1-23` enabled) -> verify: Unit tests across UTC/DST timezone offsets (plain ISO never shifts day!) + calendar target priority order.
9. **Episode Shuffle Bag** (per-show `DETAIL`/`HOME`/`PLAYBACK`, `96`-entry LRU non-repeating bag, `includeWatched` toggle, excludes future/unaired/specials/current, `EpisodeShuffleSheet` preview w/ spoiler blur, pins Shuffle button on Details & `ShuffleBadge` on Home CW) -> verify: Unit test asserts zero immediate repeat over 5 full bag cycles.

**Exit Criteria:** All discovery/library/collection/calendar/shuffle screens interactive end-to-end with golden data; visual snapshots pass desktop scales, ultrawide, narrow TopBar, and RTL.

---

### Phase 4 — Content Sources: Stremio Addons, QuickJS Plugin Sandbox, Stream Parsers/Ranking & Debrid
**Goal:** Complete addon + JS scraper + stream aggregation + badge + auto-play + Debrid ecosystem with all security/correctness fixes (`P0-04`, `P0-05`, `P0-06`, `P1-18`, `P1-24`).  
**Effort:** Solo `3.5–4.5 wk` | Team `2–2.5 wk` | **Dependencies:** Phase 1 (can run parallel with Phase 3).

**Deliverables & `step -> verify: check` Gates:**
1. **Stremio Addon Protocol** (manifest parser, relative logo resolution, `stremio://` normalization + verbatim `?query` forwarding + strict RFC-3986 encoding, `supportsResource`, secondary-profile `usesPrimaryAddons` guard, **`TrackingAddonConsentDialog`** gating `player`/`library` resources w/ `100`-ID chunking & `srv1:*` skip, `/configure` external link, `StreamParser` forcing `notWebReady=true` when `proxyHeaders!=null`, ClearKey hex normalization w/ secret-safe logging, `AddonRefreshJobs` single-flight, `subtitle` alias + `"tv"->"series"`) -> verify: Golden manifest/catalog/stream/subtitle/tracking tests + unit test verifying ClearKeys never appear in logs.
2. **QuickJS (`rquickjs` / `quickjs-ng`) Runtime & Hardened Sandbox (`P0-04`, `P0-05`, `P0-06`, `P1-18`)** (bytecode-cached `polyfill.js`/`call.js`/`settings-call.js`, `MAX_CONCURRENT_PLUGINS=10`, `60s` timeout, search pause gate, **real `memoryLimit` (64 MiB), `maxStackSize`, CPU interrupt handler** [`P0-05`], **SSRF guard blocking private/loopback/link-local/CGNAT IPs** unless explicit opt-in [`P0-05`], **per-plugin permission gate on `TMDB_API_KEY`** [`P0-05`], **raw `Vec<u8>` `bodyBytes` before charset decode** fixing `fetch().arrayBuffer()` [`P0-04`], **`AbortSignal` wired to `reqwest` cancellation** [`P1-18`], **fixed `cheerio` via `scraper`** [`parent()`, direct `children()`, `filter(selector)`] [`P1-18`], **multi-value `URLSearchParams.getAll()`** [`P1-18`], `CryptoJS` incl. OpenSSL `Salted__` EVP_KDF MD5, WebCrypto `crypto.subtle` AES-CBC/GCM/HMAC/PBKDF2/RSA/ECDSA, `require()` aliases, `getStreams(tmdbId, mediaType, season, episode)` + `onSettings()`, `testScraper` Matrix `603`, **`isPassword` masked in UI** [`P0-06`], remove dead `WasmBridge` stub) -> verify: Security + parity suite runs infinite-loop script (killed cleanly), SSRF loopback probe (blocked), binary PNG `fetch().arrayBuffer()` (byte-exact), `cheerio` traversal specs, CryptoJS OpenSSL Salted__ vector, WebCrypto vectors, real-world sample JS scrapers.
3. **Stream Aggregation, Dual Parsers, Template DSL, Regex Badges & Auto-Play** (`StreamSearchSessions` 12-LRU / 15m TTL / profile+source key, embedded-streams short-circuit, `orderAddonStreams` group order, **both distinct parsers**: `DebridStreamMetadata` decimal **GB** `1e9` + title-stripping language detection vs `StreamReleaseParser` binary **GiB** `2^30` + repost-tag cleanup, `DebridStreamPreferences` limits/required/excluded/preferred/multi-key sort, `DebridStreamTemplateEngine` `{cond["a"||"b"]}` + `::and::`/`::or::` + transforms, **3 imported JSON badge packs** + `1024`-entry LRU + `DeferredStreamBadges` batch 8, `StreamLinkCache` w/ `{indexer-key:<id>}` placeholder & credential redaction, `BingeGroupCache` + `FilenameEpisodeMatcher`, `StreamAutoPlaySelector` **preserving negative-lookahead alternation quirk via `fancy-regex`** + `MANUAL`/`FIRST_STREAM`/`REGEX_MATCH` + `0..30s`/`∞=60s` timeout + fallback) -> verify: Golden corpus of 100+ tricky release names verifying GB vs GiB parity, template DSL matrix, badge pack matching, binge-group rewrite, and lookahead exclusion regex.
4. **Debrid Integrations & Cloud Library** (**TorBox** device auth + `checkcached` w/ alternative-hash alias re-query + `createtorrent`/`mylist`/`requestdl` + 3-endpoint cloud library w/ `16 MiB` limit-halving retry; **Premiumize** device auth + `cache/check` + `directdl` + folder-grouped cloud library; **Real-Debrid** hidden `visibleInUi=false` API-key `clientResolve` w/ `finally` delete cleanup; strict `singleOrNull()` `DebridFileSelectors`; `15m` resolve cache; `DirectDebridStreamPreparer` `6/min`, `30/hr` budget; `StreamsTabletLayout` `56px` `0.66x` frosted UI + virtualized rows `116px` + `720px` overscan) -> verify: Golden HTTP mock tests for all 3 providers incl. TorBox alias re-query, 16 MiB halving, ambiguous file rejection (`null`), and rate-limit sliding window.
5. **YouTube `ytId` Resolver Integration** -> verify: Delegates `ytId` streams to Phase 5 InnerTube extractor (fallback external link if in-app disabled).

**Exit Criteria:** Scrapers run sandboxed with zero SSRF/hang/binary bugs; stream parsing/ranking/badges/auto-play/debrid match reference golden vectors 1:1.

---

### Phase 5 — Embedded `libmpv` Video Player, Unified OSD, PiP, External Players & Trailers
**Goal:** Full desktop video player parity with unified Rust `libmpv` controller (killing all 7 Linux parity gaps + macOS `CAOpenGLLayer` + `controls.js` dup bug + `%23%408` typo + missing `audio-delay`/amp/night-mode/screenshot/frame-step/deinterlace/`secondary-sid`/stats).  
**Effort:** Solo `4–5.5 wk` | Team `2.5–3 wk` | **Dependencies:** Phase 0, Phase 3, Phase 4.

**Deliverables & `step -> verify: check` Gates:**
1. **Unified Cross-Platform Rust `libmpv` Controller (`P1-10`, `P1-11`, `P1-12`, `P1-13`, `P1-14`)** (dynamic `libloading` on Win / `@rpath` on Mac / system on Lin, `setlocale(LC_NUMERIC,"C")` before `mpv_create()`, identical options across Win/Mac/Lin: `config=no`, `osc=no`, `keep-open=yes`, `demuxer-max-bytes=150MiB`, `demuxer-max-back-bytes=50MiB`, **`reconnect_on_http_error=408,429,500,502,503,504`** [`P1-12`], `absolute+exact` seek, clamped `0.25..4.0` speed, full external-sub clear loop, unified codec display names [`P1-11`], `edl://` separate audio, ClearKey `%n%` `demuxer-lavf-o` never logged, Chrome 133 -> single `NuvioPlayer/1.0` retry on `403`/`428` w/ 64-host cache, macOS Metal `vo=gpu-next` + `CAEDRMetadata` + `avfoundation` `ao-volume` split + flush seek on `|Δspeed|>=0.25` [`P1-10`], Windows `d3d11vpp` RTX VSR/True HDR + UMA `profile=fast`, handle **both** `mpvEndFileError` & `mpvEndFileAudioError` inline [`P1-13`], **wire `audio-delay`, `af=volume` amp (dB), `dynaudnorm` night mode, `centerMix`, `secondary-sid` dual subs, `deinterlace`, `screenshot`, `frame-step`/`frame-back-step`, arbitrary zoom/pan, stats overlay** [`P1-14`]) -> verify: Integration test suite executes all commands across OS backends; ClearKey + `403` UA-fallback + Linux `seekTo` exactness tests pass.
2. **Unified SolidJS `player-ui` Port (`P0-10`)** (port `controls.html/css/js`, `party.css/js`, `loading-indicator.js`, replace 165-field JSON strings w/ typed Tauri Channels, **delete duplicate `nuvioNativeViewportChanged`/`nuvioNativeResizeEnded` overwrite** [`P0-10`], pin `dir="ltr"` on timeline/controls, keep opening artwork/logo fill, buffering arc, `5,000ms` pause metadata overlay, 5-warning parental guide overlay via `api.tiffara.com`, `3,500ms` auto-hide chrome, elapsed/remaining toggle, toasts, **all 67 action handlers & keyboard/mouse/thumb-button shortcuts**, `hold-to-speed >=220ms`, virtualized `#sourceModal`, 2-view `#episodesModal`, `#chaptersModal` ticks + `#submitIntroModal` + `StreamInfo` 4-section modal + optional stats panel) -> verify: Automated E2E interaction test asserts all 67 actions fire typed IPC commands, keyboard shortcuts match `a2` §5.6, and duplicate resize hook regression cannot recur.
3. **Chapters, Skip Providers & Up-Next / Still Watching** (mpv chapter reader, `ChapterSkipIntervals` regex guards, **IntroDB** `GET /segments` + `POST /submit`, **AniSkip** v2, **Anime-Skip** GraphQL, Simkl ID resolver, series vs movie merge priority, `10s` auto-hide skip prompt, `PlayerNextEpisodeRules` outro/post-credits/threshold `%` `97..100` or `0..3.5 min`, swipe-right dismiss `>8px`, `PlayerStillWatching` `2..6` def `3` w/ `60s` countdown) -> verify: Golden merge tests (series vs movie, post-credits scene protection, IntroDB validation).
4. **Subtitles: 3-Rail Panel, Styling, Fonts, Online Fetch & Delay** (ASS/SSA override matrix verbatim from `a2` §5.5, `sub-font-size`/`pos`/colors/outline/bold/shadow/blur/SDH, `.ttf`/`.otf` importer reading OpenType `name` ID 16/1, **OpenSubtitles 64-bit hash** via `HEAD` + two 64 KiB `Range` reads, `SubtitleCharsetDetector` + **Ktuvit double-encoded Hebrew repair**, manual delay `±100ms` clamped `±60s` cancelling AutoSync, manual cue-capture UI) -> verify: Golden tests for OpenSubtitles hash, Hebrew mojibake repair, and ASS override mapping.
5. **External Players & Live Monitors (`P1-26`)** (discovery: Win registry `RegisteredApplications`/`UserChoice`, macOS `NSWorkspace`, Linux `gio-2.0` + `mpv`/`VLC`/`iina-cli` + custom picker; CLI arg builders w/ headers/subs; **live tracking**: `mpv`/`IINA` JSON `observe_property` over Win Named Pipe / POSIX Unix socket, `VLC` Lua CLI telnet/console `500ms` poll; `ExternalPlaybackTracker` `10s` local save + seek detection + scrobble; block ClearKey; optional loopback header proxy only if generic external player forwarding demanded [`P1-26`]) -> verify: Mock IPC pipe/telnet tests verify progress/seek/pause/EOF detection & ClearKey blocking.
6. **Picture-in-Picture (Win / macOS / Linux [`P1-15`])** (borderless always-on-top floating window `min 320×180`, default width `480`, bottom-right `24px` inset, Win `WM_NCHITTEST`/`WM_SIZING` aspect-lock + DWM round corners, macOS `NSEvent` aspect-diagonal drag + `visibleFrame` clamp, Linux floating PiP window on Tier 1/X11, `#pipLockButton` click/drag lock, zero surface peer loss on reparent) -> verify: Manual/automated PiP toggle, lock, aspect-locked resize, and Esc/restore across OSes.
7. **InnerTube Trailer Extractor & Hybrid Inline Preview Surface** (3-client priority `visionos`->`android`->`ios`, `10m` cache, `30s`/`20s` timeouts, **Windows IPv6-aligned DNS** + `googlevideo.com` `mn` alternate-host `Range` probe race, hybrid `<video muted playsinline>` for muxed H.264/MP4/HLS + lightweight headless `libmpv` `sw`/`bgr0` -> WebGL/2D `<canvas>` max 1 instance for separate-stream/VP9/AV1/headers, `LetterboxDetector` `64×120` zoom crop, wire into Home Hero `800ms` + Hover Preview `1000ms` + Details Hero + `TrailerPlayerPopup`) -> verify: Integration tests for `mn` alternate-host builder, `LetterboxDetector` bar math, and clean teardown on hover-out (zero leaked `libmpv` instances over 20 hovers).

**Exit Criteria:** Direct HTTP/HLS/DASH/ClearKey 4K HDR plays smoothly across Win/macOS/Linux with full OSD, subtitles, chapters/skip, external player tracking, PiP, and hero/hover trailers.

---

### Phase 6 — Advanced Media Engines: P2P (`nuvio_engine`), Usenet (`nuvio-usenet`), Media Servers & Downloads
**Goal:** Wire direct Rust FFI to `nuvio_engine` (`lipo` split), lazy-downloaded `nuvio-usenet` sidecar + native Newznab/RE2 ranker, 4 media servers (fixing `P1-07`), and resumable downloads (fixing `P1-08`, `P1-20`).  
**Effort:** Solo `3.5–4.5 wk` | Team `2–2.5 wk` | **Dependencies:** Phase 4, Phase 5.

**Deliverables & `step -> verify: check` Gates:**
1. **P2P Engine — Direct Rust FFI to `nuvio_engine` (`P0-12`, `P1-24`)** (`libloading` thin Rust crate binding all 26 `nuvio_engine_*` C ABI exports, **zero JVM/JNA**, **`lipo -thin arm64` / `x86_64` splitting `15.98 MiB` macOS fat dylib to `~8 MiB`**, optional lazy download on `P2pConsentDialog` accept, **convert 32-char base32 `infoHash` -> 40-hex before magnet build** [`P1-24`], BTv1/BTv2 + 20 default trackers, `SOFT`/`BALANCED`/`FAST`, `Memory` `(RAM/8).clamp(128M,2G)` vs `Disk` `2/5/10 GiB`/`NONE`, `250ms` stats polling, `reclaimDiskCache(0)`, `NuvioStreamMode::DOWNLOAD`, clean shutdown hook, ship `libtorrent` BSD-3 + `OpenSSL` Apache-2.0 + wrapper notices [`P0-12`]) -> verify: Legal notice check + `file`/`lipo -info` proves single-arch macOS dylib; integration test streams legal public torrent into `libmpv`, seeks, checks stats, and reclaims cache to target. *(Contingency: swap behind `P2pBackend` trait to `librqbit` only if license blocked.)*
2. **Usenet Sidecar (`nuvio-usenet`) + Native Newznab/RE2 Host (`P0-13`)** (lazy-download SHA-256 + Ed25519 verified `nuvio-usenet` binary on first opt-in, stdin JSON bootstrap keeping pipe open to reap child on crash, `stderr` drained/redacted, CSPRNG 256-bit Bearer token on `127.0.0.1:0`, `POST /sessions` / `DELETE /sessions/<id>` / `GET /sessions/<id>/diagnostics`, `X-Usenet-Failure` 8 codes + `X-Usenet-Providers`, `96/144/224 MiB` profiles, `30s`/`120s` idle stop, `NewznabClient` + **anti-XXE XML parser rejecting `<!DOCTYPE`/`<!ENTITY` + `4 MiB` cap** [`P0-13`], `7d` caps cache, parallel ep + season pack w/ `2h` cache, quota/429 cooldowns, `UsenetFallback` `60s`/`30s`/`120s`, `UnplayableReleases` `2000` cap / `30d` fail / `14d` played / sibling hash, **native Rust `regex` linear-time ranker** matching RE2J guarantees w/ max 256 chars + 6 presets + 80 user rules, raw NNTP tester w/ private-net policy + TLS `HTTPS` hostname check + tuner) -> verify: Golden anti-XXE reject test, Newznab pagination/quota test, RE2 ranker preset corpus, fallback state-machine test, and sidecar reap-on-kill test.
3. **4 Media Servers (`P1-07`)** (Jellyfin `>=10.9`, Emby `>=4.7`, Plex v2 PIN + Home PIN + `/api/v2/resources`, Silo v2 device/password + profile PIN + 50% proactive refresh + refresh-token-only sync; `srv1:<connId>:<escId>`, **`PlexClient`/`SiloClient` report real OS (`Windows`/`macOS`/`Linux`) NOT `"Android"`, and `directPlayAll = true` on desktop `libmpv`** [`P1-07`]; `ServerMatcher` `6s`/`12s` + `2d` air-date drift; `ServerPlayback` `10s` progress / `5s` seek / `DROP_OLDEST` + `DIRECT_PLAY`->transcode fallback + burn-in subs; `ServerWatched` batch 6 + mirror; `RefusedServerTypes` 24h backoff; zero WebDAV/SMB/local) -> verify: Golden mock tests for all 4 auth/catalog/playback/watched flows asserting real OS UA and `directPlayAll=true`.
4. **Resumable Downloads (`P1-08`, `P1-20`)** (`reqwest` Range `bytes=<start>-` w/ `416`/mismatched-`206` restart + truncated-transfer reject, P2P `openDownloadStream` locked per `infoHash`, server `/Download` URLs, **reject `.m3u8`/`.mpd`/ClearKey**, **configurable concurrency cap default `3`** [`P1-20`], duplicate `logicalContentKey` replace, restart -> `Paused`, inner `10`-retry progress-resetting backoff + outer `3` attempts, `1s` progress / EMA speed, **FIX: call `DownloadSubtitles.prepare()` on desktop completion & delete `<video>.subtitles/` on remove/cancel/replace** [`P1-08`], offline auto-launch into `Library->Downloads`, local file+sidecar sub playback) -> verify: Integration tests simulate disconnect/resume, `416` restart, P2P dedup lock, concurrency cap `3`, completed `.subtitles/manifest.json` bundling, and zero orphan `.subtitles/` after delete.

**Exit Criteria:** P2P, Usenet (lazy-installed), all 4 media servers (direct-playing!), and offline downloads + bundled subtitles pass full integration & cleanup checks.

---

### Phase 7 — AutoSync V2, AudioSync (VAD/FFT/ASR) & Watch Party
**Goal:** Zero-drift subtitle synchronization (container + audio + ASR) and Supabase Realtime Watch Party parity (incl. ClearKey & server-token leak guard `P0-11`).  
**Effort:** Solo `4–5 wk` | Team `2–2.5 wk` | **Dependencies:** Phase 2, Phase 5.

**Deliverables & `step -> verify: check` Gates:**
1. **AutoSync V2 — Container Index & Alignment (`P1-24`)** (`reqwest` Range `512 KiB` head / `4 MiB` tail / `24 MiB` cap / `16` req / `7s` timeout / `2`-LRU / `120s` neg-cache, **MKV/WebM EBML parser** [`SeekHead` 4 hops, `Info`, `Tracks`, `Cues`, PGS/ASS/SSA], **MP4 `moov` sample-table parser**, `>=8` cues / `30s-45s` span, outlier consistency filter, defaults **`onStart=true`, `aggressive=true`, `tolerance=300ms`**, Stage 1 `500ms`/`100ms` delay preflight w/ exact gates `0.78`/`0.02`/`0.90`/`0.04`, Stage 2 affine `0.94..1.06` + **banded DP `BAND_RADIUS=28`** w/ `1:1..2:2` group costs + `±3` median anchor + post-DP refine + sparse forced fallback, `AutoSyncSubtitleTextRetimer` preserving SRT/VTT/ASS `[Fonts]`/`[Graphics]` verbatim, auto-cancel on manual delay/built-in/off/dispose) -> verify: Golden corpus (MKV + MP4 fixtures, 23.976<->25 fps drift, intro-cut offset, forced track, broken/timeout neg-cache behavior, ASS font-block byte-preservation).
2. **AudioSync — Headless `libmpv` PCM + Pure-Rust Silero VAD v5 + `rustfft` + Lazy `sherpa-onnx`** (off by default, `samplingMode=LOW|HIGH` hiding `OFF`; headless `libmpv` `ao=pcm` 16 kHz mono float spot reader refusing playlists & unseekable `>30s`; **pure-Rust Silero VAD v5** loading exact `487 KB` `silero_vad_v5_16k.bin` [`NSVAD16\0`, 256-pt STFT -> 4×Conv1d -> 128 LSTM -> 32ms chunks]; `DialogueSpotPlanner` skipping `3m`/`6m`; Layer 1 masked Pearson across **7 FPS ratios** w/ `rustfft` + **`DETECTOR_BIAS_MS=200.0`** + `AudioSyncTracker` provisional/confirmed gates; **lazy-downloaded SHA-256 + Ed25519 verified `sherpa-onnx` v1.13.8 shared lib + 74 MB int8 Zipformer ORT model** [single-arch only!]; Layer 2 `WordAnchorMatcher` + English `SubtitleBridge` w/ `opensubtitles-v3.strem.io` fallback; `250ms` retimer tick + `5m` failure toast; **note:** optionally expose live `libmpv` PCM tap later if desired) -> verify: Unit tests assert Silero VAD output matches reference Kotlin float outputs `<1e-3`, FFT Pearson peak matches exact offset across all 7 FPS ratios, and word-anchor lock passes golden transcript test; verify lazy pack downloads/verifies/removes cleanly.
3. **Watch Party — Realtime, NTP Clock, Drift Control, Chat & Security (`P0-11`)** (6-char alphabet `ABCDEFGHJKLMNPQRSTUVWXYZ23456789`, default max `3` members, 14 RPCs w/ `PGRST202` fallback, private channel `watch-party:<id>` w/ `10` `PARTY_EVENTS` + `4` `COMPANION_EVENTS`, **clock sync** `4` `watch_party_clock` samples `0.4s` apart keeping min-RTT only, `250ms` loop / `500ms` drift eval / `2.5s` seek settle: paused `>500ms` seek, playing `>1500ms` seek + adaptive `0..3000ms` `seekLeadMs`, nudge `>250ms` `±5%` / stop `<=80ms`, mismatch `>1200ms`, own-seek/toast `2000ms`, buffering coordinator `500ms` [`1000ms` load, `3s` grace, `15s` `WAIT_LIMIT`], `hostOnly`/`sharing`, **P0-11 security guard: NEVER share `stream.serverTarget!=null` w/ auth headers or loopback URLs (`localhost`/`127.*`/`0.0.0.0`/`[::1]`)**, chat `500` chars / `100` fetch / `200` cap / `20`-char `clientId` dedup / Base64url `partyChatSend`, `2m` heartbeat, `1.5s` update debounce, `party.js`/`party.css` SolidJS panel + confirm dialog, zero reactions/emojis) -> verify: Deterministic simulated-clock unit tests for drift hysteresis, coordinator timeout, seq tiebreak, **and P0-11 leak-guard rejection test** + 2-client integration test against Realtime mock/staging.

**Exit Criteria:** MKV/MP4 AutoSync + Silero/FFT/ASR AudioSync pass golden accuracy suites; 2-client Watch Party stays within `<=250 ms` drift with zero credential leaks.

---

### Phase 8 — Full Settings Surface (110 Files), Trackers, OS Integrations & Diagnostics
**Goal:** Complete every preference across all 5 settings roots (`You`/`Look`/`Watch`/`Services`/`System`), full Trakt/Simkl/MDBList tracking & watch-progress engine, membership entitlements, Discord RPC, Windows SMTC, full Linux MPRIS2, macOS NowPlaying, keep-awake, Sentry & debug log viewer/export (`P1-05`, `P1-06`, `P1-23`).  
**Effort:** Solo `4–5 wk` | Team `2–3 wk` | **Dependencies:** Phases 3, 6, 7.

**Deliverables & `step -> verify: check` Gates:**
1. **Complete Settings Surface (All 110 Source Files Mapped)** (`960dp` split-pane w/ persistent desktop inline search across all 5 roots: `You` [`Account`, Switch Profile, Watch Party], `Look` [`Appearance`, `Layout` -> `Homescreen`/`ContinueWatching`/`PosterCustomization`/`HoverPreview` desktop-only/`Streams`/`MetaScreen`], `Watch` [`ContentDiscovery` -> `Addons`/`MediaServers`/`Plugins`/`Catalogs`/Collections; `Playback` -> `Player`/`StreamSelection`/`UpNext`/`SkipSegments`/`Interface`/`Audio`/`Subtitles`/`Video` Win-only RTX/`P2p`, hide `Buffer`], `Services` [`Integrations` -> `Tmdb`/`MdbList`/`Debrid`/`Usenet`+`Sorting`/`Diagnostics`/`Stats`; `Tracking`], `System` [`Advanced` -> tray/startup/renderer/diagnostics/Discord/controller/clear CW cache, `About` -> `Supporters`/`Licenses` [`P0-12`]/Privacy/Updates]; hide `Notifications` unless `P1-23` enabled; secret masking on all API key inputs) -> verify: Automated checklist test asserts every key from `a6` §1.4 loads, persists to SQLite/keyring, syncs (or stays local per matrix), and respects credential stripping.
2. **Trackers (Trakt, Simkl, MDBList) & Unified Watch Progress Engine** (Trakt device-code flow, `last_activities` delta, split playback store, `250`/`1000` paging w/ `8 MB` cap, `Semaphore(4)`, comments/related/public lists/anime mapping, scrobble `8s`/`1.5%` dedup + `409` soft success + `STOP_AND_RESTART` seek; Simkl PIN flow, single Mutex `100ms` GET / `1000ms` POST-DELETE, `user_limit_exceeded` stop, `all-items` + `simkl_ids_only` + whole-series wipe guard, `pro`/`vip` Rewatch Mode `48h` gap + `[3s,10s,25s]` settle + `SEMI_AUTOMATIC` 10s prompt; MDBList scrobble v2 + `30d` journal; **Watch Progress rules**: `90%` local / `80%` tracker bar / `5.0s` IntroDB early tolerance / `localCompletionThresholdFor` lift-only / `121,000 ms` clip guard / `1,000 ms` min pos / `95%` Trakt next-up seed / `60s` internal & `10s` external persist / `700ms` seek debounce / `5s` write dedup / `1s` conflict tolerance / `preferFurthestEpisode=true` / `4 MB` watched cap / `ResumePrompt` on relaunch / `WatchingActions` cascade + mirror to servers) -> verify: Golden payload tests for every Trakt/Simkl/MDBList scrobble/history/rating/409/quota rule & WatchingPolicies boundary table (`120,999ms` ignored, `89.9%` vs `90%`, `79.9%` vs `80%`, IntroDB `-5s`, rewatch 48h).
3. **Membership & Entitlements** (`get_my_member_access` 15m poll w/ `[1,2,4s]` retry, `get_my_membership_overview` 22 fields, gates `GOLD`/`JADE`/`ROSE_GOLD`/`ARCTIC_BLUE`/`GRAPHITE`, 3-stop `CUSTOM`, `PROFILE_BACKGROUNDS`, `PROFILE_AVATARS`, `GOLD` icon revert on background loss) -> verify: Unit tests assert free-tier fallback flattens `CUSTOM` gradient to solid & blocks unentitled themes/avatars/backgrounds.
4. **Discord Rich Presence** (`~120`-LoC pure stdlib Named Pipe `\\.\pipe\discord-ipc-0..9` / Unix socket across `$XDG_RUNTIME_DIR`/`$TMPDIR`/`/tmp`/`/var/run`, 8-byte LE framing, `type=3` Watching, `2..128` code-point truncation, `<=300`-char artwork URL, `S01, E04: Title`, ` • Paused`, single plain-text retry on `ERROR`, `15s` reconnect, `300ms` clear on shutdown, default `false` opt-in) -> verify: Mock IPC pipe test verifies framing, UTF-16/UTF-8 boundary truncation, paused timestamp clearing, and `ERROR` fallback.
5. **OS Media Controls & Keep-Awake (`P1-05`, `P1-06`)** (**Windows SMTC** via `souvlaki`/WinRT: play/pause/stop/seek ±10s + metadata/artwork [`P1-05`]; **Linux MPRIS2** full non-stubbed `Position`/`Volume`/`Rate`/`CanSeek`/`Seek`/`SetPosition`/`Next`/`Previous`/`Raise`/`Quit` [`P1-06`]; **macOS** `MPNowPlayingInfoCenter` + `MPRemoteCommandCenter` + `NSSystemDefined` fallback; **Keep-Awake**: Win `SetThreadExecutionState`, macOS `caffeinate -d -i -w <pid>`, Linux dual D-Bus ScreenSaver + GNOME SessionManager + `systemd-inhibit ... cat`) -> verify: Automated D-Bus test (Linux) exercises all MPRIS2 props/methods; manual verification of Windows SMTC flyout & macOS Control Center + screen-sleep inhibition during 4K playback.
6. **Sentry Diagnostics & Desktop Log Viewer/Export (`P1-23`)** (`sentry` Rust crate crash-only `traces_sample_rate=0.0`, `send_default_pii=false`, zero serverName/user/request, event sanitizer dropping `"Large HTTP payload"`/`"File IO on Main Thread"`, opt-out default `true` w/ confirm dialog; **rolling redacted local log ring + Settings log viewer & export-to-file button** [`P1-23`], scrubbing auth headers/tokens/clearKeys/NNTP creds) -> verify: Unit test asserts sanitizer strips PII & redacted log exporter never leaks Bearer/API/ClearKey/NNTP secrets.

**Exit Criteria:** Every settings page renders/persists/syncs cleanly; all 3 trackers, OS media controls (Win SMTC, full Linux MPRIS2, macOS NowPlaying), Discord RPC, keep-awake, and Sentry/log export pass verification.

---

### Phase 9 — Packaging, Signing, Verified Auto-Updater, Performance Profiling & 1:1 Parity Sign-Off
**Goal:** Ship signed, notarized, verified, budget-passing installers for Windows x64 (optional arm64), macOS arm64 & x86_64, and Linux x64 (AppImage+zsync, DEB, RPM, Flatpak) with zero P0/P1 regressions.  
**Effort:** Solo `2.5–3.5 wk` | Team `1.5–2 wk` | **Dependencies:** Phases 0–8.

**Deliverables & `step -> verify: check` Gates:**
1. **Custom GPLv3 `libmpv` CI Build & Cache** (per Section 4 below) -> verify: Cache hit/miss reproducible; passes full codec/HDR/ClearKey/RTX VSR/PCM media matrix; SHA-256 recorded.
2. **Windows Signed MSI / NSIS (`P0-07`, `P0-08`, `P1-04`)** (fresh NuvioAir `UpgradeCode`, **zero `WixRemoveFoldersEx`**, registers `HKCU`/`HKLM` `nuvio://` & `stremio://` handlers, bundles only lean core + single-arch `libmpv` + optional `nuvio_engine`, EV/OV Authenticode signing + RFC-3161 timestamp, `msiexec /a` contents manifest + upgrade test over previous build preserving junctions/shared folders) -> verify: `Get-AuthenticodeSignature` returns `Valid`; clean install/upgrade/uninstall + deep-link launch test green.
3. **macOS Single-Arch Signed & Notarized DMGs (`P0-08`, `P1-02`, `P1-15`)** (`arm64` DMG gets **zero** `x86_64` binaries and vice versa; `lipo -info` gate on every Mach-O; all 7 valid BE `.icns`; hardened runtime + Developer ID Application codesign + `notarytool submit --wait` + `stapler staple` + `spctl --assess`) -> verify: Gatekeeper accepts on clean macOS VM without quarantine bypass; zero `CAFEBABE` fat binaries inside DMG.
4. **Linux Packages (AppImage + `.zsync`, DEB, RPM, Flatpak)** (system-linked `libmpv2`/`mpv-libs` + `webkit2gtk-4.1` + `gstreamer1.0-*` in DEB/RPM; `appimagetool` SHA-256 pinned + `zsyncmake` update info; Flatpak on `org.gnome.Platform` + VAAPI Intel/Nvidia + `discord-ipc-0` + MPRIS2/ScreenSaver/SessionManager D-Bus + trimmed GPLv3 `libmpv`; `StartupWMClass` + `x-scheme-handler/nuvio;stremio`) -> verify: Install/launch/deep-link/uninstall smoke test in Ubuntu DEB, Fedora RPM, AppImage, and Flatpak containers.
5. **Verified Auto-Updater (`P0-03`, `P1-17`)** (GitHub Releases feed + **signed manifest / `SHA256SUMS.txt` + detached Ed25519 signature** verified client-side *before* executing installer; reject tampered/unsigned/size-mismatched artifacts; **atomic sibling temp file + `chmod +x` + `rename`** for AppImage [`P1-17`]; macOS DMG/swap prompt or Sparkle-free safe open; Flatpak disables updater; `tauri-plugin-updater` or custom verifier) -> verify: Automated tamper tests (flipped 1 byte, wrong Ed25519 sig, missing `.sig`, path traversal filename `../evil`) ALL abort before exec.
6. **Automated Size, Hygiene, License & Perf CI Gates** (per Section 3.3 below) -> verify: All installer/RAM/startup/CPU/hygiene/license gates pass green on reference runners; side-by-side comparison report logged vs NuvioDesktop `0.1.45-beta`.
7. **Full 1:1 Parity QA Sign-Off** -> verify: Every row of Master Coverage Matrix (Section 2B below) checked off on Windows, macOS, and Linux (X11 + Wayland) with zero open P0/P1 defects.

**Exit Criteria:** Public release candidate signed, verified, within budget, and 100% parity matrix signed off.

---

## 3. Complete 1:1 Feature Parity Coverage Matrix

Zero orphaned features, subsystems, P0s, or P1s. **Verification codes:** `U` = Unit test, `I` = Integration test, `G` = Golden-file protocol/corpus test, `V` = Visual snapshot, `M` = Manual OS/hardware QA, `CI` = CI build/hygiene/perf gate.

### 3A. All 37 Feature Modules (36 Shared + `discordrpc`)

| # | Module (`features/*`) | Key Scope Summary | Target Phase | Fixes Included | Verification |
| :-: | :--- | :--- | :---: | :--- | :--- |
| 1 | `addons` | Stremio protocol, consent, `/configure`, resource URLs, tracking events, sync | P4 | `P0-04` | `G`, `U`, `I` |
| 2 | `audiosync` | Headless `mpv` PCM, Silero VAD v5, `rustfft` 7-FPS Pearson, lazy `sherpa-onnx` ASR | P7 | `P1-24` | `G`, `U`, `I` |
| 3 | `auth` | Email/pw, anonymous local UUID, device-link + QR, server discovery, session refresh | P2 | `P0-02`, `P1-19`, `P1-23` | `G`, `U`, `I` |
| 4 | `autosync` | Range EBML + MP4 `moov`, V2 preflight, affine/banded-DP, text retimer | P7 | `P1-24` | `G`, `U` |
| 5 | `calendar` | TV-only 150+50 targets, Month/Agenda, timezone rules, Supabase sync | P3 | `P1-23` (flag) | `G`, `U`, `V` |
| 6 | `catalog` | 4 `CatalogTarget`s, 100/page, dup-page guard, fixed desktop grid, scroll LRU | P3 | — | `U`, `I`, `V` |
| 7 | `cloud` | TorBox (3 endpoints, 16 MiB halve) + Premiumize folder cloud library | P4 | — | `G`, `U` |
| 8 | `collection` | TMDB/Trakt/Addon sources, presets, 18 filters, JSON import/export, `pinToTop`, `FolderDetail` | P3 | — | `G`, `U`, `V` |
| 9 | `debrid` | TorBox, Premiumize, hidden RD; cache check, templates, dual GB/GiB formatter | P4 | — | `G`, `U` |
| 10 | `details` | 10 sections, tabs, ratings, seasons/eps, spoiler blur, bulk mark, Person/Entity, SeriesGraph | P3 | `P1-03`, `P1-09` | `G`, `U`, `V` |
| 11 | `discordrpc` *(desktop-only)* | Stdlib Named Pipe/Unix socket, 8B LE framing, `type=3` Watching, opt-in | P8 | — | `I`, `M` |
| 12 | `downloads` | Resumable HTTP + P2P + server, cap 3, subtitle bundling, `.subtitles/` cleanup | P6 | `P1-08`, `P1-20` | `I`, `U` |
| 13 | `home` | Hero 8s rotate + muted trailer, CW/Upcoming/Premieres, `completeDesktopRows`, `420dp` hover | P3 (+P5 trailer) | — | `U`, `V`, `M` |
| 14 | `library` | Saved/Cloud/Servers, `All`+5 tabs, auto-status, faceted vertical filters, list editor | P3 | — | `G`, `U`, `V` |
| 15 | `mdblist` | API key + OAuth, 50ms/200-ID batch, 8 sources, RT cert, scrobble v2, 30d journal | P2, P8 | `P1-19` | `G`, `U` |
| 16 | `membership` | `get_my_member_access` 15m poll, overview, theme/avatar/bg entitlements | P8 (hooks P1/P2) | — | `G`, `U` |
| 17 | `notifications` | Disabled on desktop by default (`AppFeaturePolicy.notificationsEnabled=false`) | P8 | `P1-23` (opt decision) | `U` |
| 18 | `p2p` | Direct Rust FFI to `nuvio_engine` (26 exports), `lipo` split, consent, base32 fix | P6 | `P0-12`, `P1-24` | `I`, `U`, `CI` |
| 19 | `party` | Supabase Realtime, min-RTT clock, drift hysteresis, coordinator, chat, leak guard | P7 | `P0-11` | `G`, `U`, `I` |
| 20 | `player` | `libmpv` Win/Mac/Lin, SolidJS `player-ui`, subs, audio, chapters/skip, up-next, PiP, external | P5 | `P0-10`, `P1-10`..`P1-15`, `P1-26` | `U`, `I`, `V`, `M` |
| 21 | `plugins` | `rquickjs` sandbox, polyfills, SSRF guard, binary fetch, `cheerio` fixes, masked pw | P4 | `P0-04`, `P0-05`, `P0-06`, `P1-18` | `G`, `U`, `I` |
| 22 | `profiles` | 6 profiles, avatars/backgrounds, 4-digit PIN + offline salted SHA-256, switch cascade | P2 | — | `G`, `U`, `I` |
| 23 | `search` | Discover (3 chips) + addon/server streaming search (`350ms` debounce), 10 recents | P3 | `P1-23` (scope note) | `U`, `V` |
| 24 | `servers` | Jellyfin, Emby, Plex, Silo; matching, reporting, directPlayAll fix, real OS UA | P6 | `P1-07` | `G`, `I` |
| 25 | `settings` | All 110 files, 5 roots, `960dp` split-pane, inline search, icons/tray/renderer/log viewer | P8 (shell P1) | `P1-02`, `P1-23`, `P1-27` | `U`, `V`, `M` |
| 26 | `shuffle` | Per-show non-repeating 96-LRU episode bag, sheet preview, CW badge | P3 | — | `U`, `V` |
| 27 | `simkl` | PIN flow, Mutex spacing, quotas, rewatch `pro`/`vip` 48h, `simkl_ids_only`, scrobble | P8 | — | `G`, `U` |
| 28 | `streams` | `StreamSearchSessions` 12-LRU, dual parsers, templates, 3 badge packs, auto-play/binge | P4 | — | `G`, `U`, `V` |
| 29 | `tmdb` | 20+ endpoints, 12 toggles, CJK fallback, LRU+TTL cache, HTTP 429 backoff | P2 | `P0-09`, `P1-16` | `G`, `U` |
| 30 | `tracking` | Unified `TrackingProviderRegistry`, ID parsing, source fallback, scrobble bar `80%` | P8 | — | `G`, `U` |
| 31 | `trailer` | InnerTube 3-client, Win IPv6 DNS, `mn` probe, hybrid `<video>`/`libmpv`, letterbox | P5 | — | `G`, `I`, `M` |
| 32 | `trakt` | Device-code, delta `last_activities`, split store, comments/related/lists, scrobble | P8 | — | `G`, `U` |
| 33 | `updater` | GitHub Releases, Ed25519 + SHA-256 verification, atomic AppImage swap, Flatpak off | P9 | `P0-03`, `P0-08`, `P1-17` | `I`, `U`, `CI` |
| 34 | `usenet` | Lazy `nuvio-usenet` sidecar, Newznab anti-XXE, RE2 ranker, tuner, fallback, stats | P6 | `P0-13` | `G`, `I`, `U` |
| 35 | `watched` | Compact history, delta sync 900-batch, 4 MB guard, alias normalize, server mirror | P8 (sync P2) | — | `G`, `U` |
| 36 | `watching` | `90%`/IntroDB `-5s`, `121s` clip guard, `preferFurthestEpisode`, auto-status | P8 | — | `G`, `U` |
| 37 | `watchprogress` | Delta sync 900-batch, 1s conflict, `ResumePrompt`, raw `lastPositionMs` | P8 (sync P2) | — | `G`, `U` |

### 3B. All 16 `core/*` Subsystems + Top-Level Modules

| Subsystem | Scope | Phase | Fixes | Verification |
| :--- | :--- | :---: | :--- | :--- |
| `core/auth` | Session state machine, device-link, device registration, error taxonomy | P2 | `P0-02`, `P1-19` | `G`, `U` |
| `core/build` | `AppFeaturePolicy`, `AppVersionPolicy`, `AppUserAgent`, build-time config gen | P1, P9 | — | `CI`, `U` |
| `core/concurrent` | Bounded async pools, single-flight coalescing, cancellation gates | P1 | — | `U` |
| `core/deeplink` | `nuvio://` & `stremio://` parser, dispatch chain, single-instance forwarding | P1, P9 | `P1-04` | `U`, `M` |
| `core/diagnostics` | Sentry crash-only + sanitizer, redacted local log ring/export | P8 | `P1-23` | `U`, `I` |
| `core/format` | Byte/duration/rating/season-episode formatters | P1 | — | `U` |
| `core/i18n` | 32-locale compiled table (no `values-iw`/`in`), sync lookup, root RTL flip | P1 | `P1-01`, `P1-21`, `P1-22` | `U`, `V` |
| `core/media` | Media type normalization, codec display names, canonical IDs | P1, P5 | `P1-11` | `U` |
| `core/network` | `reqwest`, IPv4/IPv6 DNS, fallback URL, `429` cooldown, Phoenix WS, reachability | P2 | `P1-16` | `G`, `U` |
| `core/poster` | `CustomPosterUrlRepository` templates (6 screens), poster sizing | P1, P3 | — | `U`, `V` |
| `core/storage` | SQLite WAL, OS keyring, versioned cache pruning, legacy `.properties` importer | P1 | `P0-01`, `P0-02`, `P1-25` | `U`, `I` |
| `core/sync` | `SyncManager`, Settings v4 typed JSON, credential policy, media-server/home sync | P2 | `P0-14`, `P0-06` | `G`, `U` |
| `core/time` | `EpisodeReleaseDateParser` (plain/zoned/naive), live `todayIsoDate()` | P1, P3 | `P1-03` | `U` |
| `core/tracking` | Provider registry/capabilities/scrobble/threshold helpers | P8 | — | `G`, `U` |
| `core/ui` | 13 palettes, AMOLED, scale, blur, Lottie, cards/dialogs/sheets/menus/scrollbars | P1 | P2 tokens | `V`, `U` |
| `core/window` | Chrome, fullscreen, bounds guard, multi-monitor fix, tray, OS icon swap | P1, P9 | `P1-02`, `P1-15`, `P1-27` | `I`, `M` |
| `controller` | `gilrs` gamepad, dual focus/hint bar, spatial engine, 3 WAV SFX at `-15 dB` | P1 | — | `U`, `M` |
| `navigation` | All 26 `AppRoute`s, tab retention, guarded pop, LIFO Escape/mouse-Back | P1, P3 | — | `U`, `I` |
| Root shell (`Main`/`AppGate`/`LaunchAnimation`/input) | Startup order, launch splash, hand cursor, Linux wheel/thumb remap, Win touch, autoscroll | P1 | — | `M`, `V` |

### 3C. Complete P0 (14/14) & P1 (27/27) Closure Index

| ID | Summary | Phase | Gate | ID | Summary | Phase | Gate |
| :--- | :--- | :---: | :--- | :--- | :--- | :---: | :--- |
| `P0-01` | Plaintext `.properties` creds -> OS keyring | P1 | `I` (disk grep) | `P1-07` | Plex/Silo OS UA + `directPlayAll=true` | P6 | `G` |
| `P0-02` | `java.util.prefs` session -> keyring + full `wipe()` | P1, P2 | `I` | `P1-08` | Desktop `DownloadSubtitles.prepare()` + cleanup | P6 | `I` |
| `P0-03` | Updater SHA-256 + Ed25519 signature verification | P9 | `I` (tamper) | `P1-09` | SeriesGraph `imdbId` -> `tmdbId` fallback | P2 | `G` |
| `P0-04` | Raw `Vec<u8>` `bodyBytes` binary `fetch()` | P4 | `I` | `P1-10` | macOS Metal `vo=gpu-next` (no `CAOpenGLLayer`) | P0, P5 | `M`, `CI` |
| `P0-05` | QuickJS heap/stack/interrupt + SSRF + TMDB key gate | P4 | `I`, `U` | `P1-11` | Fix 7 Linux `libmpv` parity gaps | P5 | `U`, `I` |
| `P0-06` | Mask `isPassword` + safe `sync_push_plugins` | P2, P4 | `U`, `V` | `P1-12` | Fix `%23%408` -> `408` in `stream-lavf-o` | P5 | `U` |
| `P0-07` | Eliminate `WixRemoveFoldersEx` hazard | P9 | `CI` (MSI) | `P1-13` | Handle `mpvEndFileAudioError` inline | P5 | `U` |
| `P0-08` | Enable Win Authenticode + macOS notarization | P9 | `CI`, `M` | `P1-14` | Add `audio-delay`/amp/night/`secondary-sid`/shot/step/deint/stats | P5 | `U`, `M` |
| `P0-09` | Thread-safe bounded LRU+TTL TMDB caches | P2 | `U` (stress) | `P1-15` | Linux PiP + Mac/Lin tray + `minSize 800×520` | P1, P5 | `M` |
| `P0-10` | Remove duplicate `controls.js` resize hooks | P5 | `U`, `I` | `P1-16` | TMDB HTTP `429`/`Retry-After` + 5xx backoff | P2 | `G` |
| `P0-11` | Watch Party token/loopback guard + no secret logs | P7 | `U`, `I` | `P1-17` | Atomic AppImage temp-file + `rename` swap | P9 | `I` |
| `P0-12` | Full license notices + GPLv3 FFmpeg + `nuvio_engine` check | P0, P6, P9 | `CI` | `P1-18` | `cheerio` DOM + `AbortSignal` + `URLSearchParams` | P4 | `U` |
| `P0-13` | Newznab anti-XXE XML (`4 MiB` cap) | P6 | `G`, `U` | `P1-19` | Confirm `"desktop"` backend acceptance (keep `"mobile"` until OK) | P0, P2 | `G` |
| `P0-14` | Guard empty remote cred pull vs local wipe | P2 | `U` | `P1-20` | Download concurrency cap `3` (+ HLS/DASH decision) | P6 | `I` |
| `P1-01` | Root reactive RTL (`ar`/`he`/`ur`), player `ltr` | P1 | `V` | `P1-21` | Sync locale lookup (zero `runBlocking`) | P1 | `U` |
| `P1-02` | Valid BE `.icns`/`.ico`/`.png` all 7 incl. `GOLD` | P1, P9 | `CI`, `M` | `P1-22` | Drop `values-iw`/`in`, alias in resolver | P1 | `CI`, `U` |
| `P1-03` | Live `todayIsoDate()` in `PersonDetailScreen` | P3 | `U` | `P1-23` | UX triage: QR bitmap, log viewer/export; keep ref exclusions | P2, P8 | `M`, `U` |
| `P1-04` | Win URI registry + cross-OS single-instance IPC | P1, P9 | `I`, `M` | `P1-24` | Trust code defaults (`true`,`300ms`) + base32->hex infoHash | P6, P7 | `U` |
| `P1-05` | Implement Windows SMTC + media keys | P8 | `M` | `P1-25` | Complete `wipe()` + non-elevated shortcut updater | P1 | `I` |
| `P1-06` | Un-stub Linux MPRIS2 props/methods | P8 | `I`, `M` | `P1-26` | Optional loopback header proxy (external players only) | P5 | `M` |
| | | | | `P1-27` | Linux `.desktop` icon updater | P1 | `M` |

---

## 4. Automated Verification & Regression Guardrails

### 4.1 Golden-File Protocol & Parser Test Suite (`crates/*/tests/golden/`)
Run offline on every PR via `cargo test --workspace` (zero live network flakiness; record/sanitize fixtures once):

| Domain | Golden Fixtures & Assertions |
| :--- | :--- |
| **Supabase RPCs & Sync** | Exact JSON request/response for 50+ RPCs, `MobileProfileSettingsBlob` v4 typed envelopes, `ProfileSettingsCredentialPolicy` two-way `tmdb_api_key` stripping, `p_origin_client_id` echo suppression, `PGRST202` fallback, `429`/`503+Retry-After` cooldown suppressing fallback URL rewrite, non-read RPC never retried, Phoenix WS heartbeat `ref` replay, `/.well-known/nuvio` reject cases, `P0-14` empty remote cred pull guard. |
| **Stremio Addons** | Manifests (string + object resources, relative logos, `showInHome`, `isTrackingAddon`), RFC-3986 `?query` forwarding, `catalog` extra ordering + dup-page limit `3`, `subtitle` alias & `"tv"->"series"`, `proxyHeaders` forcing `notWebReady=true`, ClearKey hex normalization (string/object/array) + redacted logs, OpenSubtitles 64-bit hash vector. |
| **QuickJS Scrapers** | `getStreams` (`undefined` args, `"series"` restore, `"[object"` drop, `Range` strip), `onSettings`, `cheerio` (`parent`/`children`/`filter`), `CryptoJS` OpenSSL `Salted__` EVP_KDF MD5, WebCrypto AES-CBC/GCM/HMAC/PBKDF2/RSA/ECDSA, `URLSearchParams.getAll()`, `AbortSignal` HTTP cancel, binary PNG `fetch().arrayBuffer()`, infinite-loop interrupt kill, `64 MiB` OOM kill, SSRF loopback/169.254/RFC1918 block, `TMDB_API_KEY` denied without grant. |
| **Stream Parsers, Templates & Badges** | 100+ release strings verifying `DebridStreamMetadata` (**decimal GB**, title-stripped lang) vs `StreamReleaseParser` (**binary GiB**, repost-tag strip, `D-Z0N3`), `DebridStreamTemplateEngine` conditionals/transforms, 3 JSON badge packs + 1024-LRU, `FilenameEpisodeMatcher`, `StreamAutoPlaySelector` negative-lookahead alternation quirk, Debrid `singleOrNull()` strict rejection, TorBox alias re-query & 16 MiB halving. |
| **AutoSync V2 & AudioSync** | Synthetic/trimmed MKV EBML (`SeekHead` 4 hops, `Cues`, PGS) & MP4 `moov` sample tables, delay preflight (`0.78`/`0.02`), `23.976<->25 fps` banded DP (`BAND_RADIUS=28`), `±3` median anchor, forced-track sparse matcher, SRT/VTT/ASS retimer preserving `[Fonts]`/`[Graphics]`, Ktuvit Hebrew mojibake fixer, Silero VAD v5 parity `<1e-3` vs Kotlin ref, `rustfft` 7-FPS Pearson bias `200ms`, `WordAnchorMatcher` lock thresholds. |
| **Trakt / Simkl / MDBList & Progress** | Scrobble payloads (`start` skipped >=80%, `409` on `stop` = soft success, Trakt `8s`/`1.5%` dedup, Simkl `100ms`/`1000ms` spacing + `user_limit_exceeded` + `48h` rewatch + whole-series wipe block, MDBList `50ms`/`200`-ID batch + RT `certified-fresh`/`hot` + `order=asc`/`desc` check), `WatchingPolicies` (`90%`, `80%`, `-5.0s` IntroDB, `121,000ms` clip guard, `1,000ms` conflict tolerance, `preferFurthestEpisode`). |
| **Watch Party, Media Servers & Usenet** | Clock min-RTT selection, drift hysteresis (`250`/`80`/`500`/`1200`/`1500`/`2000ms`), buffering coordinator `15s` `WAIT_LIMIT`, `P0-11` auth-header/loopback rejection; Jellyfin/Emby/Plex/Silo UA & `directPlayAll=true`; Newznab anti-XXE reject (`<!DOCTYPE`, `<!ENTITY`, `>4 MiB`), RE2 ranker 6 presets, `UnplayableReleases` sibling hash. |

### 4.2 Visual Regression Snapshot Suite (Playwright / Headless SolidJS)
Run in CI against mocked IPC backend (`pixelmatch` threshold `<=0.5%`, fonts pinned to bundled `JetBrains Sans`):
- **Themes:** `WHITE` (default), `GOLD` (gradient accent), `ARCTIC_BLUE`, `CUSTOM` (solid vs 3-stop gradient), AMOLED (`#000000` bg only; elevated cards unchanged).
- **Scaling & Breakpoints:** `1280×820` (`1.0x`), `1440×900` (`1.097x`), `1920×1080` (`1.18x` cap), `2560×1080` (ultrawide hero), `768×820` (Sidebar->TopBar fallback), `960×720` (Settings split-pane boundary).
- **i18n / RTL / Scripts:** `ar` & `he` & `ur` (`dir="rtl"` mirrored shell + player timeline/controls **forced `dir="ltr"`**), `ta` (Tamil), `bn` (Bengali), `ja`, `zh-Hant`.
- **Key High-Complexity Surfaces:** Home hero + CW (`Card`/`Wide`/`Poster`) + spoiler blur, `420dp` hover preview popup, `PosterZoomActionOverlay` + `36px` blur, `Streams` `56px` `0.66x` frosted modal, `Details` 10-section + tabbed + 8 rating badges, `Library` vertical faceted filters, `Calendar` Month + Agenda, `player-ui` 3-rail Subtitle + Sources + Episodes + Party modals, `ControllerHintToolbar`.

### 4.3 CI Performance, Size & Binary-Hygiene Gates

Hard-failing script (`scripts/ci/check-budgets.mjs` / `check-budgets.py`) runs on every release-mode build & nightly `main`:

| Gate Category | Platform / Metric | Target Budget (CI Warn / Goal) | Hard Gate (CI Fail) | How Measured |
| :--- | :--- | ---: | ---: | :--- |
| **Installer Size** | Windows x64 (`.msi`/`.exe`, Core) | **`<= 28 MB`** *(lazy ASR/Usenet)* | `<= 29.4 MB` *(+5%)* | File stat on final signed installer *(note: report separately w/ vs w/o bundled `nuvio_engine`)* |
| **Installer Size** | macOS arm64 (`.dmg`, Core) | **`<= 22 MB`** | `<= 23.1 MB` *(+5%)* | File stat on notarized DMG |
| **Installer Size** | macOS x86_64 (`.dmg`, Core) | **`<= 25 MB`** | `<= 26.3 MB` | File stat on notarized DMG |
| **Installer Size** | Linux x64 (`.deb`/`.rpm`, Core) | **`<= 14 MB`** *(system `libmpv`)* | `<= 14.7 MB` | File stat (`AppImage <= 35 MB`) |
| **Runtime RAM** | Idle (Home loaded, 8–10 rows, 60s settled) | **`<= 110 MB`** | `<= 160 MB` *(sum all subprocesses!)* | Automated harness summing main + WebView + child PIDs RSS |
| **Runtime RAM** | 4K HDR direct HTTP (HW decode) | **`<= 340 MB`** | `<= 450 MB` | Automated 60s 4K HDR10 playback sample |
| **Runtime RAM** | 4K HDR + Usenet `balanced` (144 MiB) | **`<= 500 MB`** | `<= 620 MB` | Same w/ local NNTP mock |
| **Cold Start** | Launch -> Home interactive (cached profile, warm OS cache) | **`<= 450 ms`** | `<= 750 ms` | Median of 5 runs via startup timestamp IPC |
| **Player Open** | Click -> first video frame + OSD ready | **`<= 250 ms`** | `<= 450 ms` | Local 1080p MP4 fixture, median of 5 runs |
| **CPU%** | Idle settled (no trailer) / 4K60 HDR HW dec | **`<= 0.3%`** / **`<= 5%`** | `<= 1.0%` / `<= 8%` *(Tier-2 fallback `<= 12%`)* | 30s average process+child CPU% |
| **Binary Hygiene** | Duplicate packaged asset SHA-256 | `0` duplicates | `> 0` fails | Hash walk of staging tree |
| **Binary Hygiene** | Single-arch macOS check | `0` fat `CAFEBABE` / wrong-arch Mach-O | Any mismatch fails | `lipo -archs` + `file` on every `.dylib`/binary |
| **Binary Hygiene** | Icon validation (`.icns` / `.ico`) | All 7 colorways valid | Missing `GOLD` or LE-corrupt `.icns` fails | Strict big-endian ICNS header/chunk-sum parser |
| **Compliance** | Third-party licenses & GPLv3 flags | 100% covered | Missing notice or non-`version3` FFmpeg fails | Check `licenses/` manifest + `ffmpeg -buildconf` / `mpv` log |
| **Security** | Static secret scan + updater tamper | `0` findings | Any leaked key / unsigned MSI / broken Ed25519 reject fails | `gitleaks` + updater negative tests + `Get-AuthenticodeSignature`/`spctl` |
| **Media Matrix** | Custom trimmed `libmpv` fixture pack | 100% pass | Any codec/HDR/ClearKey/ASS/PCM/RTX VSR fail | Headless/smoke runner per OS |

> **Baseline Calibration Action (Phase 0 & Phase 9):** Run identical RAM/start/CPU probes against released `NuvioDesktop 0.1.45-beta` binaries on the same hardware to replace `b2`'s static estimates with measured side-by-side deltas.

---

## 5. Cross-Platform Build, CI, Signing & Packaging Pipeline

### 5.1 GitHub Actions Pipeline DAG

```mermaid
flowchart TD
    L["lint + rustfmt + tsc + i18n/asset checks"] --> T["cargo test (unit + golden) + Playwright visual snapshots"]
    M["custom-libmpv (cached by configure+pin hash): Win x64, Mac arm64/x64, Linux Flatpak"] --> B
    T --> B["build-matrix: win-x64, mac-arm64, mac-x64, linux-x64 (deb/rpm/AppImage/Flatpak)"]
    B --> H["hygiene + size-budget + license-manifest + media-matrix gates"]
    H --> S["sign + notarize (Win EV Authenticode; Mac Developer ID + notarytool + stapler)"]
    S --> U["upgrade + updater-tamper + clean-VM smoke tests"]
    U --> P["perf-bench (RAM/start/CPU vs budget)"]
    P --> R["release: SHA256SUMS.txt + Ed25519 .sig + latest.json + AppImage .zsync"]
```

### 5.2 Key Packaging Specifications

| Concern | Windows x64 | macOS (`arm64` & `x86_64`, min 12.0) | Linux x64 |
| :--- | :--- | :--- | :--- |
| **Custom `libmpv`** | GPLv3 (`--enable-gpl --enable-version3`), `--enable-schannel`, `d3d11va`, **`d3d11vpp` (RTX VSR + True HDR)**, `libdav1d`, `libxml2`, `crypto`, `libass`+DirectWrite, `libplacebo` (`glslang` vs `shaderc`). Target `20–30 MiB` raw. | GPLv3, `--enable-securetransport`, `videotoolbox`/`audiotoolbox`, `clang`/`libc++`, **CoreText `libass`** (no GLib/fontconfig/X11/GnuTLS/JXL/ZMQ/Lua), `libplacebo` Metal/MoltenVK. Target `14–22 MiB`/arch raw. | DEB/RPM/AppImage: **system `libmpv2`/`mpv-libs` (`0 MiB`)**. Flatpak: GPLv3 trimmed build on `org.gnome.Platform` + VAAPI Intel/Nvidia extensions. |
| **Bundled Core Binaries** | `nuvio-air.exe`, `libmpv-2.dll`, `libquickjs` (linked), optional `nuvio_engine.dll` (or lazy), VC++ runtime if dynamic | `NuvioAir.app`, single-arch `libmpv` dylib closure, single-arch `lipo`-split `libnuvio_engine.dylib` (or lazy) | `nuvio-air`, optional `libnuvio_engine.so` (or lazy); DEB/RPM deps `libmpv2`/`mpv-libs`, `libwebkit2gtk-4.1-0`, `libxcomposite1`, `gstreamer1.0-{good,libav}`, `libsecret`, `glib-networking` |
| **Installer & Upgrade** | Signed MSI/NSIS, fresh `UpgradeCode`, **no `WixRemoveFoldersEx`**, registers `nuvio://` & `stremio://` | Signed & notarized DMG (manual drag or verified updater), `CFBundleURLSchemes: nuvio, stremio`, hardened runtime entitlements | DEB, RPM, AppImage (`appimagetool` SHA-256 pinned + `zsyncmake`), Flatpak (`discord-ipc-0`, MPRIS2, ScreenSaver, SessionManager) |
| **Signing Secrets (CI only)** | EV/OV Authenticode cert/HSM (e.g. Azure Trusted Signing / DigiCert), RFC-3161 timestamp, Ed25519 updater privkey | Apple Developer ID Application `.p12`, Notary API key (`.p8` + Key ID + Issuer), Ed25519 updater privkey | GPG key (optional DEB/RPM), Ed25519 updater privkey |
| **Client Updater Verification** | Fetches release JSON -> downloads `SHA256SUMS.txt` + `SHA256SUMS.txt.sig` -> verifies Ed25519 against pinned pubkey baked into binary -> streams asset -> verifies exact byte count + SHA-256 -> launches installer -> exits | Same + verifies `codesign --verify --deep --strict` before handoff | AppImage: same + temp sibling + `chmod +x` + atomic `rename`; DEB/RPM: same + `xdg-open`; Flatpak: updater disabled |
| **Lazy On-Demand Packs Manifest** | Hosted on GitHub Releases (`packs-manifest.json` + Ed25519 `.sig` + SHA-256 per OS/arch): (1) `nuvio-usenet` Go sidecar (`windows-arm64`/`linux-arm64` compiled from Go source!), (2) `sherpa-onnx` v1.13.8 shared lib + `74 MB` int8 Zipformer ORT model (+ optional `silero_vad_v5_16k.bin` if moved out of core), (3) optional `nuvio_engine` P2P | Same (single-arch per DMG/host!) | Same |
| **Build-Time Generated Configs** | `SUPABASE_URL`, `SUPABASE_ANON_KEY`, `SUPABASE_FALLBACK_URL`, `TMDB_API_KEY`, `TRAKT_CLIENT_ID`/`SECRET`, `SIMKL_CLIENT_ID`, `MDBLIST_CLIENT_ID`, `INTRODB_*`, `SERIESGRAPH_*`, `PREMIUMIZE_CLIENT_ID`, `DISCORD_CLIENT_ID`, `SENTRY_DESKTOP_DSN`, `UPDATER_ED25519_PUBKEY` | Same | Same |

*(Release hygiene: rotate any signing key / Ed25519 updater key via dual-pubkey grace window in the app before retiring old key; upload Rust/PDB/dSYM debug symbols to Sentry via `sentry-cli` only when `SENTRY_AUTH_TOKEN` is set; keep reproducible `Cargo.lock` + `pnpm-lock.yaml` + pinned `libmpv`/FFmpeg commit SHAs.)*

---

## 6. Top Architectural Risks & Mitigations

| # | Risk | Likelihood | Impact | Concrete Mitigation & Trigger |
| :-: | :--- | :---: | :---: | :--- |
| 1 | **Linux Wayland + NVIDIA + transparent WebKitGTK** (`Error 71`, DMABUF crashes, black corners, alpha z-order bugs) | **High** | **Critical** | Timeboxed Phase 0 spike on real NVIDIA/AMD/Intel hardware. Runtime quirk env (`__NV_DISABLE_EXPLICIT_SYNC=1`, optional `WEBKIT_DISABLE_DMABUF_RENDERER=1`), **Tier-2 XComposite + `mpv overlay-add` fallback** on `PlayerRoute` only (user toggle in Settings -> Advanced). **Pivot trigger:** if Tier 1 fails broadly AND Tier 2 fails stability/CPU/UX -> pivot immediately to **Stack C (`CXX-Qt` + Qt 6 QML `QRhi`)** before Phase 1. |
| 2 | **Custom FFmpeg / `libmpv` ABI & build maintenance** (ClearKey CENC breakages, `d3d11vpp` RTX VSR/True HDR, `vo=gpu-next` Metal/MoltenVK, `shaderc` ~6.9 MiB vs `glslang`, security CVEs) | **Medium–High** | **High** | Isolate build in version-pinned CI workflow cached by hash. Automated **media fixture matrix** gates every FFmpeg/mpv bump (incl. ClearKey multi-key, DV5/8, RTX VSR, `ao=pcm`). Track upstream FFmpeg/mpv security point releases monthly. Test `glslang` vs `shaderc` in Phase 0; drop `vo=gpu-next` only if budget forces & maintainer accepts tone-mapping trade-off. |
| 3 | **GPLv3 licensing & `OpenSSL 3.5.7` / `nuvio_engine` compliance** (Apache-2.0 conflicts w/ GPLv2-only; `nuvio_engine` wrapper license unvendored/unverified in ref; missing `sherpa-onnx`/`quickjs` notices) | **Medium** | **Critical** | Mandatory `--enable-gpl --enable-version3` on FFmpeg/`libmpv` (never GPLv2-only). Verify `nuvio_engine` wrapper redistribution rights in **Phase 0 before shipping** — if closed/incompatible, switch behind `P2pBackend` trait to **`librqbit`**. CI gate enforces complete `licenses/` manifest (`libmpv`, FFmpeg, `libtorrent` BSD-3, `OpenSSL` Apache-2.0, `nuvio-usenet` GPL-3.0, `sherpa-onnx` Apache-2.0, `quickjs-ng` MIT, fonts, MIT UI libs). |
| 4 | **Upstream Supabase backend drift** (50+ RPCs, `MobileProfileSettingsBlob` v4, `"p_device_type": "mobile"`, `PGRST202` param shifts, silent contract changes on official `nuvio.tv`) | **Medium** | **High** | Pin all wire DTOs & RPC schemas in golden contract tests (`a5` §1.7). Keep `PGRST202` fallbacks and unknown-field preservers (`CollectionJsonPreserver`, `HomeCatalogSettings` merge). **Keep `"mobile"`/`"nuvio-mobile-"`/`"NuvioMobile"`** until upstream confirms `"desktop"` (`P1-19`). Retain `/.well-known/nuvio` custom self-hosted server support so users are never locked to one backend. |
| 5 | **QuickJS scraper compatibility & security edge cases** (`cheerio` mismatches, `CryptoJS` OpenSSL `Salted__`, WebCrypto edge cases, binary `fetch()`, infinite loops, SSRF, `TMDB_API_KEY` exfiltration) | **Medium–High** | **High** | Real `quickjs-ng` `memoryLimit` (64 MiB), `maxStackSize`, CPU interrupt handler, SSRF IP blocklist, permission-gated `TMDB_API_KEY`, raw `Vec<u8>` `bodyBytes`, `scraper`-backed `cheerio` fixing `parent`/`children`/`filter`, `AbortSignal` HTTP cancel. Build regression corpus from representative open scrapers + malicious test scripts in Phase 4. |
| 6 | **macOS notarization / Windows EV signing / updater supply-chain trust** (SmartScreen/Gatekeeper blocks, expired certs, unsigned MSI, hijacked GitHub Release) | **Medium** | **High** | Wire signing + `notarytool` + `stapler` in CI *before* public beta (do not repeat ref's `MACOS_NOTARIZATION_ENABLED: 'false'`). Client updater enforces **Ed25519 detached signature + SHA-256** against pinned pubkey before executing any installer/pack (`P0-03`). Maintain dual-pubkey rotation window. |
| 7 | **Stack A WebView subprocess RAM & cold-start drift vs `<=110 MB` / `<=450 ms` CI targets** (OS WebView2/WebKitGTK baseline memory fluctuates across OS versions) | **Medium–High** | **Medium** | Single-WebView architecture (no separate player WebView process tree!). Measure real summed subprocess RSS in Phase 0 and every nightly CI perf job. Lazy-load non-active locales, optional engines, and decode caches (`<=96–128 MB`). If OS WebView floors inherently exceed `110 MB`, explicitly approve calibrated Stack A gates (`<=160 MB`/`<=750 ms`) or trigger Stack C pivot. |
| 8 | **Inline YouTube trailer fragility** (InnerTube client deprecation, Windows dual-stack IPv6 binding, `WKWebView`/`WebKitGTK` VP9/AV1/CORS gaps) | **Medium** | **Low–Medium** | Keep `visionos`/`android`/`ios` client fallback table configurable/isolated in one module. Preserve Windows IPv6-aligned DNS + `mn` alternate-host `Range` race. Hybrid `<video>` (MP4/HLS) + headless `libmpv` `sw` canvas fallback (max 1 instance) guarantees graceful playback; fail silently back to hero backdrop artwork if YouTube blocks extraction. |

---

## 7. Immediate Action Sequence (Start Phase 0)

1. Run Phase 0 legal check on `nuvio_engine` wrapper redistribution rights (`P0-12`) + Supabase `"desktop"` identifier probe (`P1-19`).
2. Stand up minimal Tauri v2 + SolidJS + `libmpv` spike repos for **Linux Wayland/NVIDIA (+ Tier-2 XComposite)**, **macOS Metal `vo=gpu-next`**, and **Windows DX11 RTX VSR**.
3. Run trimmed GPLv3 `libmpv` + FFmpeg CI build script measuring raw/compressed sizes (`glslang` vs `shaderc` on Win, CoreText on Mac) and ClearKey/HDR/AV1/PCM fixtures.
4. Measure summed subprocess RSS + cold start on all 3 OSes and evaluate the **Phase 0 Go/No-Go Gate** table (confirm Stack A, calibrate Stack A gates, or pivot to Stack C Qt 6 QML).
