# B1 — NuvioAir Tech Stack Evaluation (1:1 From-Scratch Rebuild of NuvioDesktop `0.1.45-beta`)

> **Date:** 2026-12-25  
> **Grounded Sources (verified directly):**  
> - [a1-shell-design.md](./a1-shell-design.md) — Shell, windowing, design tokens, blur, Lottie, input, gamepad, 32 locales/RTL  
> - [a2-player-media.md](./a2-player-media.md) — `libmpv`, native bridges, `player-ui/`, AutoSync, AudioSync, Watch Party, trailers  
> - [a4-sources-streaming.md](./a4-sources-streaming.md) — Stremio addons, QuickJS plugins, Debrid, `nuvio_engine`, `nuvio-usenet`, media servers, downloads  
> - [a5-accounts-sync-tracking.md](./a5-accounts-sync-tracking.md) — Supabase (40+ RPCs, Realtime), profiles, storage, Trakt/Simkl/MDBList, watch rules, entitlements  
> - [a6-settings-packaging.md](./a6-settings-packaging.md) — 110 settings files, Discord IPC, MPRIS/NowPlaying, updater, Sentry, packaging, installer bloat  
>
> **Estimation Honesty Note:** Measured byte counts from NuvioDesktop `0.1.45-beta` (e.g., `109.98 MB` `libmpv-2.dll`, `51.99–62.38 MB` macOS `libmpv` dylibs, `157–214 MB` installers, `11.80 + 1.77 MB` resources) are **exact verified figures**. Rebuild RAM, cold-start, and final installer ranges for unbuilt stacks are **engineering estimates** separated clearly into *Core-Slim* (slimmed `libmpv`, `librqbit`, on-demand `nuvio-usenet` + `sherpa-onnx`) vs *Full-Bundled* (`ref` `libmpv-2.dll` size baseline) so comparisons stay apples-to-apples.

---

## 1. Executive Verdict

- **Primary Recommended Stack — Stack A (Pragmatic Optimal):**  
  **Rust Core + Tauri v2 (OS WebView: WebView2 / WKWebView / WebKitGTK 4.1) + SolidJS + Native `libmpv` Surface** (with `librqbit` native P2P, optional on-demand `nuvio-usenet` Go sidecar + optional on-demand `sherpa-onnx` shared library).
  - *Why it wins:* Hits the best Pareto trade-off across **installer size** (smallest on Win/macOS — pure app shell ~6–12 MB before `libmpv`), **1:1 visual parity & velocity** (CSS natively implements all 4 `haze` blur radii `14/24/36/56dp`, `gradientMask`, Perlin feathering, spring physics, `1536×1536` 60fps Lottie, **and ports `player-ui/` directly**), **32-locale RTL/Indic/CJK shaping**, **single-repo DX/CI**, and **2–3× lower RAM & faster cold start** than JVM 25 + Skiko + WebView.
  - *Sharpest honest flaw:* **Linux Wayland + NVIDIA + transparent WebKitGTK** remains fragile (`Error 71`, DMABUF crashes, explicit-sync glitches, transparent overlay z-order fights). You must ship runtime env-var guards and an X11/XComposite fallback matrix rather than assuming Wayland "just works."

- **Best Runner-Up — Stack C (Hybrid Zero-WebView Purity):**  
  **Rust Core (via `CXX-Qt` 0.10+) + Qt 6.8/6.9+ (`QtQuick`/`QML` over `QRhi`: D3D11/D3D12/Metal/Vulkan) + `libmpv` (`QQuickRhiItem`) + `quickjs-ng`**.
  - *Decision criterion (choose Stack C over Stack A if):* Zero-WebView single-process purity, **rock-solid native Wayland + NVIDIA compositing with zero WebKitGTK hacks**, and lowest desktop RAM (~55–100 MB idle) / fastest cold start (~0.25–0.55 s) outweigh **+15–25 MB compressed Win/macOS installer overhead**, **higher graphics-interop engineering** (3 native `QQuickRhiItem` backends: D3D11+RTX VSR, Metal+EDR, Vulkan/Wayland), **QML rewrite of `player-ui/` (~4.6k LoC JS)**, and **CMake + Qt 6 + `CXX-Qt` CI packaging complexity**.
  - *Licensing:* Qt 6 core (`QtCore`, `QtGui`, `QtQml`, `QtQuick`, `QtQuick.Effects`, `QtLottie`) is **LGPLv3/GPLv3** — 100% compatible with NuvioDesktop's **GPLv3** license (and GPL-3.0 `nuvio-usenet-engine`) with zero commercial fees.

- **Rejected for primary build:**
  - **Stack B (Pure Rust Native GPU UI — GPUI / Slint / Iced):** Wins raw RAM/cold-start, loses today on 32-locale RTL/BiDi/Indic (`gpui#262` WIP, `cosmic-text`/Slint shaping gaps), missing Lottie, missing turnkey `haze` blur, GPUI Windows still maturing, and 2.5–3.5× UI build cost for 26 routes + 110 settings screens.
  - **Stack D (Rust Core + WinUI 3 / SwiftUI / GTK4):** 3× UI maintenance burden and guaranteed 1:1 visual parity drift.
  - **Stack E (Electron + NAPI-RS):** Best web consistency (Chromium Wayland beats WebKitGTK), fails the core efficiency goal (~220–380 MB idle RAM, +100–130 MB Chromium installer tax).

---

## 2. Quantitative & Qualitative Comparison Matrix

All values target **Windows (x64/arm64)**, **macOS (arm64/x64)**, **Linux (x64/arm64, X11 + Wayland)** at 1:1 parity with NuvioDesktop `0.1.45-beta`.

| Dimension | Ref: NuvioDesktop `0.1.45-beta` (JVM 25 + Compose/Skiko + WebView) | **Stack A (Primary): Rust + Tauri v2 + SolidJS + `libmpv`** | Stack B: Pure Rust GPU (`GPUI` / `Slint` / `Iced`) + `libmpv` | **Stack C (Runner-Up): Rust (`CXX-Qt`) + Qt 6 QML `QRhi` + `libmpv`** | Stack D: Rust + Native OS UIs (WinUI 3 / SwiftUI / GTK4) | Stack E (Control): Electron + Rust NAPI-RS + `libmpv` |
|---|---|---|---|---|---|---|
| **Idle RAM** (est., except Ref) | ~320–550 MB *(JVM `-Xms256m` + Skiko + AWT + pre-warmed WebView)* | **~95–175 MB** *(Rust ~15–25 MB + OS WebView multi-process ~80–150 MB)* | **~25–65 MB** *(single process, zero WebView)* | **~55–100 MB** *(single native process, QML engine)* | **~35–75 MB** *(native toolkit + Rust)* | ~220–380 MB *(Chromium main/GPU/renderer/net)* |
| **4K Playback RAM** (incl. 150 MiB mpv cache) | ~650–1,100 MB | **~280–480 MB** | **~190–340 MB** | **~230–390 MB** | **~200–350 MB** | ~480–850 MB |
| **Cold Start** (to interactive Home) | ~2.0–4.5 s *(JVM + Skiko + bridge + WebView warmup)* | **~0.5–1.1 s** *(Rust instant; OS WebView init dominates)* | **~0.15–0.4 s** | **~0.25–0.55 s** | **~0.2–0.5 s** | ~1.2–2.2 s |
| **Installer: Windows** *(Slim mpv / Ref 110 MB mpv)* | **157–214 MB** *(measured across OSes; MSI exact driver = 109.98 MB `libmpv-2.dll` + JDK 25)* | **~40–65 MB** / ~118–130 MB *(app shell alone: ~6–12 MB)* | ~45–70 MB / ~120–132 MB | **~65–95 MB** / ~138–155 MB *(+~25–35 MB compressed Qt 6)* | ~45–70 MB *(WinAppSDK fw-dep)* / +40 MB self-contained | ~145–185 MB / ~220–245 MB *(+~100 MB Chromium)* |
| **Installer: macOS** *(single-arch dmg)* | **157–214 MB** *(52–62 MB `libmpv` dylibs + 16 MB fat `nuvio_engine` + dual `sherpa-onnx` JARs)* | **~58–75 MB** *(single-arch `libmpv` + ~6–12 MB app)* | ~60–75 MB | **~80–105 MB** *(+Qt 6 frameworks)* | ~60–75 MB | ~160–200 MB |
| **Installer: Linux** *(DEB/RPM sys-linked \| AppImage)* | System-linked `libmpv`+WebKit; still packs JDK 25 + Skiko + `nuvio_engine` + `nuvio-usenet` + `sherpa-onnx` | **~8–14 MB** DEB/RPM \| ~45–80 MB AppImage | **~10–18 MB** DEB/RPM \| ~45–75 MB AppImage | **~10–16 MB** DEB/RPM \| ~55–90 MB AppImage | **~8–14 MB** DEB/RPM | ~110–145 MB DEB/RPM \| ~150–190 MB AppImage |
| **Wayland / Linux Quality** | **Poor** — forced X11, XWayland, XComposite 30fps CPU `overlay-add`, `DISABLE_DMABUF` | **Mixed / Risk** — WebKitGTK + NVIDIA DMABUF `Error 71` & transparent overlay quirks require env guards + fallback | **Very High** *(Vulkan/`wgpu` native Wayland; caveat: GPUI Win WIP)* | **Excellent** *(native Wayland + `QRhi` Vulkan; KDE-grade maturity)* | **Excellent** *(GTK4 native Wayland)* | **Good** *(Ozone/Chromium Wayland ahead of WebKitGTK; video overlay still needs care)* |
| **1:1 Visual Parity Fidelity** *(blur, masks, Lottie, springs, `player-ui`)* | **100%** *(reference)* | **98–100%** *(CSS `backdrop-filter`, masks, `lottie-web`, direct `player-ui/` port)* | **65–82%** *(no turnkey blur/Lottie; transforms gap in GPUI)* | **92–98%** *(`MultiEffect`, `lottietoqml`, QML rewrite of `player-ui/`)* | **60–80%** *(3 UI toolkits drift)* | **100%** *(identical Chromium everywhere)* |
| **32-Locale / RTL / Indic / CJK Shaping** | Good shaping (Skia/HarfBuzz); **desktop RTL root gap** | **Excellent** *(DirectWrite / CoreText / HarfBuzz+Pango + root `dir="rtl"`)* | **Weak–Partial** *(`gpui#262` WIP; Tamil/Bengali & wrapped BiDi fragile)* | **Excellent** *(built-in HarfBuzz + ICU + FriBidi + `LayoutMirroring`)* | **Excellent** *(native OS shaping)* | **Excellent** *(Blink + HarfBuzz + ICU)* |
| **Inline Hero/Hover Trailer** | Win: JNA `mpv` `sw`→Skia; Mac/Lin: `composemediaplayer` | **Hybrid:** `<video>` for H.264/MP4/HLS + `libmpv` fallback for VP9/AV1/MKV/headers | `libmpv` render texture directly inside scene | `libmpv` `QQuickRhiItem` directly inside scene | Per-OS video control (`AVPlayer`, `MediaPlayerElement`, `GStreamer`/`mpv`) | Hybrid `<video>` + `libmpv` fallback |
| **Build & CI Complexity** | **High** *(Gradle + JDK 25 + 3 native C++/ObjC++ bridges + LFS + WiX `upgrade.dll`)* | **Low–Medium** *(Cargo + Vite + Tauri v2; thin OS `libmpv` surface glue)* | **Medium–High** *(3-API zero-copy `wgpu` interop + custom UI primitives)* | **High** *(Cargo + `CXX-Qt` + CMake + Qt 6 SDK + `QQuickRhiItem` 3-API + deployqt)* | **Very High** *(3 UI codebases + 3 toolchains + 3 video hosts)* | **Low–Medium** *(`electron-builder` + NAPI-RS)* |
| **Long-Term Maintainability** | **Medium–Low** *(9,812 LoC C++/ObjC++ JNI bridges, 3-way split, stale docs)* | **High** *(1 Rust core, 1 SolidJS UI, shared `player-ui`, small team velocity)* | **Low–Medium** *(small ecosystem, heavy custom UI maintenance)* | **Medium–High** *(rock-solid Qt ABI, smaller contributor pool than web)* | **Very Low** *(3× cost per feature/fix across 26 routes + 110 settings)* | **High** *(huge ecosystem, fails size/RAM goal)* |

> **Baseline Note (Slim vs Ref `libmpv`):** Every stack inherits the same `libmpv` payload if reusing NuvioDesktop's unstripped `109.98 MB` `libmpv-2.dll`. Real installer wins on Windows/macOS come from **two independent levers**: (1) deleting JDK 25 + Skiko + JVM JARs (Stack choice), and (2) trimming `libmpv` + making `nuvio-usenet` and `sherpa-onnx` on-demand downloadable modules + single-arch macOS builds (Section 6).

---

## 3. Audit-Grounded Analysis of All 5 Stack Architectures

### Requirements Baseline (Non-Negotiables from Audits A1–A6)

Every stack must satisfy:
- **Visual System (A1):** Dark-only + AMOLED (`#000000` bg only), 13 palettes + 3-stop gradient `CUSTOM`, desktop scale (`fontScale = 1.08`, `uiScale = clamp(min(w/1280, h/820), 1.0, 1.18)`), `JetBrains Sans` (400/600/700), 4 `haze` blur radii (`14/24/36/56dp`), `CardDepthEffect` specular sheen + gradient edge, 17-stop Perlin `featherArtwork`, 4-radial `ProfileMeshBackground`, analytical damped-spring `JellyNavigationBar`, `PosterZoomActionOverlay` + disintegration burn, `7 × 1536×1536` 60fps `1.2s` Lottie splashes, 13 rating badges, 8 custom SVGs.
- **Shell & Input (A1, A6):** 26 `AppRoute`s, 4 retained tabs, Sidebar (`68↔192dp`) & TopBar modes, 110 settings source files (split-pane at `960dp`), **32 locales** (`3,478` strings, `10` plurals, `ar`/`he`/`ur` RTL, `ta` Tamil, `bn` Bengali, `zh`/`zh-Hant`/`ja` CJK), dual-mode keyboard/gamepad focus engine (`isNavigationActive` vs `isControllerActive` + Xbox hint bar + 44.1kHz mono WAV SFX at `-15 dB`), Windows tray, multi-monitor maximize fix, aspect-locked PiP (Win/Mac; add Linux if native compositor allows).
- **Player & Media (A2):** `libmpv` (`vo=gpu-next,gpu,`, RTX VSR + RTX True HDR `d3d11vpp` on Win, HDR/EDR `CAEDRMetadata` on Mac replacing deprecated `CAOpenGLLayer`, `avfoundation` `ao-volume` split), ClearKey `demuxer-lavf-o`, `edl://` separate audio, 67 `player-ui` actions + ~165 state fields, external player IPC/telnet handoff, AutoSync V2 (EBML/MP4 + DP + text retimer), AudioSync (headless `libmpv` PCM + Silero VAD v5 + FFT + optional `sherpa-onnx` Zipformer), Watch Party (Supabase Realtime + drift loop).
- **Sources & Accounts (A4, A5):** Stremio addons, QuickJS plugins (`cheerio`, CryptoJS/WebCrypto, `fetch`), Debrid (TorBox/Premiumize/hidden RD), P2P, Usenet, Jellyfin/Emby/Plex/Silo, HTTP/P2P downloads (+ fix desktop subtitle bundling), Supabase (40+ RPCs, Phoenix heartbeat replay, fallback/cooldown), 6 profiles + PIN, Trakt/Simkl/MDBList, membership entitlements, Discord IPC, MPRIS2/NowPlaying/SMTC, keep-awake, Sentry, auto-updater.

---

### 3.1 Stack A (Primary Recommended): Rust Core + Tauri v2 + SolidJS + Native `libmpv` Surface

#### Frontend Choice: SolidJS vs Svelte 5
- **Pick SolidJS** over Svelte 5 (both are orders of magnitude lighter than React; no VDOM).
  - **SolidJS** (~7 KB gz): fine-grained signals map 1:1 to high-frequency 250ms/500ms `playerUpdate` ticks, virtualized stream rows (`SourceRowEstimatedHeight = 116px`), drag-scroll offsets, and damped-spring `JellyNavigationBar` frames without component re-render churn. JSX + TypeScript closely matches modern contributor expectations and pairs cleanly with `@tanstack/solid-virtual`.
  - **Svelte 5** (~10–15 KB gz): equally viable if team prefers `.svelte` SFCs + built-in transitions (`transition:fade` / `spring`). Difference is DX, not performance.

#### Critical Deep Dive: Single-WebView vs Dual-Layer Transparency on Linux / Wayland / NVIDIA
This is the **#1 architectural risk** of Stack A. Audit A2 documents why NuvioDesktop ended up with 9,812 LoC of native bridge code and a fragile Linux XComposite hack:

| OS | Surface Topology | Status & Real-World Behavior |
|---|---|---|
| **Windows** | Single main window HWND → child `libmpv` HWND (`vo=gpu-next,gpu,`, `d3d11`, RTX VSR/True HDR) underneath a **transparent WebView2** child HWND (`DefaultBackgroundColor = {0,0,0,0}`), OR single WebView2 using transparent punch-through CSS when player route is active. | **Production-solid.** DWM composites WebView2 alpha over GPU `libmpv` with zero airspace jitter and zero CPU copy. Preserves RTX VSR & True HDR (`d3d11vpp`). Supports `WM_NCHITTEST`/`WM_SIZING` aspect-locked PiP natively. |
| **macOS** | Single `NSWindow` → native `libmpv` **Metal** layer (`CAMetalLayer` / MoltenVK or `vo=libmpv` Metal — **replaces ref's deprecated `CAOpenGLLayer`!**) underneath a **transparent `WKWebView`** (`drawsBackground = NO`). | **Production-solid.** Core Animation composites `WKWebView` cleanly over Metal HDR/EDR video (`CAEDRMetadata`, `kCGColorSpaceITUR_2100_PQ`). Preserves transparent titlebar drag region (`y <= 28dp && x >= 80dp`), traffic lights, and aspect-locked PiP. |
| **Linux (X11 & Wayland)** | **THE TRAP:** Transparent **WebKitGTK 4.1** over a Wayland subsurface (`libmpv`) **breaks on NVIDIA + Wayland** with: (1) `Error 71 (Protocol error)` from DMABUF explicit-sync mismatches, (2) black corners / frame ghosting on transparent windows, (3) subsurface z-index / alpha-punching bugs where video punches a black hole or ignores CSS overlays. | **Needs explicit 2-tier runtime strategy — NO silver bullet inside WebKitGTK!** |

**Single-WebView (App + Player) vs Dual-WebView (App WebView + Player WebView):**
- **Single-WebView (Recommended for Windows & macOS):** Tauri's main WebView stays transparent on `PlayerRoute` with `body { background: transparent }` showing `libmpv` mounted directly behind it; on non-player routes `body` paints `#0D0D0D` / `#000000`. Eliminates **one full WebView process tree** (~40–80 MB RAM saved vs NuvioDesktop's Skia+WebView2 split!), removes IPC serialization latency, and eliminates WebView2 warmup delays on player open.
- **Linux Runtime Strategy (Honest Engineering Plan):**
  1. **Before `gtk_init` / Tauri init**, apply NVIDIA/compositor quirk detection (pattern used by `webkit2gtk_nvidia_quirk`): set `__NV_DISABLE_EXPLICIT_SYNC=1` when NVIDIA + Wayland is detected; only set `WEBKIT_DISABLE_DMABUF_RENDERER=1` as a detected/config fallback (minor raster cost, keeps transparency alive!). **Never** blindly set `WEBKIT_DISABLE_COMPOSITING_MODE=1` unless falling back to Tier 2, because disabling compositing **destroys window transparency**.
  2. **Tier 1 (Default — Native Wayland / Working X11 Composite):** `libmpv` renders to a Wayland subsurface (or `wl_subsurface` positioned via `libmpv` `gpu-context=waylandvk`/`wayland`) directly beneath the transparent WebKitGTK layer.
  3. **Tier 2 (Auto-fallback / Broken NVIDIA X11/XWayland toggle):** Reuse NuvioDesktop's proven **XComposite + `webkit_web_view_get_snapshot()` → `mpv overlay-add`** *only for the player route* (with an opaque normal main window everywhere else). Note: exposes a user-facing fallback toggle in *Settings → Advanced → Video/Renderer* (replacing the JVM Windows OpenGL toggle concept cleanly).
  - *Alternative escape hatch if Linux users hit unfixable WebKitGTK bugs:* evaluate **CEF**? **No** — adding CEF turns Stack A into Stack E (Electron). If Linux zero-workaround perfection is non-negotiable, **choose Stack C (Qt 6 `QRhi`) instead**.

#### Inline Hero & Hover Trailer Playback: HTML5 `<video>` vs `libmpv`
Audits A1/A2 show inline muted trailers (Hero banner + Hover preview card `500–5000ms` delay) come from **InnerTube YouTube extraction** (separate adaptive video+audio streams, or HLS manifest on non-Windows, VP9/AV1/H.264/MP4/WebM):
- **Do NOT assume HTML5 `<video>` covers 100% of trailers:**
  - **macOS `WKWebView`:** weak/absent VP9 & AV1 software/WebM edge support depending on macOS version/hardware; no native DASH/separate-stream muxing without JS MSE (`dash.js`/custom append); custom `Referer`/`User-Agent`/IP-bound headers blocked by CORS!
  - **Linux `WebKitGTK 4.1`:** relies on host `gstreamer1.0-plugins-good`/`gstreamer1.0-libav` — fails silently when codecs missing; CORS blocks arbitrary headers.
  - **Windows `WebView2`:** H.264/HEVC/VP9/AV1 hardware decode works nicely *only* if CORS/headers allow and streams are muxed or fed via MSE.
- **Recommended Hybrid Trailer Architecture (Ponytail rung 3 → fallback):**
  1. Prefer **HTML5 `<video muted playsinline>`** (zero extra `libmpv` instance, GPU-composited cleanly under CSS rounded corners/masks/Ken-Perlin feathering!) whenever the extracted stream is a **single muxed MP4/H.264 or CORS-compatible HLS** supported by `video.canPlayType(...)` (covers most macOS/Linux HLS streams immediately!).
  2. **Fallback to a lightweight headless `libmpv` software/shared-texture instance** (reusing ref's `vo=libmpv` `sw`/`bgr0` → capped `1280×720` or `1920×1080` WebGL/2D `<canvas>` texture on Windows, max 1 active preview instance, torn down immediately on hover-out) when YouTube returns **separate video+audio** (`visionos` client), non-CORS URLs requiring `User-Agent`/headers, or unsupported codecs. Wait: using a Rust-side localhost Range-header proxy (already negligible via `axum`/`hyper`) lets `<video>` bypass CORS/header blocks for muxed MP4/HLS too!

#### Exact Parity Check on Stack A
- **Visual design system (A1):** `backdrop-filter: blur(14/24/36/56px)` (note: match `StreamsTabletLayout` `56dp` fixed `0.66x` scale effortlessly), `mask-image` for 17-stop Perlin feathering, `background-clip: text` / SVG mask for `gradientMask`, 4-radial CSS gradients for `ProfileMeshBackground`, CSS/JS damped springs for `JellyNavigationBar`, Web Animations / Canvas ash disintegration for `PosterZoomActionOverlay`, **`lottie-web` (canvas/SVG light build, ~45 KB gz)** plays all 7 `1536×1536` 60fps `1.2s` JSON splashes identically.
- **`player-ui/` direct reuse (A2):** Existing `controls.html`, `controls.css`, `controls.js`, `party.css`, `party.js`, `loading-indicator.js` (0.33 MB) port almost verbatim into the SolidJS player route — **fixing** the duplicate `nuvioNativeViewportChanged`/`nuvioNativeResizeEnded` overwrite (`controls.js:2463` vs `3924`) and switching from stringified 165-field JSON injection to typed Tauri IPC commands/channels (eliminating JS serialization overhead!).
- **32-locale / RTL / Indic / CJK (A1):** OS browser engines ship battle-tested **HarfBuzz + DirectWrite / CoreText / Pango + ICU BiDi**. Setting `<html dir="rtl">` dynamically for `ar`/`he`/`ur` (while forcing `dir="ltr"` on player timeline/gestures/controls per A1 §5.3) **fixes NuvioDesktop's missing desktop root RTL flip**. Tamil (`ta`), Bengali (`bn`), Simplified/Traditional Chinese (`zh`/`zh-Hant`), Japanese (`ja`) shape perfectly out of the box.
- **Gamepad / Keyboard / Audio SFX (A1):** Rust `gilrs` emits events via Tauri Channel to a tiny SolidJS spatial focus controller (only 4 routes need spatial focus: `Tabs`, `Catalog`, `FolderDetail`, `EntityBrowse`, matching A1 §4.3 — native DOM focus handles the rest!) + `rodio`/`cpal` plays the exact 3 mono 44.1kHz WAVs at `-15 dB`.

#### Stack A Verdict Summary
- **Pros:** Smallest Win/macOS installer, zero JVM/Skiko/Chromium bloat, fastest 1:1 rebuild velocity, verbatim `player-ui` reuse, perfect text shaping/RTL/CSS blur/Lottie, clean Rust core.
- **Cons:** Multi-process WebView RAM (~95–175 MB idle vs pure native ~25–100 MB), Linux WebKitGTK+NVIDIA+Wayland transparency fragility requiring quirks/fallback tier, trailer VP9/separate-stream fallback still needs `libmpv` or proxy.

---

### 3.2 Stack B: Pure Rust Native GPU UI (`GPUI` vs `Slint` vs `Iced`) + Rust Core + `libmpv` Render API

Zero WebView, single process, lowest theoretical RAM (~25–65 MB idle) and cold start (~150–400 ms). **Brutal audit against NuvioDesktop parity requirements:**

| Criterion | `GPUI` (standalone `zed-industries/gpui`, Apache-2.0) | `Slint` (`.slint` DSL, GPLv3 / dual-licensed) | `Iced` (Elm-arch over `wgpu`, MIT) |
|---|---|---|---|
| **OS Maturity (Win / macOS / Linux)** | macOS Metal **stable**; Linux Vulkan (X11+Wayland) **stable**; **Windows DirectX still pre-production / maturing** (visual & window-management edge gaps). | Win/macOS/Linux **production-stable** (desktop + embedded). | Win/macOS/Linux **stable** via `winit` + `wgpu`. |
| **32-Locale BiDi / RTL (`ar`, `he`, `ur`)** | **Unfinished.** Tracking issue `gpui#262` covers BiDi index-to-X mapping, wrapped multi-line ordering, caret & alignment — still WIP. | **Partial.** Requires explicit manual layout direction + careful auditing of complex BiDi wrapping & mixed-script strings. | **Partial.** Inherits `cosmic-text` limitations around complete BiDi paragraph/caret/UI-mirroring polish. |
| **Indic & CJK (`ta`, `bn`, `zh`, `zh-Hant`, `ja`)** | CJK works via font fallback; **Tamil/Bengali** complex conjunct/vowel reordering fragile across backends. | CJK works with explicit font setup; **Tamil/Bengali** cluster shaping needs manual verification & platform fallback config. | CJK works via `cosmic-text`; **Tamil/Bengali** shaping gaps remain risky across all 3 OSes. |
| **CSS-Grade `haze` Blur (`14/24/36/56dp`)** | OS window acrylic/vibrancy exists (with Win11 teardown/blur bug history), **no general arbitrary layered backdrop-blur primitive** for modals (`36dp` PosterZoom, `56dp` Streams). | Opacity/clip layers native, **no turnkey cross-platform arbitrary-subtree backdrop blur** matching Haze. | **No built-in backdrop blur**; must write custom multipass WGSL Kawase/Gaussian blur + offscreen render-target capture. |
| **`1536×1536` 60fps Lottie (7 splashes)** | **None built-in.** Custom Lottie JSON→GPU tessellator required (weeks of work or embed `skia`/`thorvg` C++ lib!). | **None built-in.** Must hand-port animation to `.slint` property animations or wrap C++ `thorvg`/`rlottie`. | **None built-in.** Custom `Canvas` parser or C++ `thorvg`/`rlottie` FFI. |
| **Rich Media Grids, PiP, Visual Effects** | Tailwind-like `div()` styling fast, **but** arbitrary element rotation/scaling transforms missing/constrained (blocks `PosterZoomActionOverlay` lift, `JellyNav` distortion, ash disintegration!). | Good declarative UI; lacks rich prebuilt virtualized poster carousels, shared-element zoom, drag-scroll inertia, & disintegration shader effects — all hand-built. | `Canvas` + custom widgets possible, sparse high-polish media-app widget ecosystem; heavy Elm-message boilerplate for 110 settings screens. |
| **Zero-Copy `libmpv` ↔ `wgpu` Interop** | `wgpu`/Metal/DX12/Vulkan **NOT** natively supported by `libmpv` out of the box! Requires custom unsafe interop: `IOSurface` (macOS), D3D11/12 shared NT handle (Windows), `VK_KHR_external_memory_fd` DMA-BUF (Linux), or caller-owned Vulkan (`mpv_wgpu` / custom C glue). High risk of driver bugs on multi-GPU laptops. | Same interop problem (no native `libmpv` render node inside Slint). | Same interop problem (`mpv_wgpu` crates exist as thin community helpers, far behind `libplacebo` HDR/RTX VSR completeness). |
| **Effort Multiplier (26 routes + 110 settings + `player-ui`)** | **~2.5–3.5×** Stack A (must rebuild entire `player-ui` 4.6k LoC, settings widgets, virtualization, Lottie, blur, BiDi, Windows fixes). | **~2.5–3×** Stack A (must rebuild `player-ui`, blur, Lottie, media carousels, Indic testing). | **~3–3.5×** Stack A (most boilerplate + custom shaders + text/a11y plumbing). |

#### Stack B Verdict
- **Brutal truth:** Pure Rust GPU UI is **not ready for 1:1 visual + 32-locale parity of a complex media app like NuvioDesktop in late 2026** without adding C++ libs (`thorvg`/`harfbuzz`/`libmpv` interop) and paying a massive custom-UI tax — defeating Rust minimalism! Revisit in 12–18 months only if `gpui` finishes Windows DX maturity, `gpui#262` BiDi, arbitrary transforms, and backdrop blur.

---

### 3.3 Stack C (Best Runner-Up): Rust Core (`CXX-Qt`) + Qt 6 QML (`QRhi`) + `libmpv` + `quickjs-ng`

#### Hybrid (`CXX-Qt` + Rust Core) vs Pure C++20
- **Pure C++20 + Qt 6:** Simpler single-language build (CMake only, zero Rust↔C++ glue). *Downsides:* manual memory safety risk on untrusted addon/NZB/MKV/MP4/JS-plugin/HTTP inputs; heavier async HTTP/WebSocket/Supabase/BitTorrent (`libtorrent` adds bloat & C++ build pain vs `librqbit`); `vcpkg`/`Conan` friction across 6 OS/arch targets.
- **Hybrid Rust Core (`CXX-Qt` 0.10+, KDAB-backed) + Qt 6.8/6.9+ QML *(preferred form of Stack C)*:**
  - `CXX-Qt` generates real `QObject` subclasses whose business logic, Tokio async runtimes, `rquickjs`, `librqbit`, Supabase, AutoSync, and SQLite live safely in Rust while exposing reactive properties/signals/slots/models to QML.
  - Tradeoff: adds dual-toolchain build (Cargo + CMake + Qt 6 SDK) and slightly steeper onboarding. *(Note: The Qt Group's official **Qt Bridge for Rust** is an emerging alternative targeting pure-Rust QML workflows, while `CXX-Qt` 0.10+ is more battle-tested for deep C++/Qt graphics interop like `QQuickRhiItem` + `libmpv`.)*

#### Deep Dive on Qt 6 Capabilities vs NuvioDesktop Requirements
- **True Native GPU Performance & RAM:** Single native process (**~55–100 MB idle**, **~230–390 MB 4K playback**, **~250–550 ms cold start**). Eliminates JVM, Skiko, **AND** every WebView process!
- **Wayland / NVIDIA / Linux:** **Best in class.** Qt 6 runs natively on Wayland (it literally powers KDE Plasma 6) over `QRhi` Vulkan with zero WebKitGTK DMABUF `Error 71`, zero XComposite CPU snapshot hack, and zero transparent-window ghosting.
- **32-Locale / BiDi / RTL / Indic / CJK:** **First-class.** Built-in HarfBuzz + ICU + FriBidi + `LayoutMirroring.enabled` flips the entire UI cleanly for `ar`/`he`/`ur` (while forcing `LayoutMirroring.enabled: false` on player timeline/gestures). Tamil (`ta`), Bengali (`bn`), CJK shape flawlessly.
- **`haze` Blur (`14/24/36/56dp`):** `QtQuick.Effects.MultiEffect` (`blurEnabled: true`, `blurMax: 64`, `autoPaddingEnabled`) runs hardware-accelerated on `QRhi` (D3D11/D3D12/Metal/Vulkan) as a declarative QML item — genuine 1:1 visual parity with `haze`!
- **`1536×1536` 60fps Lottie:** `Qt Lottie Animation` (`qt6-lottie`) renders Bodymovin JSON natively; better yet, Qt's build-time **`lottietoqml`** converts all 7 `splash*.json` directly into compiled QML GPU shapes (zero runtime JSON parser overhead!).
- **Native `libmpv` Surface Integration — The Real Engineering Tax!**
  - **TRAP:** Legacy `QQuickFramebufferObject` (used by older `MpvQt` examples) **ONLY works under OpenGL**! Forcing `QSG_RHI_BACKEND=opengl` kills native Metal HDR/EDR on macOS, breaks D3D11 RTX VSR / True HDR on Windows, and degrades Vulkan performance on Wayland!
  - **Correct Qt 6 path:** Implement a custom **`QQuickRhiItem` + `QQuickRhiItemRenderer`** wrapping `libmpv` across **3 native graphics APIs**:
    1. **Windows:** `MPV_RENDER_PARAM_D3D11_CTX` / D3D11 shared `ID3D11Texture2D` → `QRhiTexture` (preserves `d3d11va` + `d3d11vpp` RTX VSR/True HDR!).
    2. **macOS:** `libmpv` Metal / `IOSurface` → `MTLTexture` → `QRhiTexture` (eliminates deprecated `CAOpenGLLayer`, enables native EDR/PQ!).
    3. **Linux:** `MPV_RENDER_PARAM_VULKAN_INIT` / caller-owned `VkImage` + semaphore sync → `QRhiTexture` (true zero-copy VAAPI/DMA-BUF on Wayland!).
  - *Honest effort:* ~1,200–2,000 LoC of careful graphics-API glue (comparable in complexity to *one* platform bridge in ref, but unified inside a single GPU scene graph with no WebView/XComposite!).
- **Licensing (LGPLv3 / GPLv3):** NuvioDesktop is **GPLv3** (and `nuvio-usenet-engine` is GPL-3.0). Open-source Qt 6 modules (`QtCore`, `QtGui`, `QtQml`, `QtQuick`, `QtQuick.Effects`, `QtLottie`) are **LGPLv3/GPLv3** — legally compatible with **zero commercial license cost**. Dynamic linking satisfies LGPLv3 relinking cleanly (and enables small Linux distro packages). Include Qt attribution & license texts in *Licenses & Attributions*.
- **Installer Size:** Adds **~25–45 MB uncompressed (~15–25 MB compressed)** of Qt 6 DLLs/frameworks on Windows/macOS (0 MB extra on Linux DEB/RPM using system `qt6-*` packages). Heavier than Tauri v2 on Win/macOS, dramatically lighter than JVM 25 + Skiko or Electron.
- **DX & Maintainability:** **No reuse of `player-ui/` HTML/CSS/JS** — rewrite `controls.js`/`party.js` (~4,600 LoC) in QML (side benefit: eliminates duplicate window hooks and 165-field JSON bridge!). CI requires Qt 6 SDK (`aqtinstall`), CMake, `windeployqt`, `macdeployqt`, plus Cargo + `CXX-Qt` — noticeably heavier CI than Tauri v2.

#### Stack C Verdict
- **Best alternative if zero-WebView purity + native Wayland/NVIDIA perfection + single-process RAM beat installer size & web-UI velocity.**

---

### 3.4 Stack D: Rust Core + Native Platform UIs (WinUI 3 / SwiftUI / GTK4-libadwaita)

- **Strengths:** Lowest native UI overhead (~35–75 MB idle), authentic OS look & feel (Windows Mica/SMTC, macOS Liquid Glass/NowPlaying, GNOME libadwaita/MPRIS2), native platform accessibility & complex-script shaping, native `libmpv` child surfaces on GTK4 Wayland / AppKit / Win32.
- **Quantified 3× Maintenance Burden (from Audits A1, A2, A6):**
  - **26 routes × 3 UI frameworks** = 78 screen implementations.
  - **110 settings files × 3 UI frameworks** = ~330 settings view/dialog modules.
  - **Complex custom widgets × 3:** 13-palette + 3-stop gradient theming, `CardDepthEffect` specular sheen, `JellyNavigationBar` damped springs, `PosterZoomActionOverlay` + disintegration burn, 3-rail Subtitle panel, virtualized stream rows with badge packs, Watch Party panel, hybrid spatial gamepad focus + Xbox hint bar.
  - **1:1 visual parity risk: Critical.** WinUI 3 (XAML), SwiftUI (declarative macOS), and GTK4 (CSS/Blueprint/libadwaita) have incompatible layout/animation/blur/scroll semantics. Identical pixel-level spacing, spring curves, and `haze` radii quickly collapse into "3 different apps sharing a backend."
- **Verdict:** **Reject.** Justifiable only if a 3-platform team intentionally abandons 1:1 cross-platform parity in favor of OS-idiomatic design.

---

### 3.5 Stack E (Baseline Control): Electron + Rust NAPI-RS

- **Strengths:** Single **Chromium** engine across Windows/macOS/Linux — guarantees 100% identical CSS, fonts, RTL/BiDi, `lottie-web`, `<video>` codecs (better than WKWebView/WebKitGTK), faster Wayland/Ozone maturity than WebKitGTK, and trivial `player-ui/` port. Mature `electron-builder` + `napi-rs` DX.
- **Why it violates "lightest, fastest, most efficient":**
  - **Installer bloat:** Bundles full Chromium + Node.js/V8 (**~95–130 MB compressed** / **~250–350 MB unpacked** *before* `libmpv`, P2P, Usenet, QuickJS, or assets!). On Linux DEB/RPM it balloons from ~10 MB to **~110–145 MB**. On Windows with ref `libmpv-2.dll`, installers *exceed* NuvioDesktop (`~220–245 MB` vs `157–214 MB`)!
  - **RAM bloat:** Idle multi-process Chromium + Node + Rust hits **~220–380 MB** (4K playback **~480–850 MB**), barely saving memory over JVM 25 + Skiko and **2–3× heavier than Stack A / 3–4× heavier than Stack C**.
  - **Cold start:** ~1.2–2.2 s (V8 + Chromium multi-process launch).
- **Verdict:** **Reject** — violates the foundational goal of NuvioAir.

---

## 4. Backend / Core Runtime Evaluation (Rust vs Go vs C++20 vs Zig)

### Cross-Language Scorecard for NuvioAir Subsystems

| Subsystem (Audited Requirement) | **Rust (Recommended)** | Go | C++20 | Zig |
|---|---|---|---|---|
| **`libmpv` FFI + surface hosting + RTX VSR (`d3d11vpp`)** | **Strong.** Thin `bindgen`/`libloading` dynamic loader (preserves Win `LoadLibraryExW` + `setlocale(LC_NUMERIC,"C")`!). Zero GC pauses. | **Poor.** CGo per-call overhead + `runtime.LockOSThread()` traps for AppKit/GTK/Win32 UI threads + GC latency spikes during render callbacks. | **Best raw API.** Zero-friction native headers; manual memory safety risk. | **Strong.** First-class `@cImport`, tiny binaries; immature GUI/platform glue libs. |
| **QuickJS plugin runtime (`cheerio` + CryptoJS/WebCrypto + `fetch`)** | **Best.** `rquickjs` (`quickjs-ng` fork) w/ real heap/stack/interrupt limits (fixes ref's no-op sandbox!), `scraper` CSS selectors (fixes ref's broken `parent`/`children`/`filter`!), `ring`/`rustcrypto` (MD5/SHA/HMAC/PBKDF2/AES/RSA/ECDSA). | Weak. `goja`/CGo QuickJS less ergonomic, higher GC/CGo overhead per DOM call. | Good. Direct `quickjs-ng` C API; extra plumbing for HTML parsing (`lexbor`) & TLS/HTTP `fetch`. | Decent via `@cImport`; missing mature CSS-selector HTML DOM crate. |
| **AutoSync V2 (Range EBML + MP4 `moov` + banded DP + retimer)** | **Best.** Zero-cost parsers + `reqwest` Range + deterministic banded DP (`BAND_RADIUS=28`), zero GC stalls, memory-safe on malformed MKV/MP4 headers. | Good. Easy HTTP/parsers, slight GC churn during large cue arrays. | Strong perf; **memory-safety risk** parsing untrusted remote MKV/MP4 bytes. | Strong perf; immature HTTP/Range ecosystem. |
| **AudioSync (headless `mpv` PCM + Silero VAD v5 + FFT + `sherpa-onnx`)** | **Best.** Pure-Rust Silero VAD v5 loading exact `487 KB` `silero_vad_v5_16k.bin` (`NSVAD16\0`, ~0.4M MACs/chunk!), `rustfft` masked Pearson across 7 FPS ratios, `sherpa-onnx` crate (`features = ["shared"]`, optional lazy download!). | Weak for DSP/ONNX; CGo glue to `sherpa-onnx` & `libmpv` clunky. | Strong (`fftw`/`eigen`/native `sherpa-onnx` C++ API); heavy build/pkg matrix. | Awkward C++ `sherpa-onnx` interop (no C++ ABI stability). |
| **P2P BitTorrent (`nuvio_engine` vs native)** | **Best.** **`librqbit`** pure Rust: **all 6 OS/arch targets**, sequential piece scheduler + `axum` HTTP `206 Range` server, **~13–20 MiB idle RSS**, small binary footprint (vs `11.35–15.98 MB` `nuvio_engine`!). | Decent (`anacrolix/torrent`), larger GC heap + ~15–25 MB binary. | `libtorrent-rasterbar` heavy (~10–15 MB + Boost/OpenSSL build pain). | No production BitTorrent streaming library. |
| **Usenet / NNTP / yEnc / RAR5 / 7z streaming** | Good long-term (`tokio`+`rustls`+`yencoding`+`nzb-rs`+`zesven`+`nzbdav-rar` patterns); **high v1 rewrite effort** for RAR5/7z AES lazy extent mapping. | **Best for v1 reuse.** Existing GPL-3.0 **`nuvio-usenet`** sidecar (`usenet-desktop-7aa1cabcf859a259`, `rapidyenc` SIMD, RAR4/5, 7z, `BDMV/STREAM`, hole-filling) runs cleanly out-of-process! | Viable, no drop-in parity with `nuvio-usenet`. | No mature NNTP/RAR5/7z streaming crates. |
| **Supabase (Auth/PostgREST/Realtime WS), Trakt, Simkl, MDBList, TMDB, Media Servers** | **Best.** `tokio` + `reqwest` (`rustls`) + `tokio-tungstenite` (Phoenix heartbeat replay) + `serde` typed DTOs for all 40+ RPCs. | Strong (`net/http`, `gorilla/websocket`), weaker null/union DTO ergonomics than `serde`. | Weak DX (`libcurl`/`Boost.Beast`, verbose JSON DTOs). | Immature HTTP/2 + WS + TLS ecosystem. |
| **Storage, Keyring, Discord IPC, MPRIS/SMTC/NowPlaying, Gamepad, WAV, Updater** | **Best unified ecosystem.** `rusqlite`, `keyring`, `souvlaki`, `gilrs`, `rodio`/`cpal`, `sentry`, pure-stdlib IPC pipe/Unix socket, `tauri-plugin-updater` / Ed25519+SHA-256. | Weak desktop peripheral crates (`gilrs`/audio/SMTC/NowPlaying require CGo). | Good OS APIs; fragmented cross-platform wrappers & package managers. | Missing mature desktop peripheral ecosystem. |
| **Binary Size & Memory Overhead** | **Smallest + zero GC** (~4–10 MB core logic stripped w/ LTO). | Larger (~10–18 MB runtime/GC baseline per binary). | **Smallest** (~3–8 MB core logic). | **Smallest** (~2–6 MB core logic). |

### Backend Verdict: **Rust Core + Optional Isolated Go `nuvio-usenet` Sidecar (v1)**

Two key deep-dive decisions grounded directly in Audit A4:

1. **P2P: `librqbit` (Default) vs `nuvio_engine`:**
   - Audit A4 verifies NuvioDesktop bundles `nuvio_engine` via JVM wrapper jar `nuvio-engine-jvm-0.1.9.jar` (`11.35 MB` Win x64, `11.81 MB` Linux x64, **`15.98 MB` fat macOS**, **no Win/Linux ARM64**, and **no public C ABI header documented in the checkout**).
   - **`librqbit`** eliminates the proprietary opaque binary, shrinks binary size dramatically, supports **all 6 OS/arch targets** (including Windows/Linux ARM64!), delivers built-in HTTP `206 Range` sequential streaming at **~13–20 MiB idle RSS**.
   - *Verification checklist before locking `librqbit`:* confirm BTv2 (`btmh:1220...`) infohash handling (Audit A4 §5.3), base32→hex conversion, hard disk-cache cap (`2/5/10 GiB` + `reclaimDiskCache`), and RAM-only mode (`clamp(ram/8, 128 MiB, 2 GiB)`). Keep a thin internal `P2pBackend` trait *only* if a public `nuvio_engine` C ABI later becomes available.

2. **Usenet: Reuse `nuvio-usenet` Go Sidecar (v1, On-Demand Downloadable) vs Pure Rust NNTP/yEnc:**
   - **v1 decision (Ponytail: reuse proven GPL-3.0 engine!):** Reuse `NuvioMedia/nuvio-usenet-engine` (`usenet-desktop-7aa1cabcf859a259`, stdin JSON bootstrap, stdout `{"protocol":1,"port":...}`, Bearer loopback HTTP API).
     - Preserves **100%** parity (`rapidyenc` SIMD, RAR4/5 + 7z LZMA/AES stored-extent lazy decryption, `BDMV/STREAM`, `fastMkvStartup`, hole filling, diagnostics, error headers).
     - Isolates Go GC heap (`96/144/224 MiB`) and crashes from the Rust core; stdin EOF automatically reaps the sidecar on crash/exit.
     - **Installer win:** Make `nuvio-usenet` **downloaded on first Usenet opt-in** (SHA-256 verified, cached in versioned content-addressed dir matching `DesktopCache`), since `enabled` defaults to `false`! *(Rebuild from upstream Go source to add `windows-arm64` and `linux-arm64` slices — ref only ships x64 on Win/Linux.)*
   - **Phase 2 option:** Port to pure Rust (`tokio` + `rustls` + `yencoding` + `nzb-rs` + `nzbdav-rar`-style + `zesven`) only if eliminating Go runtime/process overhead justifies the RAR5/7z AES extent-mapping rewrite cost.

---

## 5. Exact Crate & Library Selections (Primary Stack A)

| Domain | Selected Crate / Library | Notes & Audit Alignment |
|---|---|---|
| **App Shell & IPC** | `tauri` v2 + `solid-js` + `@tanstack/solid-virtual` + `vite` | Typed Tauri Channels replace 165-field JSON string pushes; single-instance via `tauri-plugin-single-instance` (fixes A1 §2.6 gap!). |
| **Windowing / Chrome / Tray** | `tauri` + `tauri-plugin-window-state` + `tauri-plugin-tray` + `windows-sys` / `objc2` | Custom Win32 borderless fullscreen (`-1px` nudge fix!), DWM dark chrome (`#0D0D0D`/`#F5F7F8`), macOS `fullWindowContent` + double-click titlebar + `NSAppearanceNameDarkAqua`, Windows `close_to_tray`, `nuvio://`/`stremio://` Windows registry + macOS/Linux handlers (fixes A1 §2.7!). |
| **Video Engine** | Thin `libmpv` C-FFI crate (`libloading` dynamic on Win + linked/rpath on Mac/Lin) | Preserves Win `LoadLibraryExW`, `setlocale(LC_NUMERIC, "C")`, `vo=gpu-next,gpu,`, RTX VSR/True HDR `d3d11vpp`, macOS Metal (replaces deprecated `CAOpenGLLayer`!) + `avfoundation` `ao-volume` split + `CAEDRMetadata`, ClearKey `demuxer-lavf-o`, fixed `reconnect_on_http_error=408,...`. |
| **Lottie & Visuals** | `lottie-web` (canvas/SVG light) + pure CSS | 7 `1536×1536` 60fps `1.2s` splashes; CSS `backdrop-filter: blur(14/24/36/56px)`, `mask-image`, spring physics, canvas ash burn. |
| **HTTP / DNS / WS** | `tokio` + `reqwest` (`rustls-tls`) + `hickory-resolver` + `tokio-tungstenite` | Custom DNS sorter: IPv4-first for addons/APIs (`DesktopIPv4FirstDns`), **IPv6-aligned** for YouTube extraction on Windows dual-stack (A2 §9.1!). Phoenix WS heartbeat replay (`RealtimeSocketFactory` parity). |
| **JS Plugin Runtime** | `rquickjs` (`quickjs-ng`) + `scraper` + `ring` / `rustcrypto` | Bytecode cache, **real heap/stack/CPU-interrupt sandbox** (fixes A4 §2.3!), full `cheerio` DOM parity (`parent`/`children`/`filter` fixed!), raw `bodyBytes` binary `fetch()` (fixes A4 §2.4!), `TMDB_API_KEY` permission-gated. |
| **Regex & Ranking** | `regex` + `fancy-regex` *(only for `StreamAutoPlaySelector` negative-lookahead quirk)* | Linear-time NFA matches RE2J guarantees for Usenet ranking rules (max 256 chars, no ReDoS). |
| **AutoSync V2** | Custom ~500-LoC EBML + MP4 `moov` parser over `reqwest` Range + banded DP | Matches A2 §6 (`512 KiB` head / `4 MiB` tail / `24 MiB` cap / `16` requests / `7s` timeout / `BAND_RADIUS=28`), SRT/VTT/ASS in-place retimer + `chardetng` (plus Ktuvit double-encoded Hebrew fixer!). |
| **AudioSync** | Headless `libmpv` (`ao=pcm`) + pure-Rust Silero VAD v5 + `rustfft` + `sherpa-onnx` (`shared`, optional) | Reuses exact bundled `silero_vad_v5_16k.bin` (`487 KB`, `NSVAD16\0`); lazy-downloads `sherpa-onnx` + 74 MB int8 Zipformer ORT model only when user enables AudioSync. |
| **P2P & Usenet** | `librqbit` (built-in) + `nuvio-usenet` Go sidecar (optional on-demand download) | `librqbit` sequential + `206 Range` HTTP; Go sidecar preserves 100% Usenet parity w/ zero core bloat. |
| **Local Storage & Secrets** | `rusqlite` (bundled, WAL) + `keyring` + one-shot `.properties` importer | Encrypted secrets via DPAPI/CredMan, macOS Keychain, Linux SecretService (fixes A5 §1.5/§2.2 plaintext creds!). Imports existing NuvioDesktop `0.1.45-beta` `.properties` on first launch. |
| **OS Media & Awake** | `souvlaki` + `keepawake` | Adds **Windows SMTC** (missing in ref!), fixes **Linux MPRIS2** `Position`/`Seek`/`Rate`/`Volume` stubs (A6 §3.2!), macOS `MPRemoteCommandCenter` + `caffeinate`, Linux dual D-Bus + `systemd-inhibit`. |
| **Discord IPC** | ~120-LoC pure stdlib (`tokio::net::windows::named_pipe` / `UnixStream`) | Zero Discord SDK; matches exact 8-byte LE framing & `type=3` (`Watching`), opt-in default `false`. |
| **Gamepad & Audio SFX** | `gilrs` + `rodio` (or `cpal`) | Multi-pad hotplug (XInput / IOKit / evdev), deadzone/hysteresis/repeat, foreground gate, plays exact 3 bundled WAVs at `-15 dB` + procedural synth fallback. |
| **Auto-Updater & Sentry** | `tauri-plugin-updater` (Ed25519) or GitHub Releases + `SHA256SUMS.txt` verifier + `sentry` | Fixes A6 §4.2 unverified update download bug! Atomic `rename` for AppImage replace. Sentry crash-only (`traces_sample_rate: 0.0`), zero PII, opt-out default `true`. |
| **i18n** | Custom build-time script converting all 33 `values*/` XMLs → compact JSON/bincode | Strips unused legacy duplicates (`values-iw`/`values-in` aliases mapped cleanly); lazy-loads active locale (~80–120 KB instead of 8.8 MB!). |

---

## 6. How This Architecture Eliminates NuvioDesktop's Exact Bottlenecks

| NuvioDesktop `0.1.45-beta` Bottleneck (Verified) | Root Cause in Audits | How Stack A (and Stack C) Eliminates It |
|---|---|---|
| **JVM 25 + Skiko Runtime Floor** *(major chunk of 157–214 MB + ~320–550 MB idle RAM + 2–4.5s cold start)* | Temurin JDK 25 `jlink` (`-Xms256m`, G1GC), Skiko native binary, `ProGuard` OFF JARs (incl. full `compose.materialIconsExtended`, Coil, Ktor, OkHttp, Sentry, JNA, dbus-java, RE2J). | **100% eliminated** in both Stack A & C. Compiled native Rust core (~4–10 MB stripped LTO), zero GC pauses, tree-shaken SVG icon set (only icons actually used, not all of Material Extended!). |
| **3-Way Rendering Split** *(Compose/Skia + AWT heavyweight `Canvas` + WebView2/WKWebView/WebKitGTK)* | 9,812 LoC C++/ObjC++ JNI bridges (`3,261` Win + `4,009` Mac + `2,542` Lin), EDT deadlock watchdogs, reflection on `Component.peer`, AWT/Skia airspace hacks, double-buffered Win `sw`/`bgr0` trailer copy. | **Stack A** collapses to **2 layers → 1 WebView + 1 `libmpv` surface** (removes JVM/Skia/AWT entirely + removes duplicate WebView process!). **Stack C** collapses all the way to **1 unified `QRhi` GPU scene graph** (even eliminates Linux XComposite!). |
| **109.98 MB Windows `libmpv-2.dll`** *(#1 Windows MSI bloat driver)* | Statically linked full FFmpeg + software encoders + `libjxl` + `libplacebo` + full `shaderc` + unneeded demuxers/filters inside a single 115,320,296-byte DLL. | **Build a trimmed `libmpv` CI recipe** (shared/lean build disabling encoders, muxers, capture devices, exotic codecs, `libjxl`, docs/tests; keeping H.264/HEVC/AV1/VP9/MPEG2/VC1, AAC/AC3/EAC3/TrueHD/DTS/Opus/FLAC, Matroska/MP4/HLS/DASH/EDL, `libass`+`harfbuzz`+`fribidi`, `d3d11va`+`d3d11vpp` RTX VSR/True HDR, `videotoolbox`, `vaapi`/`nvdec`, **`cenc_decryption_keys` ClearKey patch**). Target **~35–50 MB** Windows DLL (**-60 to -75 MB saved!**). *Verify codec/HDR/ClearKey regression tests against ref streams.* |
| **macOS Dual-Arch Fat Binary Waste** | `libnuvio_engine.dylib` (`15.98 MB` universal fat Mach-O) + **both** `sherpa-onnx` `osx-aarch64` & `osx-x64` native JARs unconditionally packed into *every* single-arch DMG (`a6 §7.1`). | **Strict single-arch CI packaging** (`arm64` DMG gets only `arm64` libs; `x86_64` DMG gets only `x64` libs) + replace `nuvio_engine` with `librqbit`. |
| **Always-Bundled Optional Native Engines** | `nuvio-usenet` (opt-in, default `false`), `sherpa-onnx` ONNX Runtime (AudioSync opt-in, default `false`), all 33 raw XML localization dirs (`8.8 MB`), 7 `splash*.json` (`1.26 MB`). | **On-demand SHA-256-verified downloads** for `nuvio-usenet` + `sherpa-onnx` (reusing the exact UX ref already uses for the 74 MB Zipformer model!). Compile/gzip locales to lazy JSON (~100 KB loaded per language). Deduplicate `values-iw`/`values-in` aliases. |
| **Verified Reference Bugs Fixed for Free** | (1) macOS `CAOpenGLLayer` deprecation; (2) `AddonPlatform.desktop.kt` `bodyBytes` corruption; (3) no-op QuickJS sandbox + broken `cheerio` + leaked `TMDB_API_KEY`; (4) `ServerPlayback` `"Android"`/`ExoPlayer` `directPlayAll=false`; (5) Desktop missing `DownloadSubtitles.prepare()` & orphan `.subtitles/`; (6) `controls.js` duplicate hook overwrite & `%23%408` `stream-lavf-o` typo; (7) plaintext `java.util.prefs`/`.properties` creds; (8) unverified updater; (9) missing Gold `.png`/`.icns`; (10) missing Windows SMTC, Linux MPRIS2 stubs, single-instance lock, Windows URI registry, desktop root RTL flip. | Addressed natively in the clean Rust + SolidJS (or Qt 6 QML) rebuild architecture from day one with zero legacy shims. |

---

## 7. Phased Decision Gate (Mitigating Stack A's One Real Risk First)

Before committing full implementation to Stack A across all 26 routes & 110 settings screens, run a **time-boxed 3–5 day vertical spike** testing the hardest failure mode:

1. **Linux Wayland + NVIDIA + Intel/AMD transparency spike (Stack A):** Render a transparent Tauri v2 window over a `libmpv` Wayland subsurface + X11/XComposite fallback toggle playing 4K HDR10 video with blurred CSS overlay (`backdrop-filter: blur(36px)`) and 60fps pointer scrubbing.
   - **Pass criteria:** No Wayland `Error 71`, no black corners/ghosting, clean alpha overlay at 60fps (or seamless automatic XComposite fallback on broken NVIDIA drivers with acceptable CPU <10%), clean resize/fullscreen transitions.
   - **Fail trigger → Pivot to Stack C (`CXX-Qt` + Qt 6 QML `QRhi`):** If Tier 1 Wayland fails broadly *and* Tier 2 XComposite UX is unacceptable for target Linux users, pivot immediately *before* building the 26 screens.
2. **Trimmed `libmpv` CI build validation:** Verify ClearKey (`cenc_decryption_keys`), RTX VSR/True HDR (`d3d11vpp`), macOS Metal HDR/EDR, and 4K AV1/HEVC/TrueHD/ASS playback pass on the slimmed ~35–50 MB Windows DLL.
3. **`librqbit` streaming parity check:** Verify BTv1 + BTv2 (`btmh`), `206 Range` seeking latency in `libmpv`, hard disk cache eviction (`2/5/10 GiB`), and RAM-only mode (`<= 2 GiB`).
