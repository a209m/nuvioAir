# A2 — NuvioDesktop 0.1.45-beta Video Player, Native Bridges, Player UI, AutoSync, AudioSync, Watch Party & Trailer Playback

> **Reference root:** `NuvioDesktop@0.1.45-beta`  
> **Scope:** Implementation-grade audit for 1:1 from-scratch rebuild. Every claim below is verified directly against source files inspected in this session (no guessing).

---

## Table of Contents

1. [Executive Summary & Critical Findings](#1-executive-summary--critical-findings)
2. [Playback Engine Architecture (libmpv on Windows, macOS, Linux)](#2-playback-engine-architecture-libmpv-on-windows-macos-linux)
3. [Native Bridge, Surface Embedding & HTML Overlay Architecture](#3-native-bridge-surface-embedding--html-overlay-architecture)
4. [Bidirectional Host ↔ `player-ui` IPC Schema](#4-bidirectional-host--player-ui-ipc-schema)
5. [Player UX & Complete Feature Matrix](#5-player-ux--complete-feature-matrix)
6. [Subtitle AutoSync (`autosync`) Architecture & Algorithm](#6-subtitle-autosync-autosync-architecture--algorithm)
7. [AudioSync (`audiosync`) Architecture, DSP & ASR Pipeline](#7-audiosync-audiosync-architecture-dsp--asr-pipeline)
8. [Watch Party (`party`) Protocol & UI Integration](#8-watch-party-party-protocol--ui-integration)
9. [Trailer Playback Architecture (Windows vs macOS/Linux)](#9-trailer-playback-architecture-windows-vs-macoslinux)
10. [Known Source Quirks, Bugs & Doc Drift](#10-known-source-quirks-bugs--doc-drift)
11. [1:1 Rebuild Notes & Priority Risks](#11-11-rebuild-notes--priority-risks)

---

## 1. Executive Summary & Critical Findings

NuvioDesktop does **not** render video or player controls in Compose on desktop. Instead, it embeds a **platform-native JNI bridge** (`player_bridge.dll` / `libplayer_bridge.dylib` / `libplayer_bridge.so`) over a heavyweight AWT `Canvas` (`NativePlayerHost`), pairing **libmpv** for video/audio/subtitle decoding with a **shared HTML/CSS/JS overlay (`player-ui/`)** hosted in each OS's system WebView:

| Concern | Windows | macOS | Linux |
|---|---|---|---|
| **Native bridge** | `windows/player_bridge.cpp` (3,261 lines, MSVC, WebView2 SDK) | `macos/player_bridge.mm` (4,009 lines, ObjC++17 + ARC) | `linux/player_bridge.cpp` (2,542 lines, C++17, GTK3 + WebKitGTK 4.1 + X11/XComposite) |
| **libmpv loading** | Dynamic `LoadLibraryExW` (`libmpv-2.dll`) at runtime | Linked against bundled `libmpv.2.dylib` (`@loader_path` rpath; full transitive closure in Git LFS) | Linked against system `libmpv` via `pkg-config mpv` |
| **Video surface** | Child Win32 HWND passed via `wid` (`vo=gpu-next,gpu,`) | `PlayerMetalView` (actually **`CAOpenGLLayer` / OpenGL 3.2 Core**, `vo=libmpv` render API!) | Host AWT X11 XID passed via `wid` (`vo=gpu`, `gpu-context=x11egl` → retry `x11vk` + `nvdec-copy`) |
| **Overlay WebView** | **WebView2** transparent child HWND over container (`{0,0,0,0}`) | **WKWebView** (`PlayerControlsWebView`, `drawsBackground=NO`) above video view | **WebKitGTK 4.1** in XComposite-redirected offscreen window, snapshotted via `webkit_web_view_get_snapshot()` and blended into video via `mpv overlay-add` |
| **PiP window** | Supported (borderless `JDialog` + `WM_NCHITTEST`/`WM_SIZING` subclass) | Supported (borderless `JDialog` + manual mouse-tracking monitor + `contentAspectRatio`) | **Not supported** (`isSupportedHost()` excludes Linux; `pipLabel` forced empty) |
| **System media / awake** | `SetThreadExecutionState` dedicated thread | `MPRemoteCommandCenter` + `MPNowPlayingInfoCenter` + `/usr/bin/caffeinate -d -i -w <pid>` | `LinuxMprisPlayer` (D-Bus MPRIS2) + `LinuxKeepAwakeController` (GNOME/Freedesktop ScreenSaver + `systemd-inhibit`) |
| **Inline Hero Trailer** | Custom JNA `LibMpv` software render API (`sw`/`bgr0`) → Skia `Bitmap` → Compose `Canvas` | `io.github.kdroidfilter.composemediaplayer` (`VideoPlayerSurface`) | `io.github.kdroidfilter.composemediaplayer` (`VideoPlayerSurface`) |

**Key surprises uncovered by reading actual code:**
1. **`PlayerMetalView` on macOS is NOT Metal.** Despite the class name and `updateMetalLayerLayout` method names, it creates a `NuvioPlayerOpenGLLayer : CAOpenGLLayer` with `kCGLOGLPVersion_3_2_Core` (64-bit float HDR pixel format fallback to 32-bit) and `MPV_RENDER_API_TYPE_OPENGL` (`macos/player_bridge.mm:506-663, 1007-1044`).
2. **`docs/subtitle-autosync.md` is stale.** It claims AutoSync is off by default, does not support libmpv, and has no audio fallback. Actual code defaults `preferredSubtitleAutoSyncOnStart = true`, `aggressiveMode = true`, `syncToleranceMs = 300`, wires `AutoSyncMpvCoordinator` directly into `PlayerEngine.desktop.kt`, and wires a full **AudioSync fallback** (`MpvSpotAudioSyncFallback` + `LibmpvSpotReader` + pure-Kotlin **Silero VAD v5** + **sherpa-onnx Zipformer ASR**).
3. **Desktop lacks several `commonMain` audio/player controls.** `NativePlayerController` does **not** override `supportsAudioDelay`, `supportsAudioAmplification`, `isCenterMixActive`, or `supportsNightMode` (all default to `false` in `PlayerEngine.kt:47-61`). Desktop only exposes linear mpv volume `0..200%` (`volume-max=200`).
4. **No thumbnail/storyboard scrubbing, no dual subtitles, no screenshot/frame-step, no deinterlace toggle, no custom GLSL shader picker, no zoom/pan, no audio passthrough UI, and no loudness normalization** exist in the desktop player bridges or `player-ui/`.
5. **macOS `avfoundation` AO volume split:** To fix ~4 s softvol lag caused by `AVSampleBufferAudioRenderer`'s deep buffer, macOS splits volume: `0..100%` drives `ao-volume`, while only `>100%` boost drives softvol `volume` (`macos/player_bridge.mm:2385-2405`).
6. **Watch Party has NO emoji reactions** — only real-time synced playback, presence/waiting coordination, optional host stream sharing (with ClearKey forwarding and server-token leak guard), and text chat (max 500 chars, URL-safe Base64 inside event type strings).

---

## 2. Playback Engine Architecture (libmpv on Windows, macOS, Linux)

### 2.1 Library Discovery, Packaging & Build

Files:
- `composeApp/build.gradle.kts:587-1095, 1163-1197, 1411-1523`
- `composeApp/src/desktopMain/kotlin/com/nuvio/app/features/player/desktop/NativePlayerBridge.kt:13-305`
- `composeApp/src/desktopMain/native/macos/runtime/README.md:1-19`

1. **Gradle compilation:**
   - **Windows** (`build.gradle.kts:740-939`): builds `player_bridge.dll` via MSVC batch script against NuGet `Microsoft.Web.WebView2` headers + `WebView2Loader.dll.lib`. Runtime DLLs (`libmpv-2.dll`, `WebView2Loader.dll`, VC++ redist DLLs `vcruntime140*.dll`, `msvcp140*.dll`, `concrt140.dll`) are staged alongside and indexed in `runtime-files.txt`.
   - **macOS** (`build.gradle.kts:589-695`): compiles `player_bridge.mm` with `xcrun clang++ -std=c++17 -dynamiclib -fobjc-arc -ObjC++ -mmacosx-version-min=12.0 -Wl,-rpath,@loader_path` linking `bundledMacosLibmpvDylib` and Apple frameworks (`UniformTypeIdentifiers`, `AppKit`, `IOKit`, `OpenGL`, `QuartzCore`, `WebKit`, `Metal`, `Security`, `MediaPlayer`). Note `macos/runtime/{arm64,x86_64}/*.dylib` and `windows/runtime/libmpv-2.dll` are **Git LFS pointers** (~130 bytes in checkout).
   - **Linux** (`build.gradle.kts:702-738`): compiles `libplayer_bridge.so` with `c++ -std=c++17 -shared -fPIC -O2 -march=x86-64 -mtune=generic` using `pkg-config --cflags/--libs mpv webkit2gtk-4.1 gtk+-3.0 x11 xcomposite xext -lpthread`.
   - **JDK 25 native access:** JVM arg `--enable-native-access=ALL-UNNAMED` (`build.gradle.kts:1523`).
2. **Runtime loading (`NativePlayerBridge.kt:183-270`):**
   - Search order:
     1. Packaged app dir: `${compose.application.resources.dir}/native/<os>/<lib>`
     2. Local dev build: `composeApp/build/native/<os>/[arch/]<lib>` (copies `build/native/<os>-runtime/[arch/]`)
     3. JAR resource extraction: `/native/<os>/<lib>` + `runtime-files.txt` → `DesktopCache.installVersionedResources("native-player-bridge/<os>", ...)`
   - On Windows, explicitly `System.load()`s the 9 runtime DLLs (`vcruntime140*`, `msvcp140*`, `concrt140`, `WebView2Loader.dll`) before loading `player_bridge.dll`.
3. **Windows `libmpv-2.dll` resolution (`windows/player_bridge.cpp:583-615`):**
   - Checks in order: `NUVIO_LIBMPV_PATH` env var → `<moduleDir>\libmpv-2.dll` → `libmpv-2.dll` on `PATH` → `C:\Program Files (x86)\Nuvio\app\native\libmpv-2.dll` → `C:\msys64\ucrt64\bin\libmpv-2.dll`.
   - Uses `LoadLibraryExW(..., LOAD_WITH_ALTERED_SEARCH_PATH)` for full paths, then resolves 14 C exports manually (`mpv_create`, `mpv_initialize`, `mpv_terminate_destroy`, `mpv_set_option`, `mpv_set_option_string`, `mpv_set_property`, `mpv_set_property_string`, `mpv_get_property`, `mpv_command`, `mpv_error_string`, `mpv_free`, `mpv_wait_event`, `mpv_wakeup`, `mpv_request_log_messages`).
4. **Locale requirement (all 3 OSes):** All bridges call `setlocale(LC_NUMERIC, "C")` right before `mpv_create()`, because non-C comma-decimal locales cause `mpv_create()` to fail while Java formatting stays unaffected.

### 2.2 Complete libmpv Options & Properties Matrix

Sources:
- Windows: `composeApp/src/desktopMain/native/windows/player_bridge.cpp:1833-1940, 2100-2320, 2700-2760`
- macOS: `composeApp/src/desktopMain/native/macos/player_bridge.mm:1695-1820, 1955-2040, 2205-2610`
- Linux: `composeApp/src/desktopMain/native/linux/player_bridge.cpp:2010-2135, 2245-2460`

| Option / Property | Windows | macOS | Linux |
|---|---|---|---|
| `config` | `"no"` | `"no"` | *(not explicitly set)* |
| `osc` | `"no"` | `"no"` | `"no"` |
| `osd-level` | *(default)* | *(default)* | `"0"` |
| `input-default-bindings` | `"yes"` | `"yes"` | `"no"` |
| `input-vo-keyboard` | `"no"` | `"no"` | `"no"` |
| `input-cursor` / `cursor-autohide` | *(default)* | *(default)* | `"no"` / `"no"` |
| `keep-open` | `"yes"` | `"yes"` | `"yes"` |
| `idle` | *(default)* | *(default)* | `"yes"` |
| `stop-playback-on-init-failure` | `"no"` | `"no"` | `"no"` |
| `force-window` | *(default)* | *(default)* | `"immediate"` (forces VO/OSD up before first frame for overlay loading screen + init error detection) |
| `force-seekable` | *(default)* | *(default)* | `"yes"` |
| `wid` | `(int64)containerHwnd` | *(not used; uses render API)* | `std::to_string(hostViewPtr)` (X11 XID) |
| `vo` | `"gpu-next,gpu,"` | `"libmpv"` | `"gpu"` |
| `gpu-api` | `"d3d11"` if RTX enabled else `"auto"` | *(OpenGL via `MPV_RENDER_API_TYPE_OPENGL`)* | *(controlled via `gpu-context`)* |
| `gpu-context` | *(default)* | *(N/A)* | Attempt 1: `$NUVIO_MPV_GPU_CONTEXT` or `"x11egl"`; Attempt 2 (if not pinned): `"x11vk"` |
| `d3d11-adapter` | `"NVIDIA"` (only if RTX enabled) | *(N/A)* | *(N/A)* |
| `hwdec` | `"d3d11va"` if RTX enabled; `"no"` if `decoderPriority==2`; else `"auto"` | `"no"` if `decoderPriority==2`; else `"auto"` | Attempt 1: `$NUVIO_MPV_HWDEC` or `"auto"`; Attempt 2: `"nvdec-copy"`; overridden to `"no"` if `decoderPriority==2` |
| `hwdec-codecs` | `"all"` | *(default)* | *(default)* |
| `gpu-hwdec-interop` | *(default)* | `"auto"` | `"auto"` |
| `vd-lavc-software-fallback` | `"no"` if `decoderPriority==0`; `"yes"` for `1` or `2` | Same (`0`→`"no"`, `1`/`2`→`"yes"`) | Same (`0`→`"no"`, `1`/`2`→`"yes"`) |
| `vd-lavc-threads` | `"4"` | `"0"` (auto) | `"0"` (auto) |
| `vf` (NVIDIA RTX) | `d3d11vpp=scale=2:scaling-mode=nvidia` (VSR) and/or `d3d11vpp=format=x2bgr10:nvidia-true-hdr,format=x2bgr10:transfer=pq:primaries=bt.2020` (True HDR, dynamic on `MPV_EVENT_VIDEO_RECONFIG` only when `video-params/gamma` is SDR i.e. not `pq`/`hlg`) | *(none)* | *(none)* |
| `target-colorspace-hint` | `"yes"` | `"yes"` | `"yes"` |
| `target-colorspace-hint-mode` | *(default)* | `"source"` (or `"target"` in SDR after HDR check) | `"source"` |
| `target-colorspace-hint-strict` | *(default)* | `"no"` | *(default)* |
| `tone-mapping` | `"bt.2390"` | `"auto"` initially; `""` when EDR/HDR active, `"auto"` in SDR | *(default)* |
| `hdr-compute-peak` | *(default)* | `"no"` | *(default)* |
| `target-prim` / `target-trc` / `target-peak` | *(default)* | Dynamic on HDR detection (`pq`/`hlg` + `edrMax > 1.0`): `primaries`, `"pq"`, peak nits (`CoreDisplay_DisplayCreateInfoDictionary` → IOKit `IOMobileFramebufferShim` → `edrMax*100`, clamped 100–10000 nits) + `CAEDRMetadata.HDR10MetadataWithMinLuminance:maxLuminance:opticalOutputScale:` + `kCGColorSpaceITUR_2100_PQ` / `DisplayP3_PQ` | *(default)* |
| `dither-depth` | `"auto"` | `"auto"` | *(default)* |
| `profile` / `deband` / `scale` / `cscale` | If `!rtx && unifiedMemoryGpu()` (via D3D11 `UnifiedMemoryArchitecture` check): `profile="fast"`. Else: `deband="yes"`, `scale="spline36"`, `cscale="spline36"` | *(default)* | *(default)* |
| `gpu-shader-cache-dir` | `%LOCALAPPDATA%\Nuvio\Cache\mpv-shaders` | *(default)* | *(default)* |
| `demuxer-max-bytes` | `"150MiB"` | `"150MiB"` | *(default)* |
| `demuxer-max-back-bytes` | `"50MiB"` | *(default)* | *(default)* |
| `demuxer-seekable-cache` | `"yes"` | *(default)* | *(default)* |
| `stream-lavf-o` | `reconnect=1,reconnect_on_network_error=1,reconnect_on_http_error=%23%408,429,500,502,503,504,reconnect_delay_max=15` | Same exact string | *(not set)* |
| `http-header-fields` | Comma-joined `headerLines` with `\` and `,` backslash-escaped | Same | Same |
| `demuxer-lavf-o` | ClearKey options (`clearKeyLavfOptions`), never logged | Same | Same |
| `ao` | *(default)* | `"avfoundation,coreaudio,"` | *(default)* |
| `audio-channels` | *(default)* | `"auto"` | `"auto"` |
| `audio-device` | *(default)* | *(default)* | `$NUVIO_MPV_AUDIO_DEVICE` if set |
| `volume-max` | `"200"` | `"200"` | `"200"` |
| Volume write path | `volume` (`0..200`, sync under `mpvMutex`) | Split when `current-ao=="avfoundation"`: `ao-volume=min(100,p)`, `volume=max(100,p)` via `mpv_set_property_async` | `volume` (`0..200`, sync) |
| `speed` clamp | `0.25..4.0` | `0.25..4.0` (+ seeks `0 relative+exact` when `avfoundation` & `|Δspeed| >= 0.25` & playing & seekable to flush buffered audio) | Unclamped double |
| `seek` mode | `seekTo`: `absolute+exact`; `seekBy`: `relative+exact` | `seekTo`: `absolute+exact`; `seekBy`: `relative+exact` | `seekTo`: **`absolute`**; `seekBy`: `relative+exact` |
| Initial `start` | `loadfile` option `start=<sec>` or `start=<pct>%` | `loadfile` option `start=<sec>` or `start=<pct>%` | `mpv_set_option_string("start", ...)` |
| `keepaspect` / `panscan` / `video-unscaled` | Fit(0): `yes/0.0/no`; Fill(1)&Zoom(2): `yes/1.0/no`; Stretch(3): `no/0.0/no` | Same | Same |
| `log_level` requested | `"info"` | `"info"` | `"v"` if `NUVIO_BRIDGE_DEBUG` else `"info"` |

> **Note on `stream-lavf-o`:** Look carefully at `reconnect_on_http_error=%23%408,429,500,502,503,504`. That literal `%23%408` appears verbatim in both `windows/player_bridge.cpp:1892` and `macos/player_bridge.mm:1744` — it looks like a mangled/URL-encoded `408` (likely copy-paste bug for `#@8` or `408`), worth fixing to `408,429,500,502,503,504` in a rebuild!

### 2.3 Multi-Stream / Separate Audio & ClearKey Handling

- **Main player separate audio (`desktop/PlaybackSource.kt:7-22`):** Uses mpv EDL syntax:
  ```text
  edl://!no_clip;%<byteLen>%<videoPath>;!new_stream;!no_clip;%<byteLen>%<audioPath>
  ```
  `file:` URIs are normalized to OS paths first.
- **ClearKey decryption (`commonMain/.../player/ClearKeyLavfOptions.kt:14-26`):** Encodes `kid:key,kid:key` pairs into `demuxer-lavf-o`:
  ```text
  cenc_decryption_keys=%n%<keys>,decryption_keys=%n%<keys>,seg_format_options=%n%<escaped>[,cenc_decryption_key=<k>,decryption_key=<k>]
  ```
  Single-key fallback (`cenc_decryption_key`/`decryption_key`) is appended only when there is a single pair (older FFmpeg compatibility).
- **Default User-Agent & fallback retry (`desktop/DesktopPlaybackUserAgent.kt:8-87`, `NativePlayerController.kt:175-217`):**
  - Injects Chrome 133 UA if none present: `Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/133.0.0.0 Safari/537.36`.
  - On HTTP `403` or `428` (`mpvEndFileError`), retries **once** with `NuvioPlayer/1.0` (and vice versa if loaded from the 64-entry host cache `fallbackUaHosts`). Successful fallback hosts are remembered in-memory for the session (excluding loopback).

### 2.4 Features Explicitly ABSENT on Desktop libmpv

Verified via repository-wide grep across `native/`, `player-ui/`, `desktopMain/.../player/`, and `commonMain/.../player/`:
- **Screenshots** (`screenshot` mpv command): absent.
- **Frame-step** (`frame-step` / `frame-back-step`): absent.
- **Deinterlacing** (`deinterlace`): absent.
- **Custom GLSL shaders / downscaler / temporal scaler** (`glsl-shader`, `dscale`, `tscale`): absent (only `scale`/`cscale=spline36` on non-UMA Windows GPUs).
- **Arbitrary video zoom / pan** (`video-zoom`, `video-pan-x/y`): absent (only Fit/Fill/Zoom/Stretch via `keepaspect`/`panscan`; Fill and Zoom map identically to `panscan=1.0`).
- **Dual subtitles** (`secondary-sid`): absent.
- **Subtitle encoding selector** (`sub-codepage`): absent (instead uses `SubtitleCharsetDetector` when downloading/retimer processes add-on subtitles).
- **Audio passthrough / SPDIF config UI** (`audio-spdif`): absent (only Linux env var `$NUVIO_MPV_AUDIO_DEVICE` exists for testing).
- **Audio normalization / loudness** (`loudnorm`, `af=dynaudnorm`): absent.
- **Audio delay, dB amplification, center mix level, night mode**: present in `commonMain` (`PlayerScreenRuntimeAudioDelay.kt`, `PlayerScreenRuntimeAudioAmplification.kt`, `PlayerScreenRuntimeNightMode.kt`), **NOT implemented in `NativePlayerController`** (`supportsAudioDelay=false`, `supportsAudioAmplification=false`, `isCenterMixActive()=false`, `supportsNightMode=false`).

### 2.5 Native `NativePlayerBridge` JNI Surface

Defined in `composeApp/src/desktopMain/kotlin/com/nuvio/app/features/player/desktop/NativePlayerBridge.kt:48-153`:

- **Lifecycle / GTK:** `initGtkEarly()` (Linux only, first call in `main()`), `create(hostViewPtr, sourceUrl, headerLines, lavfOptions, playWhenReady, initialPositionMs, initialProgressFraction, controlsPageUrl, decoderPriority, nvidiaRtxSuperResolutionEnabled, nvidiaRtxHdrEnabled, eventSink): Long`, `dispose(handle)`, `warmupWebView2(controlsPageUrl): Boolean`, `shutdownWebView2Warmup()`.
- **Controls / UI:** `updateControls(handle, controlsJson)`, `requestFocus(handle)`, `layoutNativeSubviews(handle)`, `reparentSurfaceNative(handle, hostViewPtr)`.
- **Windowing / OS:** `beginWindowDrag(handle)`, `setWindowResizable(windowHwnd, enabled)`, `setWindowAspectRatio(windowHwnd, ratio)`, `applyWindowChrome(windowHwnd, darkMode, captionColorRgb, borderColorRgb, textColorRgb)`, `setWindowBorderlessFullscreen(windowHwnd, fullscreen, x, y, width, height)`, `setMacosWindowFullscreen(windowViewPtr, fullscreen)`, `macosVideoApplications(): Array<String>`, `setNowPlayingMetadata(handle, title, subtitle, artworkUrl)`, `setWindowsDisplaySleepInhibited(inhibited): Boolean`.
- **Playback:** `setPaused`, `seekTo`, `seekBy`, `setSpeed`, `adjustVolume`, `setVolume`, `volume`, `setResizeMode`, `durationMs`, `positionMs`, `bufferedPositionMs`, `isLoading`, `isEnded`, `isPaused`, `speed`.
- **Tracks / Subs / Properties:** `audioTracksJson`, `subtitleTracksJson`, `stringProperty(handle, name)`, `selectAudioTrack`, `setAudioLanguages`, `selectSubtitleTrack`, `addSubtitleUrl`, `clearExternalSubtitles`, `clearExternalSubtitlesAndSelect`, `setSubtitleVisible`, `setSubtitleDelayMs`, `applySubtitleStyle(handle, textColor, backgroundColor, outlineColor, outlineSize, bold, fontSize, subPos, useLibass, stripSdh)`, `setSubtitleAppearance(handle, font, fontsDir, shadowColor, shadowOffset, shadowBlur)`.
- **Callback sink (`NativePlayerEventSink`):** `onPlayerEvent(type: String, value: Double)` and `onPlayerLog(prefix: String, level: Int, text: String)`.

### 2.6 Lifecycle, Threading & Deadlock Protections

- **`NativePlayerController.kt`:**
  - `create()` runs off the Swing EDT (`nuvio-player-create` daemon thread) so child window creation does not deadlock against the EDT pumping messages (`NativePlayerController.kt:340-390`).
  - `dispose()` / `releaseBeforeNavigation()` tracks `createsInFlight`, drains EDT callbacks (`awaitSwingCallbacksQueuedByCreates`), awaits `disposeInFlight` (`TEARDOWN_WAIT_MS = 5_000L`), with `releaseTimeoutMs = 10_000L` watchdog (`NativePlayerController.kt:675-850`).
  - Snapshot polling runs every **250 ms** on `Dispatchers.IO` (`PlayerEngine.desktop.kt:283-295`).
- **Windows (`player_bridge.cpp`):** Dedicated UI thread with hidden `HWND_MESSAGE` window + `WM_NUVIO_TASK` + 500 ms `WM_TIMER`. Bounded waits: `kUiTaskTimeoutMs = 2000`, `kShutdownJoinTimeoutMs = 3000`. Shutdown immediately hides `containerHwnd` via `SWP_ASYNCWINDOWPOS` so a stalled UI thread never leaves a zombie input-swallowing window over Compose.
- **macOS (`player_bridge.mm`):** Serial `_mpvEventQueue` for blocking property reads (500 ms `NSTimer` polling) + separate `_mpvDrainQueue` woken by `mpv_set_wakeup_callback` + cached atomic snapshots for lock-free getters. `reparentSurfaceNative` uses `performSelectorOnMainThread:... modes:@[NSRunLoopCommonModes, @"AWTRunLoopMode"]` to prevent AWT focus deadlock during PiP transitions (`player_bridge.mm:3722-3730`).
- **Linux (`player_bridge.cpp`):** Dedicated detached `gtk_main()` thread forced to X11 backend (`gdk_set_allowed_backends("x11")`). `gLivePlayers` set guards every timer/IPC callback (`playerAlive()`). Saves and restores the app's X error handler (`libmpv` resets it to `NULL` on teardown!). Wraps `gtk_widget_destroy` in `gdk_x11_display_error_trap_push/pop_ignored` to prevent fatal `BadWindow` crashes from WebKit tooltip queries during episode switches.

---

## 3. Native Bridge, Surface Embedding & HTML Overlay Architecture

### 3.1 Why This Architecture Exists

1. **Single shared player UI across all 3 desktop OSes:** `controls.html`, `controls.css`, `controls.js`, `party.css`, `party.js`, `loading-indicator.js` are exported once to disk (`DesktopCache.installVersionedFiles("player-ui", ...)`) with injected `@font-face` rules for `Nuvio JetBrains Sans` (`NativePlayerBridge.kt:286-340`).
2. **Avoids Compose/Skia GPU airspace problems:** Heavyweight AWT `Canvas` (`NativePlayerHost`) gives libmpv a true native HWND / NSView / X11 XID for zero-copy hardware decoding (`d3d11va`, `videotoolbox`, `vaapi`/`nvdec`) and native HDR/EDR presentation.
3. **True alpha-blended overlays over video:** Transparent WebView2 / WKWebView layers let DWM / Core Animation composite crisp HTML controls directly over GPU video. On Linux/XWayland (where sibling X11 windows cannot alpha-blend), NuvioDesktop ingeniously redirects WebKitGTK offscreen with **XComposite**, snapshots ARGB32 Cairo surfaces, and hands them to libmpv's **`overlay-add`** command so mpv blends the UI inside its own single window.
4. **Input & focus ownership:** The WebView holds real OS keyboard focus on all 3 OSes (`SetFocus`/`MoveFocus` on Windows, `makeFirstResponder` on macOS, `XSetInputFocus` on Linux — carefully guarded to never steal focus from another app during auto-next!).

### 3.2 AWT Native Peer Resolution (`MacosAwtViewResolver.kt`)

Uses Java reflection on `Component.peer`:
- **Windows:** `peer.getHWnd()` → `HWND`.
- **macOS:** `peer.getPlatformWindow().getContentView().getAWTView()` → `NSView*`.
- **Linux:** `peer.getWindow()` (`sun.awt.X11.XBaseWindow`) → X11 `Window` XID.

Also on **Linux/XWayland** (`NativePlayerHost.kt:42-60`), adds a `ComponentListener` (`componentResized` / `componentShown`) because expose-driven `paint()` is not guaranteed on XWayland SwingPanel embedding, which would otherwise prevent `onFirstFullSizePaint` from ever firing.

### 3.3 Platform-Specific Overlay Hosting

#### Windows — WebView2 Child Window (`windows/player_bridge.cpp:668-866, 1595-1790`)
- Creates `containerHwnd` (`WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS`, black brush) inside `hostHwnd`.
- Creates `ICoreWebView2Environment` with user data dir `%LOCALAPPDATA%\Nuvio\WebView2`.
- Creates `ICoreWebView2Controller` parented to `containerHwnd`; sets `ICoreWebView2Controller2::put_DefaultBackgroundColor({0,0,0,0})`, disables context menus & status bar.
- Traps `VK_F11` via `add_AcceleratorKeyPressed` and emits `toggleFullscreen`.
- **Warmup:** Preload daemon thread spawns a hidden WebView2 on `HWND_MESSAGE`, waits up to 5 s for `controlsReady` or `NavigationCompleted`, then shuts it down (`NativePlayerBridge.kt:159-181`).

#### macOS — WKWebView (`macos/player_bridge.mm:82-120, 1185-1280`)
- `PlayerMetalView` (backed by `NuvioPlayerOpenGLLayer : CAOpenGLLayer`, `kCAContentsFormatRGBA16Float` when 16-bit HDR buffer available) added as subview of `hostView`.
- `PlayerControlsWebView : WKWebView` added `NSWindowAbove` `_videoView` with `drawsBackground = NO` and `WKUserContentController` message handler named `"player"`.
- Custom `hitTest:`/`mouseDown:` lets dragging in the transparent title bar region (`point.y >= NSMaxY(window.contentLayoutRect)`) perform native window drag (`performWindowDragWithEvent:`).
- Local `NSEvent` monitor handles arrow keys (forwarding to WKWebView) and hardware media keys (`NX_KEYTYPE_PLAY/NEXT/PREVIOUS/FAST/REWIND`). When `MPRemoteCommandCenter` is active, it suppresses duplicate raw `NSSystemDefined` events.
- **No WebView warmup** on macOS.

#### Linux — WebKitGTK 4.1 + XComposite + `mpv overlay-add` (`linux/player_bridge.cpp:540-1650`)
- **Early GTK init:** `main()` calls `NativePlayerBridge.initGtkEarly()` before AWT/Compose/Skiko to prevent `GdkDisplayManager` GType conflicts, sets `_JAVA_AWT_WM_NONREPARENTING=1` on Wayland, and pins `gdk_set_allowed_backends("x11")`.
- **Software rendering env vars** (set with `overwrite=0` before WebKit spawns):
  - `WEBKIT_DISABLE_DMABUF_RENDERER=1` (prevents opaque/empty GBM snapshots on NVIDIA/Mesa)
  - `WEBKIT_DISABLE_COMPOSITING_MODE=1` (prevents dark-wall alpha degradation on virtio/GNOME)
- **Shared immortal `WebKitWebContext`:** Disk HTTP cache under `$XDG_CACHE_HOME/nuvio/webkit-{cache,data}`; intentionally never finalized to prevent SIGABRT race against detached `gtk_main` at process exit.
- **Warmup (adoption model):** Unlike Windows' throwaway probe, Linux spawns an unmapped warm `GtkWindow`+`WebKitWebView` at app start, **adopts** it into the first player open (so loading UI composites in ~150 ms), and immediately spawns the next warm view in the background.
- **Embedding & XComposite:**
  - `gdk_x11_window_set_frame_sync_enabled(gdkWin, FALSE)` **before first paint** (otherwise Mutter freezes GTK's frame clock waiting for WM `_NET_WM_FRAME_DRAWN` acks that never arrive).
  - `gdk_window_set_event_compression(FALSE)` so motion events aren't dropped waiting for the frame clock.
  - Reparented via `gdk_window_reparent` onto foreign `hostXid`, then `XCompositeRedirectWindow(..., CompositeRedirectManual)`.
  - **200 ms `pushPlayerUpdate` timer:** conditionally raises `overlayXid` (`XRaiseWindow` only if not already topmost to avoid Mutter crossing-event feedback loops) and pushes `window.playerUpdate(...)` only when the generated JS string changes.
  - **33 ms (~30 fps) `compositeTick` timer:** gates snapshots to only when needed (`loading || paused || overlayActive || fadeTicks>0 || toastTicks>0 || skipPromptShown || nextEpisodeShown || openingShown`).
  - **Snapshot pipeline:** `webkit_web_view_get_snapshot(VISIBLE, TRANSPARENT_BACKGROUND)` → compares `memcmp` against `snapSurf` (skips unchanged frames, backs off up to `90` ticks when JS `overlayDirty` observer is active!) → issues async `overlay-add 0 0 0 &<addr> 0 bgra w h stride [dw dh]` (scales using HiDPI `1/scale` zoom if mpv supports 11-arg `overlay-add`, detected via `command-list`). Double-retains `snapSurf`/`snapSurfPrev` until `MPV_EVENT_COMMAND_REPLY` sequence barrier confirms mpv copied the pixels!
  - **Watchdog:** cancels stuck snapshot after 30 ticks, bumps generation stamp `snapGen`, backs off 15 ticks; removes frozen overlay after 2 consecutive resets.
  - **Web process crash recovery:** `web-process-terminated` reloads the view; `pendingControlsJson` is kept permanently (never cleared after delivery) so theme/state restore automatically.
  - **Mouse thumb buttons:** translates X11 button 8 → `seekBack`, button 9 → `seekForward` (WebKitGTK doesn't map them to DOM buttons 3/4).
  - **Cursor hiding:** swaps GDK cursors (`default` vs `none`/`GDK_BLANK_CURSOR`) on both overlay toplevel and WebView GdkWindow in lockstep with `hideChrome` / `controlsVisible`.

---

## 4. Bidirectional Host ↔ `player-ui` IPC Schema

### 4.1 Transport Abstraction (`controls.js:464-472, 4596-4646`)

```js
// JS -> Native
const send = (type, value = 0) => {
  const bridge = window.webkit?.messageHandlers?.player; // macOS WKWebView & Linux WebKitGTK
  if (bridge) { bridge.postMessage({ type, value }); return; }
  const webViewBridge = window.chrome?.webview;          // Windows WebView2
  if (webViewBridge) webViewBridge.postMessage({ type, value });
};

// Linux-only dirty hint (controls.js:4596)
window.webkit?.messageHandlers?.overlayDirty?.postMessage(0);
```

### 4.2 Native → JS Entry Points

| Function | Caller / Cadence | Payload |
|---|---|---|
| `window.playerControls(stateObj)` | Push on structural state change (`NativeControlsStructureKey` strips `isPlaying`, `isLoading`, `durationMs`, `positionMs`, `bufferedPositionMs` so updates don't spam JS) | Full serialized `PlayerControlsState` JSON (`NativePlayerController.kt:1530-1985`). |
| `window.playerUpdate(updateObj)` | Native timer: **500 ms** on Win/Mac, **200 ms** on Linux (deduped) | `{ duration: sec, position: sec, bufferedPosition: sec, volumeLevel: 0..2, paused: bool, loading: bool, audioTracks: Track[], subtitleTracks: Track[] }` |
| `window.nuvioNativeViewportChanged()` | Win `WM_ENTERSIZEMOVE`, Mac resize start | Adds `.native-resizing` class (note duplicate definition bug in §10). |
| `window.nuvioNativeResizeEnded()` | Win `WM_EXITSIZEMOVE`, Mac 0.25 s settle timer | Removes `.native-resizing`, resets PiP cursor/pointer state. |

**Track JSON format** (identical across Win/Mac/Linux native builders):
```json
{ "index": 0, "id": "1", "label": "English (5.1, E-AC-3)", "language": "eng", "codec": "eac3", "selected": true, "forced": false }
```

**`PlayerControlsState` top-level JSON fields** (from `NativePlayerController.kt:1530-1985`, ~165 fields grouped):
- **Metadata & overlays:** `title`, `episodeText`, `streamTitle`, `providerName`, `badges[]`, `pauseOverlayEnabled`, `pauseOverlayWatchingLabel`, `pauseOverlayLogo`, `pauseOverlayEpisodeInfo`, `pauseOverlayEpisodeTitle`, `pauseOverlayDescription`, `showOpeningOverlay`, `openingArtwork`, `openingLogo`, `openingTitle`, `openingMessage`, `openingProgress`, `parentalWarnings[{label,severity}]`, `showParentalGuide`.
- **Playback & window:** `isPlaying`, `isLoading`, `isFullscreen`, `isInPip`, `controlsVisible`, `durationMs`, `positionMs`, `bufferedPositionMs`, `volumeLevel`, `resizeModeLabel`, `playbackSpeedLabel`, `holdToSpeedEnabled`, `holdToSpeedValue`, `pipLabel` (`""` on Linux), `lockLabel`, `unlockLabel`.
- **Visibility flags:** `showSubmitIntro`, `showVideoSettings`, `showSources`, `showEpisodes`, `showExternalPlayer`, `showP2pConsent`.
- **Errors & tokens:** `playbackErrorTitle`, `playbackErrorMessage`, `playbackErrorActionLabel`, `closeModalsToken`, `submitIntroSuccessToken`, `notificationMessage`, `notificationToken`.
- **Skip & Next Episode:** `skipPromptVisible`, `skipPromptLabel`, `skipPromptStartMs`, `skipPromptEndMs`, `skipPromptDismissed`, `nextEpisodeVisible`, `nextEpisodeHeaderLabel`, `nextEpisodeTitle`, `nextEpisodeThumbnail`, `nextEpisodeThumbnailBlurred`, `nextEpisodeStatus`, `nextEpisodeActionLabel`, `nextEpisodePlayable`, `nextEpisodeExitLabel`.
- **Chapters & Stream Info:** `chapters[{startMs,title}]`, `chapterTitleEnabled`, `chaptersLabel`, `chaptersPanelTitle`, `chapterRemainingTemplate`, `streamInfoLabel`, `streamInfoSections[{title,logo,name,subtitle,description,items:[{label,value}]}]`.
- **Sources & Episodes:** `sourceIsLoading`, `sourceFilters[{id,label,isSelected,isLoading,hasError}]`, `sourceItems[{index,filterId,label,subtitle,addonName,addonLogo,showAddonLogo,isCurrent,isEnabled,formattedSize,badgePlacement,badges[]}]`, `episodeItems[{index,id,title,code,overview,thumbnail,released,season,episode,isCurrent,isWatched}]`, `episodeSeasons[{season,label,isSelected}]`, `episodeStreamsVisible`, `episodeStreamsIsLoading`, `selectedEpisodeLabel`, `episodeStreamFilters[]`, `episodeStreamItems[]`, `blurUnwatchedEpisodes`.
- **Subtitles & Sync:** `subtitleActiveTab`, `subtitleLanguageItems[]`, `subtitleOptionItems[{id,languageKey,kind,index,sourceLabel,title,metadata,formatBadge,isSelected,isAutoSynced}]`, `selectedSubtitleLanguageKey`, `selectedSubtitleOptionId`, `addonSubtitleItems[]`, `isLoadingAddonSubtitles`, `selectedAddonSubtitleId`, `useCustomSubtitles`, `showCustomSubtitleStyleToggle`, `customSubtitleStylingEnabled`, `subtitleDelayMs`, `hasSelectedAddonSubtitle`, `subtitleAutoSyncCapturedPositionMs`, `subtitleAutoSyncCues[{index,timeMs,timeLabel,text}]`, `subtitleAutoSyncIsLoading`, `subtitleAutoSyncErrorMessage`, `subtitleStyle{textColor,outlineColor,backgroundColor,outlineEnabled,bold,fontSizeSp,bottomOffset,fontId,shadowEnabled,shadowOpacity,shadowSize}`, `subtitleFonts[{id,label}]`, `subtitleFontImportFailed`, `subtitleColorSwatches[]`, `subtitleOutlineColorSwatches[]`, `autoSyncedLabel`, `subtitleSyncState`, `subtitleSyncStateLabel`, `subtitleSyncStatusTitle`.
- **Submit Intro:** `submitIntroSegmentType`, `submitIntroContentKey`, `submitIntroStartTime`, `submitIntroEndTime`, `isSubmitIntroSubmitting`, `submitIntroStatusMessage`.
- **Theme tokens:** `themeAccentColor`, `themeAccentGradientColors[]`, `themeAccentStrongColor`, `themeOnAccentColor`, `themeFocusColor`, `themeSelectedSurfaceColor`, `themeSelectedSurfaceHoverColor`, `themeSelectedRingColor`, `themeTimelineFillColor`, `themeTimelineTrackColor`, `themeBufferingColor`, `themeBufferingTrackColor`, `themeControlForegroundColor`, `themeSurfaceElevatedColor`, `themeSurfaceCardColor`, `themeSurfacePopoverColor`, `themeTextPrimaryColor`, `themeTextSecondaryColor`, `themeTextMutedColor`, `themeBorderDefaultColor`, `themeDangerColor`.
- **Party (`party`):** `PlayerControlPartyState` JSON (`available`, `active`, `synced`, `code`, `connected`, `isHost`, `hostOnly`, `sharing`, `shareNote`, `canStart`, `canEnd`, `busy`, `startNote`, `profile`, `seatsLabel`, `maxMembers`, `members[]`, `behindTitle`, `nowWatching`, `switchLabel`, `switchMessage`, `pillMessage`, `pillPinned`, `message`, `messageToken`, `panelToken`, `labels{}`, `chat{unread,ready,messages[]}`). Note: `file://` profile avatars are downscaled to 112×112 PNG `data:` URIs by `WebviewImages.kt`.
- **Localized strings:** ~55 label fields (`playLabel`, `pauseLabel`, `mutedLabel`, `volumeLevelLabelFormat`, etc.).

### 4.3 JS → Native Message Types (Complete List: 67 `send()` Types + `overlayDirty`)

| Category | Message `type` | `value` semantics | Handled in Bridge vs Kotlin |
|---|---|---|---|
| **Handshake & Chrome** | `controlsReady` | `0` | Bridge sets ready flag & flushes pending JSON |
| | `cursorActivity` | `0` | Kotlin `host.noteCursorActivity()` |
| | `keepChromeVisible` / `hideChrome` / `toggleChrome` | `0` | Linux bridge updates `overlayActive`/`fadeTicks`/cursor; Kotlin updates visibility |
| | `parentalGuideComplete` | `0` | Kotlin marks parental guide done |
| **Window / PiP** | `toggleFullscreen` | `0` (normal), `1` (from Esc) | Mac bridge starts transition; Kotlin toggles fullscreen (or exits PiP) |
| | `pictureInPicture` | `0` | Kotlin `DesktopPlayerPictureInPicture.toggle()` |
| | `dragWindow` | `0` | Bridge initiates Win32 `HTCAPTION` or Mac mouse tracking (`edge=0`) |
| | `resizeWindow` | Win32 hit-test `10..17` (L/R/T/TL/TR/B/BL/BR) | Bridge resizes aspect-locked PiP window |
| **Playback** | `setPlaybackState` / `setPlaybackStateQuiet` | `1`=play, `0`=pause | Bridge handles seek-to-0 on EOF + `setPaused(!shouldPlay)`, then forwards to Kotlin |
| | `back` | `0` | Kotlin `requestBack()` |
| | `seekBack` / `seekForward` | `0` | Kotlin seeks ±10 s |
| | `keyboardToggle` / `keyboardSeekBack` / `keyboardSeekForward` | `0` | Kotlin actions (also used by Mac media keys) |
| | `scrubChange` / `scrubFinish` | `positionMs` | Kotlin scrub preview / commit seek |
| | `setPlaybackSpeed` | float (`0.25..2.0`, boost up to `4.0`) | Kotlin sets speed |
| | `volumeChange` / `volumeChangeTemporary` | `0.0..2.0` | Kotlin persists (`volumeChange`) or temp-applies (`volumeChangeTemporary` for mute) |
| | `resize` | `0` | Kotlin cycles Fit/Fill/Zoom/Stretch |
| **Panels / Nav** | `sources` / `reloadSources` / `selectSource` | `0` / `0` / stream index | Kotlin sources panel |
| | `episodes` / `selectEpisode` / `backToEpisodes` / `reloadEpisodeStreams` / `selectEpisodeStream` | `0` or index | Kotlin episodes/streams panel |
| | `selectChapter` | chapter index | Kotlin seeks to chapter |
| | `streamInfo` | `0` | Kotlin refreshes media info snapshot |
| | `external` | `0` | Kotlin launches external player |
| | `videoSettings` | `0` | Kotlin video settings |
| **Skip / Auto-Next** | `skipInterval` | `0` | Kotlin jumps to interval end |
| | `playNextEpisode` / `dismissNextEpisode` / `exitStillWatching` | `0` | Kotlin next-episode / still-watching |
| **Submit Intro** | `submitIntro` / `submitIntroSegment` / `submitIntroStart` / `submitIntroEnd` / `submitIntroCommit` | `0` / `0=intro,1=recap,2=outro` / sec / sec / `0` | Kotlin submits to IntroDB |
| **P2P Consent** | `enableP2pForPlayerControls` / `cancelP2pForPlayerControls` | `0` | Kotlin P2P consent modal |
| **Audio** | `selectAudioTrack` | mpv track `id` | Kotlin selects audio track |
| **Subtitles** | `selectBuiltInSubtitleTrack` | index (`-1`=off) | Kotlin selects/clears built-in sub |
| | `selectSubtitleTrack` | track `id` | Direct bridge shortcut (still implemented in Win/Mac) |
| | `selectAddonSubtitle` | index | Kotlin selects add-on sub (triggers AutoSync) |
| | `subtitleVisibility` | `1`=show, `0`=hide | Kotlin `setSubtitleVisible` |
| | `subtitleDelayDelta` / `subtitleDelayReset` | `±100` ms / `0` | Kotlin adjusts delay (cancels AutoSync!) |
| | `subtitleCustomStyleToggle` | `0` | Kotlin toggles ASS override |
| | `subtitleFontSizeDelta` | `±2` | Kotlin updates font size |
| | `subtitleOutlineToggle` / `subtitleBoldToggle` / `subtitleShadowToggle` | `0` | Kotlin toggles style flags |
| | `subtitleBottomOffsetDelta` | `±5` | Kotlin adjusts bottom offset |
| | `subtitleTextOpacity` / `subtitleBackgroundOpacity` | `0..100` | Kotlin sets alpha % |
| | `subtitleShadowOpacityDelta` / `subtitleShadowSizeDelta` | `±5` / `±1` | Kotlin adjusts shadow |
| | `subtitleTextColor` / `subtitleOutlineColor` / `subtitleBackgroundColor` | swatch index | Kotlin applies swatch |
| | `subtitleFont` / `subtitleFontRemove` / `subtitleFontImport` | font index / index / `0` | Kotlin font picker / OS FileDialog |
| | `subtitleStyleReset` | `0` | Kotlin resets appearance |
| | `subtitleAutoSyncReload` / `subtitleAutoSyncCapture` / `subtitleAutoSyncCue` | `0` / `0` / cue index | Manual cue-capture AutoSync UI |
| **Watch Party** | `partyStart` / `partyCopyInvite` / `partyWatch` / `partySwitch` / `partyCatchUp` / `partyLeave` / `partyEnd` | `0` | `PlayerScreenRuntimePartyControls.kt` |
| | `partyHostOnly` / `partySharing` / `partyChatVisible` | `0` or `1` | `PlayerScreenRuntimePartyControls.kt` |
| | `partyRemoveMember:<memberId>` | `0` | Encodes target ID inside `type` |
| | `partyChatSend:<base64url>` | `0` | UTF-8 text URL-safe Base64 (no pad) inside `type` |
| | `partyChatRetry:<clientKey>` | `0` | Encodes failed message key inside `type` |
| **Linux repaint** | `overlayDirty` | `0` | Separate WK message handler; resets snapshot skip backoff |

---

## 5. Player UX & Complete Feature Matrix

### 5.1 OSD, Overlays & Chrome Behavior (`player-ui/controls.html`, `controls.js`, `loading-indicator.js`)
- **Opening overlay:** Full artwork backdrop + animated logo fill (clip-width driven by `openingProgress` `0..1`) or title fallback or canvas arc spinner (`loading-indicator.js`, 2 s cycle, cubic-bezier easing, accent gradient). Fades out 260 ms after `isLoading` clears.
- **Buffering spinner:** Centered canvas spinner shown when `isLoading && !showOpening && !activeModal && !showError`.
- **Pause metadata overlay:** When `pauseOverlayEnabled` and paused & ready & chrome hidden for **5,000 ms**, displays *"You're watching"*, logo/title, episode info, episode title, and description (`controls.js:1003-1052`).
- **Parental guide overlay:** Up to 5 warnings (`label · severity`) animated sequentially with vertical line grow → staggered row reveal → 5 s hold → reverse exit → sends `parentalGuideComplete` (`controls.js:707-804`).
- **Chrome auto-hide:** **3,500 ms** inactivity timer (`chromeActivityThrottleMs = 300 ms`), paused when loading, modal open, scrubbing, pointer inside/down over interactive chrome, or keyboard focus-visible inside chrome (`controls.js:2730-2800`).
- **Time display:** Click `#timeLabel` to toggle `elapsed / duration` vs `-remaining`.
- **Toasts:** Centered `#playerToast` (1,400 ms default; persistent during speed boost; icons for speed/aspect/volume/party).
- **PiP lock:** `#pipLockButton` / `#pipLockOverlay` / `#pipLockBadge` locks clicks/drags/resizes inside PiP (`controls.js:419-460`).
- **No thumbnail / storyboard / BIF trickplay scrubbing:** Scrubbing `#seek` (`0..1000` range) sends `scrubChange`/`scrubFinish` and updates progress pills only — no preview image frames exist anywhere in desktop code.

### 5.2 Chapters & Skip Intervals
- **Chapters (`NativePlayerController.kt:1165-1178`, `controls.js:2380-2490`):** Reads mpv `chapter-list/count`, `chapter-list/<i>/time`, `chapter-list/<i>/title` (gated by `androidExoChaptersEnabled`). Renders vertical tick marks on `#seek`, current chapter title above scrub bar, and a side panel (`#chaptersModal`) with live progress bar and `{time} left`.
- **Skip providers (`commonMain/.../player/skip/SkipIntroRepository.kt`, `SkipIntroApi.kt`):**
  1. **IntroDB** (`GET {IntroDbConfig.URL}/segments?imdb_id=...&season=...&episode=...` or `?imdb_id=...&is_movie=true`; submit via `POST /submit` with `Authorization: Bearer <key>`).
  2. **AniSkip** (`GET https://api.aniskip.com/v2/skip-times/{malId}/{episode}?types=op&types=ed&types=recap&types=mixed-op&types=mixed-ed&episodeLength=0`).
  3. **Anime-Skip GraphQL** (`POST https://api.anime-skip.com/graphql` with `X-Client-ID` header; requires user-configured `animeSkipClientId` & `animeSkipEnabled`).
  4. **Simkl ID resolver** (`SimklIdResolver.kt`): maps IMDb/MAL/Kitsu ↔ TVDB/AniList/episode offsets.
  5. **Container chapters (`ChapterSkipIntervals.kt:17-135`):** regex matches `op`/`opening`, `ed`/`ending`, `credits`, `recap`/`previously`, `intro` (promoted to opening only if no explicit OP), and `post/mid/after credits`. Duration guards: `5..240 s` (credits up to `900 s`).
- **Merge priority:** For **series**, container chapters win per category (`intro`/`outro`/`recap`), then IntroDB → AniSkip → Anime-Skip fill gaps. For **movies**, API results (IntroDB) take full priority when present.
- **Skip prompt UX (`controls.js:2630-2710`):** Lifts above metadata when chrome is visible; when chrome is hidden, shows a **10 s linear progress bar** and auto-hides. Pressing `Enter` on root while visible triggers `skipInterval`.
- **Submit Intro modal (`#submitIntroModal`):** Segment selector (`Intro`/`Recap`/`Outro`), `MM:SS` inputs, `Capture` buttons from current playhead (even >1 hour stays `MM:SS`), client validation `end > start`.

### 5.3 Next-Episode Auto-Play & Still Watching
- **`PlayerNextEpisodeRules.kt`:** Finds next `MetaVideo` sorted by `(season, episode)`. Triggers at:
  - Outro start if outro ends near file end;
  - Post-credits end (explicit chapter or heuristic gap `> 5,000 ms`) combined with user threshold so credits card never obscures a post-credits scene;
  - Fallback user threshold: `PERCENTAGE` (clamped `97..100%`) or `MINUTES_BEFORE_END` (clamped `0..3.5 min`).
- **Card UX (`controls.js:2690-2710, 3695-3740`):** Thumbnail (blurred if unwatched & setting enabled), title, status countdown, `Play` action, optional exit button during Still Watching. **Drag right > 8 px** to swipe-dismiss (`dismissNextEpisode`).
- **Still Watching (`PlayerStillWatching.kt`):** Triggers when enabled and `consecutiveAutoPlayCount >= threshold` (default `3`, range `2..6`). Pauses video, shows **60 s countdown**, exits player on expiry; resuming playback answers the prompt.

### 5.4 In-Player Stream & Episode Switching
- **`#sourceModal`:** Virtualized list (`SourceRowEstimatedHeight = 116px`, gap `8px`, overscan `720px`, binary-search offset lookup, dynamic height re-measure via `rAF`) with drag-scrollable filter chips, addon logo/name, badge chips (`TOP` or bottom placement), and formatted file size.
- **`#episodesModal`:** Two-view panel (`#episodeListView` with season filter chips, spoiler-blur on unwatched thumbnails, watched checkmarks ↔ `#episodeStreamsView` with inline stream picker for any episode).

### 5.5 Subtitles (Styling, Fonts, Online Fetch, Delay, Encoding)
- **Three-rail `#subtitleModal`:** Languages rail (`__off__` + counts) → Options rail (built-in + add-on cards with source chip, format badge, and `Auto synced` chip) → Style rail (visible once a track is selected) + sync status pill (`synced`, `not_needed`, `in_progress`, `no_fit`, `no_reference`, `failed`).
- **ASS/SSA override logic (identical across all 3 native bridges!):**
  - Non-ASS track → `sub-ass-override = "no"`.
  - ASS/SSA + `useLibass=false` (custom styling enabled) → `"force"` + `change-list sub-ass-style-overrides set Bold=1|0`.
  - ASS/SSA + `useLibass=true` + `fontSize != 54` (`assScale = fontSize / 54.0`) → `"scale"` + `sub-scale=assScale` + `sub-pos=100`.
  - ASS/SSA + `useLibass=true` + `fontSize == 54` → `"no"`.
- **Style properties mapped to mpv:** `sub-font-size` (`fontSizeSp * 3`, clamped `18..120`), `sub-pos` (`100 - bottomOffset/2`, clamped `0..150`), `sub-color` (`#AARRGGBB`), `sub-back-color`, `sub-border-style` (`outline-and-shadow` if back alpha `00` else `background-box`), `sub-outline-color`/`sub-border-color`, `sub-outline-size`/`sub-border-size` (`0..8`), `sub-bold`, `sub-shadow-color`, `sub-shadow-offset`, `sub-blur` (softened when no background box: opacity × `0.47`, blur `clamp(size*0.5+1, 1.5, 4)`), `sub-filter-sdh` & `sub-filter-sdh-harder`.
- **Custom fonts (`SubtitleFonts.desktop.kt`):** Imports `.ttf`/`.otf` via AWT `FileDialog` into `<rootDir>/subtitle-fonts/custom-<uuid>`. `SubtitleFontResolver` parses the OpenType `name` table (ID 16 typographic family, fallback ID 1) and stages the active font in `<cacheDir>/subtitle-font-active/<id>.ttf` for mpv `sub-fonts-dir` + `sub-font`.
- **Online subtitle fetch (`SubtitleRepository.kt`, `VideoHashComputation.desktop.kt`):** Queries installed subtitle addons; first computes the **OpenSubtitles 64-bit hash** via HTTP `HEAD` (`Content-Length`, `Accept-Ranges != none`) + two `65,536`-byte `Range` reads (head + tail), little-endian `Long` sum formatted `%016x`.
- **Manual delay:** `sub-delay` clamped `-60,000..+60,000 ms`, stepped `±100 ms`.
- **Manual cue-capture AutoSync panel:** `Reload`, `Capture`, and clickable cue list inside `#subtitleStylePanel` (`subtitleAutoSyncReload`/`Capture`/`Cue`).
- **Charset detection (`SubtitleCharsetDetector.kt`):** BOM (`UTF-8`, `UTF-16LE/BE`), fast valid-UTF-8 check, language-hinted legacy encodings (`windows-1250..1256`, `1258`, `874`, `KOI8-R`, `GB18030`, `Big5`, `Shift_JIS`, `EUC-KR`), universal fallback, plus **double-encoded Hebrew repair** (Ktuvit mojibake: Win-1255 misread as Latin-1 and re-saved as UTF-8).

### 5.6 Keyboard Shortcuts, Media Keys & Mouse/Touch Gestures

Verified from `controls.js:3040-3160, 4020-4590`:

| Input | Context | Action |
|---|---|---|
| `Space` (tap) | Video root | Play/pause quiet (`setPlaybackStateQuiet`) |
| `Space` (hold ≥ 220 ms) | Video root, `holdToSpeedEnabled` | Hold-to-speed boost (`1.0..4.0x`, default `2.0x`), resumes if paused, restores speed/pause on release or blur |
| `K` | Video root | Play/pause quiet |
| `J` / `ArrowLeft` | Video root | Seek `-10s` (`Shift`: fine seek `-1s`, accumulates toast) |
| `L` / `ArrowRight` | Video root | Seek `+10s` (`Shift`: fine seek `+1s`; debounced `300 ms` in Watch Party) |
| `ArrowUp` / `ArrowDown` | Video root | Volume `±5%` (caps at `100%` via keyboard; slider reaches `200%`) |
| `Arrow*` | Focused `#volumeSlider` | Native slider adjust (doesn't seek) |
| `Arrow*` | Modal open | Filter chips L/R (`episodes`/`sources`), audio track cycle (`audio`), speed cycle (`speed`), button focus wrap |
| `M` | Video root | Mute / restore `preMuteVolumeLevel` |
| `F` / `F11` / `Ctrl+Cmd+F` | Anywhere (except text input) | Toggle fullscreen |
| `Esc` | Party confirm / modal / PiP / fullscreen / windowed | Close confirm → close modal → exit PiP → exit fullscreen → back |
| `A` / `S` / `E` / `Q` / `` ` `` | Anywhere (except text input) | Toggle Audio / Subtitles / Episodes / Sources / Speed modal |
| `B` | Video root | Cycle next audio track |
| `V` | Video root | Toggle subtitle visibility (restores last active or first track if off) |
| `G` / `H` | Video root | Subtitle delay `-100 ms` / `+100 ms` |
| `O` | Video root | Toggle subtitle text opacity `50%` ↔ previous/`100%` |
| `I` | Video root | Decrease subtitle text opacity `-10%` |
| `P` | Video root | Toggle PiP (Win/Mac) |
| `Shift+,` / `Shift+.` / `/` | Video root | Previous speed / next speed / reset `1x` |
| `Shift+N` | Video root | Play next episode |
| `Enter` | Video root, skip prompt visible | Trigger skip interval |
| `Tab` | Hidden chrome | Reveal & hold chrome while focus-visible |
| Pointer click / dblclick | Video surface | Click (220 ms debounce): play/pause; dblclick: fullscreen (or exit PiP) |
| Pointer hold ≥ 220 ms | Video surface (`!isInPip`, move ≤ 12 px) | Hold-to-speed boost |
| First touch tap | Hidden chrome | Reveal controls without pausing |
| Mouse thumb buttons 3 / 4 (X11 8 / 9) | Anywhere | Seek `-10s` / `+10s` |
| Scroll wheel | Video surface / volume | Volume `±5%` (up to `100%`) |
| Scroll wheel | `#seek`/`.time-row`/`.scrub` or `Shift+wheel` | Fine seek `±5s` |
| PiP drag (> 6 px) / 8 px edge drag | PiP mode, unlocked | Native `dragWindow` / `resizeWindow` (`10..17` hit test) |
| OS media keys | macOS: `MPRemoteCommandCenter`; Linux: MPRIS2 D-Bus `org.mpris.MediaPlayer2.nuvio` | Play/Pause/Stop (Mac also Next/Prev → seek ±10 s) |

### 5.7 External Player Handoff & Progress Monitoring

Files: `ExternalPlayerPlatform.desktop.kt`, `VideoHandler.kt`, `WindowsVideoPlayers.kt`, `LinuxVideoPlayers.kt`, `MpvPlaybackMonitor.kt`, `VlcPlaybackMonitor.kt`, `ExternalPlaybackTracker.kt`.

- **Discovery:**
  - Always probes known install locations + `PATH`: **mpv**, **VLC**, and **IINA** (`iina-cli`, macOS only).
  - **Windows (`WindowsVideoPlayers.kt`):** JNA `Advapi32` scans `RegisteredApplications`, `Clients\Media`, `Explorer\FileExts\<ext>\UserChoice`, `OpenWithProgids`, `Applications\*\SupportedTypes` for `.mp4/.mkv/.avi/.mov/.webm/.m4v/.m3u8`; filters out browsers/editors/shells/ffmpeg.
  - **macOS (`player_bridge.mm:3547-3575`):** `NSWorkspace URLsForApplicationsToOpenContentType:` for `mp4/mkv/avi`, filtered to `LSApplicationCategoryType == public.app-category.video` and `Viewer` role.
  - **Linux (`LinuxVideoPlayers.kt`):** JNA `gio-2.0` `g_app_info_get_all()`, filters `"Player"` category + `"video/*"` MIME; Flatpak/Snap/env entries launch via `gio launch <desktopFile>`.
  - Custom executable picker supported via AWT `FileDialog` (saved in `PlayerSettingsStorage`).
- **Command-line flags & header forwarding:**
  - **mpv:** `--no-terminal`, `--force-media-title`, `--start`, `--user-agent`, `--referrer`, `--http-header-fields-append=Origin: ...`, `--sub-file=...`.
  - **IINA:** `--no-stdin`, `--keep-running`, `--mpv-resume-playback=no`, `--mpv-*` equivalents, `--mpv-sub-files=p1:p2`.
  - **VLC:** `--no-one-instance` (non-Mac), `--play-and-exit`, `--meta-title`, `--start-time`, `--http-referrer`, `--sub-file` (first local sub only), `:http-user-agent=...`.
  - Generic apps: URL only (no headers accepted).
- **Live external playback tracking:**
  - **mpv / IINA (`MpvPlaybackMonitor.kt`):** Injects `--input-ipc-server` (Windows Named Pipe `\\.\pipe\mpv-<uuid>` via JNA `kernel32`; POSIX Unix domain socket `/tmp/mpv-.../ipc` with `rwx------`). Sends JSON `observe_property` for `path`, `duration`, `pause`, `time-pos`, `eof-reached`. Throttles playing samples to 500 ms.
  - **VLC (`VlcPlaybackMonitor.kt`):** Injects `--extraintf=luacli --lua-config=cli={host='telnet://127.0.0.1:<port>',password='<uuid>'}` on Windows (`*console` stdout/stdin on Mac/Linux). Polls `status\nget_time\nget_length\n` every 500 ms.
  - **`ExternalPlaybackTracker.kt`:** Saves watch progress every 10 s (or on pause/seek) and scrobbles `START`/`PAUSE`/`STOP` to tracking services; detects seeks (`jump < -2s` or `> elapsed*2 + 2s`).

### 5.8 PiP, Fullscreen, Keep-Awake & Diagnostics
- **PiP (`DesktopPlayerPictureInPicture.kt`, `DesktopPlayerPipWindow.kt`):** Borderless always-on-top `JDialog` (`min 320×180`, default width `480`, bottom-right inset `24 px`). Moves ONLY the native surface via `reparentSurfaceNative(handle, pipHostPtr)` so Compose never loses its `SwingPanel` peer; shows restore button placeholder in main window.
  - Windows subclasses the `JDialog` HWND (`pipWindowSubclassProc`): `WM_NCCALCSIZE=0`, 8 px `WM_NCHITTEST` border, exact aspect-locked `WM_SIZING`, DWM rounded corners (`kDwmwcpRound`), dark border `RGB(65,65,65)`.
  - macOS tracks mouse drags with a local `NSEvent` monitor projecting diagonal drags onto the aspect diagonal and clamping to `visibleFrame` (`player_bridge.mm:1405-1535`).
- **Fullscreen (`DesktopAppFullscreen.kt`):**
  - Windows: strips `WS_CAPTION|WS_THICKFRAME` + extended edges, uses `WM_SETREDRAW FALSE/TRUE`, **nudges height by `-1px` then back** so AWT recomputes zero insets (preventing unpainted border when entering from maximized), then reapplies stored DWM dark chrome colors (`windows/player_bridge.cpp:320-430`).
  - macOS: calls native `NSWindow toggleFullScreen:` when exiting (avoids ComposeWindow bug when restoring to Maximized).
  - Linux: sets `graphicsConfiguration.device.fullScreenWindow` + `WindowPlacement.Fullscreen`.
- **Keep-Awake (`PlayerPlatformEffects.desktop.kt`, `LinuxKeepAwakeController.kt`):**
  - Windows: dedicated thread holding `SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED)`.
  - macOS: spawns `/usr/bin/caffeinate -d -i -w <pid>`.
  - Linux: holds **both** desktop D-Bus inhibitors (`org.gnome.SessionManager` + `org.freedesktop.ScreenSaver`) **and** `systemd-inhibit --what=idle:sleep --who=Nuvio --why=Media playback --mode=block cat` (stdin EOF cleans up even on JVM crash).
- **Diagnostics / Stream Info (`StreamInfoOverlay.kt:272-350`, `PlayerMediaInfo.kt:1-58`):** Lightweight 4-section modal (`Source`, `Video`, `Audio`, `Subtitle`) — no mpv `stats.lua` graphs/dropped-frame counters. Reads mpv properties:
  - `current-tracks/video/codec`, `video-params/w`, `video-params/h`, `container-fps`, `video-bitrate`, `current-tracks/video/dolby-vision-profile`, `video-params/gamma`, `video-params/pixelformat`
  - `current-tracks/audio/codec`, `audio-params/channel-count`, `audio-params/samplerate`, `current-tracks/audio/codec-profile`

---

## 6. Subtitle AutoSync (`autosync`) Architecture & Algorithm

### 6.1 Integration on Desktop (Contradicts Stale Doc!)
- `PlayerEngine.desktop.kt:129-160` wraps `NativePlayerController` in `AutoSyncMpvCoordinator` (`AutoSyncMpvEngineController`).
- Preferences persisted via `AutoSyncPreferencesDesktop.kt` (`nuvio_autosync_settings`, profile-scoped):
  - `preferredSubtitleAutoSyncOnStart` (code default **`true`**, despite `docs/subtitle-autosync.md` saying off!)
  - `aggressiveMode` (Thorough search, code default **`true`**)
  - `syncToleranceMs` (options `[0, 100, 200, 300, 400, 500]`, code default **`300` ms**)
- Candidate scopes: `STARTUP_SEARCH`, `SELECTED_ONLY` (manual pick), `SELECTED_THEN_SEARCH` (restored pick).
- Because libmpv does **not** expose live embedded subtitle cues, `allowLiveReference = false` — AutoSync relies solely on container index HTTP Range requests, and applies results by rewriting the subtitle file text (`AutoSyncSubtitleTextRetimer`) to `<cacheDir>/subtitles/autosync_<urlHash>_<contentHash>.<ext>` (cleaning stale files with the same prefix) and calling `controller.setSubtitleUri(path)`.
- Cancelling: selecting built-in track, disabling subtitles, manual delay (`cancelForManualSubtitleDelay`), calling `setSubtitleUri` directly, or disposing player cancels pending analysis and clears `AutoSyncSyncedSubtitle`.

### 6.2 Container Reference Indexing (`EmbeddedSubtitleTimelineLoader.kt`, `Mp4SubtitleSampleTables.kt`)
- Dedicated OkHttp client (`connect=3s, read=4s, call=5s`).
- Total timeout `7,000 ms`, max `16` range requests, max `24 MiB` downloaded; initial probe `512 KiB`, tail probe `4 MiB`, LRU cache size `2`, negative-cache TTL `120 s` (timeouts are **not** negative-cached).
- **Matroska / WebM (EBML parser):** Parses `SeekHead` (up to 4 hops), `Info` (`TimecodeScale`), `Tracks` (subtitle type `17`, flags default/forced/HI/commentary, IETF/legacy lang, codec ID incl. `S_HDMV/PGS`, `S_TEXT/ASS`, `S_TEXT/SSA`), and `Cues` (`CuePoint`/`CueTime`/`CueTrack`/`CueDuration`). Estimates missing PGS/text durations carefully.
- **MP4 (`Mp4SubtitleSampleTables.kt`):** Parses `moov` box (up to `24 MiB`) sample tables when EBML Segment is not found.
- Requires ≥ `8` cues spanning ≥ `30,000 ms` (`45,000 ms` in `AutomaticSubtitleSync`).
- **Outlier filtering (`AutoSyncReferenceConsistency.kt`):** If ≥ 3 reference tracks exist, drops inconsistent outlier tracks before deduplicating.

### 6.3 AutoSync V2 Alignment Algorithm (`AutomaticSubtitleSync.kt`, `AutoSyncDelayPreflight.kt`, `AutoSyncTimelineRetime.kt`)
Text-independent timing alignment (`autoSyncCpuDispatcher = Dispatchers.Default.limitedParallelism(2)`):
1. **Parallel prefetch:** Overlaps up to `6` alternative same-language subtitle downloads (`2` parses, `2` matches max; `4 MiB` max response, `15 s` timeout, retries HTTP `429` after `900 ms`).
2. **Stage 1 — Delay-only preflight (`AutoSyncDelayPreflight.kt`):**
   - Builds unit-scale activity timelines at **500 ms coarse bins** and **100 ms fine bins** (`±180 s` normal, `±600 s` wide, whole reference if partial target span `< 0.75×`).
   - Breaks dense-dialogue ties (`ε = 0.002`) by cue start-agreement (`±200 ms`).
   - Delay-only gates: `score ≥ 0.78`, `margin ≥ 0.02` (`0.01` stable override; relaxed for SDH or ≥ 1.5× over-segmented refs), segment score `≥ 0.68`, segment offset delta `≤ 500 ms`, drift `≤ 600 ms`. Fast-path early stop: `score ≥ 0.90`, `margin ≥ 0.04`, `3` passing segments, `≥ 2` probed refs.
3. **Stage 2 — Global affine discovery + Cue/Group DP retiming (`AutoSyncTimelineRetime.kt`):**
   - Searches scale ratios `0.94..1.06` (`dedup = 0.00035`) for frame-rate drift (`23.976 ↔ 24 ↔ 25 fps`).
   - Banded dynamic programming (`BAND_RADIUS_CUES = 28`, max gap bridge `250`) matching `1:1`, `1:2`, `2:1`, `1:3`, `3:1`, `2:2` cue groups with skips (`SKIP_REF=1.35`, `SKIP_TGT=1.85`, `COMPLEXITY=0.10`, `MAX_GROUP_COST=8.0`).
   - Cost tolerances: start/end `1,250 ms`, midpoint `1,500 ms`, duration `2,000 ms`.
   - Quality gates: target coverage `≥ 0.90` (or asymmetric extra-target gate: ref cov `≥ 0.90`, tgt cov `≥ 0.65`, avg cost `≤ 0.85`), avg group cost `≤ 1.10`, simple group ratio `≥ 0.55`, 3-third segment checks.
   - Local anchoring smooths outlier group shifts using a `±3` group median filter (`max deviation 250 ms`).
   - Single-pass post-DP affine refinement (triggers when residual `> 250 ms`, `≥ 30` groups) + output-only `2:2` reply boundary repair.
   - Separate conservative fallback matcher for sparse/forced tracks against full-dialogue references.
4. **Retiming writer (`AutoSyncSubtitleTextRetimer.kt`):** Rewrites SRT, WebVTT, and ASS/SSA timestamps in place while preserving styling/positioning/`[Fonts]`/`[Graphics]` bulk blocks verbatim (returns `null` for TTML). Clamps newly introduced cue overlaps.

### 6.4 AutoSync UX Flow
- Settings: toggle on/off, Thorough vs Quick (`aggressiveMode`), Tolerance `Off / 100–500 ms`.
- Per-subtitle override panel (`SubtitleSyncPanel.kt`): `DISABLE`, `FORCE_AUDIO`, `USE_EMBEDDED`, `ENABLE`.
- Status badge/pill: `IN_PROGRESS` (spinner), `SYNCED` (green check + `"Auto synced"` chip on card), `NOT_NEEDED` (arrow), `NO_FIT` (violet `!`), `NO_REFERENCE` (`-`), `FAILED` (red `×`), `DISABLED`.

---

## 7. AudioSync (`audiosync`) Architecture, DSP & ASR Pipeline

When embedded AutoSync finds no usable match (and outcome ≠ `SUBTITLE_UNAVAILABLE`), `AutoSyncMpvCoordinator` hands off to `DesktopAudioSyncFallback` → `MpvSpotAudioSyncFallback` → `SpotAudioSyncEngine`. **Off by default** (`AudioSyncSettings.fallbackEnabled = false`; `samplingMode = LOW`).

### 7.1 Native / External Dependencies
1. **Headless libmpv spot decoder (`LibmpvSpotReader.kt`):**
   - Loads `libmpv-2.dll` / `libmpv.2.dylib` / `libmpv.so.2` via **JNA** (reusing `NativePlayerBridge.nativeLibraryDirectory` on Win/Mac).
   - Opens temporary headless mpv instances per spot with: `vid=no`, `sid=no`, `ytdl=no`, `load-scripts=no`, `cache=no`, `demuxer-readahead-secs=2`, `network-timeout=20`, `hr-seek=yes`, `ao=pcm`, `ao-pcm-file=<temp.pcm>`, `ao-pcm-waveheader=no`, `audio-format=float`, `audio-samplerate=16000`, `audio-channels=mono`, `start`/`end`, `alang`, and forwarded HTTP headers.
   - Refuses playlists (`.m3u8`/`.mpd`) and unseekable streams (`time-pos` miss `> 30 s`).
2. **Silero VAD v5 — Pure Kotlin (`SileroVad.kt`, `SileroVadBundle.kt`):**
   - **Zero native runtime required.** Loads bundled float16 weights `composeResources/files/silero_vad_v5_16k.bin` (magic `NSVAD16\0`, 14 tensors).
   - Runs 256-pt Hann-windowed STFT (hop 128, 64-sample context + 64-sample reflect pad) → 4× Conv1d+ReLU → 128-unit LSTM → 1×1 projection on **512-sample (32 ms) chunks at 16 kHz** (~0.4M MACs/chunk).
3. **sherpa-onnx Zipformer ASR (`DesktopAsrModel.kt`, `DesktopSpeechRecognizer.kt`, `AsrModelFiles.kt`):**
   - JVM/native runtime dependency: **`com.k2fsa.sherpa.onnx` v1.13.8** (`sherpa-onnx-jvm` + OS/arch native jar, SHA-256 pinned in `build.gradle.kts:1163-1197`).
   - Downloadable model (~**74 MB**, stored in `<rootDir>/audiosync/asr/`, SHA-256 verified):
     - Primary ORT int8: `https://github.com/NuvioMedia/speech-models/releases/download/gigaspeech-2023-12-12-ort-v1/` (`encoder.int8.ort` 72.88 MB, `decoder.int8.ort`, `joiner.int8.ort`, `tokens.txt`) with `GraphOptimizationLevel=0`, `use_memory_mapped_ort_model=1`.
     - Fallback upstream ONNX: `https://huggingface.co/k2-fsa/sherpa-onnx-zipformer-gigaspeech-2023-12-12/resolve/f7515a672ffb69232794aaaa44a0a360f7f25cd1/`.
   - Uses `OfflineRecognizer` (`greedy_search`, 80-dim features, 16 kHz, `threads = clamp(cores/2, 1, 4)`). Shared singleton kept alive **3 minutes** after last release.

### 7.2 Two-Layer Audio Alignment Algorithm
1. **Dialogue spot planning (`DialogueSpotPlanner.kt`):**
   - Skips first `3 min` and last `6 min` (credits). Divides film into sections, scores 5 s windows for dialogue density × pause-rhythm irregularity (`1 + min(CV, 1)`) × opening speech share (8 s window ±20 s slack). Orders middle-first then farthest-from-chosen.
   - Budgets (`SpotAudioSyncEngine.kt:850-865`): `SPOT_MS = 30 s`, `LOW` = `3` spots / `75 MB` cap; `HIGH` = `4` spots / `150 MB` target / `400 MB` max; `OFF` = disabled (desktop has no live PCM tap into the playing mpv instance — it only reads spots ahead!). Min spot length `8 s`, min film `20 min`, max `2` restarts on subtitle switch.
2. **Layer 1 — Speech-Envelope Cross-Correlation (`SubtitleAudioAligner.kt`, `AudioSyncTracker.kt`):**
   - Renders subtitle track to the 32 ms speech grid and computes **masked Pearson correlation** against Silero VAD probabilities using running prefix sums (`≤ 256` lags), edge sums (`≤ 2,048` frames), or custom Kotlin `Fft` (`Fft.kt`).
   - Tests **7 frame-rate ratios**: `1.0`, `24000/23976`, `23976/24000`, `25/23.976`, `23.976/25`, `25/24`, `24/25`.
   - Applies **`DETECTOR_BIAS_MS = 200.0 ms`** (empirically tuned on ~590 subtitles to compensate Silero reaction lag + subtitle lead).
   - `AudioSyncTracker` tracks provisional estimates (near range `±8 s`: `5` cues, prom `≥ 0.08`, `2` repeats; general: `8` cues, `20 s` known, `5 s` speech, prom `≥ 0.15`, `3` repeats, rate veto margin `0.0`) before promoting to a confirmed piecewise `SubtitleSyncModel(segments=[{fromMediaMs, scale, shiftMs}])`.
3. **Layer 2 — English ASR Word-Anchor Matching (`AsrSyncEngine.kt`, `WordAnchorMatcher.kt`, `SubtitleBridge.kt`):**
   - Transcribes speech segments via sherpa-onnx Zipformer.
   - Tokenizes English subtitle words (ignores `<3` chars & stop words; skips words occurring `> MAX_OCCURRENCES`). Each match votes for `mediaSec - subSec` weighted `1/occurrences` + `+1` bonus per matching adjacent word in the same segment.
   - Confident lock requires `≥ 3` segments, `score ≥ 3.0`, `score ≥ 2.5 × max(runnerUp, 0.5)`.
   - For **translated (non-English) subtitles**, bridges through an English reference subtitle (`SubtitleBridge.kt`), even fetching up to 6 fallback English subtitles from **`https://opensubtitles-v3.strem.io`** if the user has none!
   - Fine-tunes word-anchor lock against the VAD speech timeline.
4. **Application:** `MpvSpotAudioSyncFallback` ticks every `250 ms`, retimes subtitle text via `AutoSyncSubtitleTextRetimer` + `SyncModelTimeMapping` (lines from cut scenes map to `0 ms`), writes `autosync_audio_<hash>_<copyHash>.<ext>`, swaps it into mpv. Reports failure toast only after `5 min` of active playback without a confirmed match; continues searching silently.

---

## 8. Watch Party (`party`) Protocol & UI Integration

Files: `commonMain/kotlin/com/nuvio/app/features/party/*` (16 files), `PlayerScreenRuntimeParty.kt`, `PlayerScreenRuntimePartyControls.kt`, `player-ui/party.js`, `player-ui/party.css`.

### 8.1 Transport, Auth & RPC API (`PartyApi.kt`, `PartyChannel.kt`)
- **Backend:** **Supabase PostgREST RPCs** + **Supabase Realtime** (requires authenticated, non-anonymous user + server capability `watchParty` + `watch_party_enabled()` returning `true`).
- **Room codes (`PartyRepository.kt:712-718`):** 6 characters from unambiguous alphabet `ABCDEFGHJKLMNPQRSTUVWXYZ23456789` (no `0/O/1/I`). Display format `ABC DEF`; invite link `https://nuvio.tv/party/<code>` (or `nuvio://party/<code>` on custom servers). Default max members: `3`.
- **PostgREST RPCs:** `watch_party_create`, `watch_party_join`, `watch_party_link_profile`, `watch_party_preview`, `watch_party_heartbeat` (every **2 min**), `watch_party_update` (debounced **1.5 s** after playback publish), `watch_party_leave`, `watch_party_end`, `watch_party_set_host_only`, `watch_party_remove_member`, `watch_party_send_message`, `watch_party_list_messages`, `watch_party_clock`, `watch_party_enabled`.
- **Realtime channel:** Private channel `watch-party:<partyId>` (`isPrivate = true`, `receiveOwnBroadcasts = false`, `acknowledgeBroadcasts = false`, presence key = `memberId`).
- **Broadcast events:** `state`, `state_request`, `status`, `control`, `member_joined`, `member_left`, `ended`, `media`, `stream`, `chat` (companion view subscribes only to `chat`, `media`, `member_left`, `ended`).

### 8.2 Clock Sync (`PartyClock.kt`)
- Initial sample from `create`/`join` response `server_time_ms`, followed by **`4` RPC samples** to `watch_party_clock` spaced **`0.4 s`** apart.
- Tracks minimum RTT sample only (`bestRoundTripMs`); sets `anchorServerMs = serverMs + rtt/2` against `TimeSource.Monotonic`.

### 8.3 Playback State Sync & Drift Correction (`PartySync.kt`, `PlayerScreenRuntimeParty.kt`)
- `PartyPlayback`: `{ seq, member_id, paused, position_ms, rate (0.25..4f), at (serverMs), media_key, waiting }`.
- Ordering: strictly `seq > current.seq`, tie-broken by lexicographic `member_id`.
- Expected position: `paused ? positionMs : positionMs + (nowMs - at) * rate` (clamped `[0, durationMs]`).
- **Control loop tick:** `250 ms` loop; drift correction evaluated every **`500 ms`** after a **`2.5 s` seek settle** window (`SEEK_SETTLE`).
- **Exact drift thresholds:**

| Condition | Threshold | Action |
|---|---|---|
| Paused drift | `> 500 ms` | Hard `seekTo(expected)` |
| Playing hard seek | `> 1,500 ms` | Hard `seekTo(expected + seekLeadMs)` (adaptive `0..3,000 ms` lead learned from post-seek residual!) |
| Playing rate nudge start | `> 250 ms` | Soft speed nudge: `rate × (1 - 0.05)` if ahead, `rate × (1 + 0.05)` if behind |
| Playing rate nudge stop (hysteresis) | `≤ 80 ms` | Restore base `playback.rate` |
| Outside play/pause mismatch | `> 1,200 ms` | Controllers publish state; locked guests either snap back (if playing) or enter `partyBehind` (if paused) |
| Seek notice toast | `> 2,000 ms` | Emit `PartyNotice` |
| Own-seek gap to enter/rejoin "behind" | `2,000 ms` | Seek back when locked → `OwnSeek.Behind`; seek near party → `CatchUp`; seek forward while synced → `Blocked` |

### 8.4 Permissions, Buffering Coordinator & Stream Sharing
- **Host-only mode (`hostOnly`):** Non-hosts cannot publish `state`; client drops non-host `state` broadcasts when `hostOnly == true`. Host can toggle `hostOnly`, remove members, switch party media, and end party (`canEnd` when `members > 1`).
- **Buffering coordinator (`coordinatorLoop`, every `500 ms`):** Elected coordinator is host if online (or first online member when `!hostOnly`). Reporting `Buffering` requires `1,000 ms` continuous loading. When any member on the same `mediaKey` is `Loading`/`Buffering` (and grace `3 s` after last resume has passed), coordinator publishes `paused=true, waiting=true`. Auto-resumes once all members are ready **or after `15 s` `WAIT_LIMIT`**, adding stalled members to `ignoredWaiting` until they report `Ready`.
- **Stream sharing (`sharing`):** Host broadcasts `PartyStream` (URL + headers + `response_headers` + badges + **`clear_keys`**). Guests reject non-shareable URLs (`localhost`/`127.*`/`0.0.0.0`/`[::1]`). **Security guard (`PlayerScreenRuntimeParty.kt:190`):** blocks sharing media-server streams (`stream.serverTarget != null`) that carry auth headers so server tokens are never leaked to guests!
- **Chat (`PartyChat.kt`):** Max `500` chars, history fetch `100`, memory cap `200`, optimistic local `Sending` → confirmed `Sent` (merged by 20-char `clientId`) or `Failed` (retry button). Sent via URL-safe Base64 `partyChatSend:<b64>` event over WebView IPC. **Zero reaction/emoji features exist.**

### 8.5 `party.js` / `party.css` Integration
- `#partyButton` in header (hidden when `!available`), `#partyPill` top-center (avatar stack max 3 + `+N`, unread badge, animated status text; pinned on disconnect/waiting/notice/paused-behind).
- `#partyModal` side panel with sliding tab indicator (`Party` / `Chat`), 6-slot code display + copy invite button (1.8 s check icon), member list with presence dots & host badge & remove button, `hostOnly`/`sharing` switches (1.5 s optimistic settle), catch-up / watch-with-party / switch-party cards, confirmation alertdialog (`#partyConfirm`), and auto-resizing chat composer (max height `102 px`, `Enter` sends, `Shift+Enter` newline, FLIP row animation + "New messages" pill when scrolled up `> 24 px`).

---

## 9. Trailer Playback Architecture (Windows vs macOS/Linux)

### 9.1 YouTube Extraction (`fullCommonMain/.../trailer/InAppYouTubeExtractor.kt`, `TrailerPlaybackResolver.kt`)
- **In-app pure Kotlin InnerTube extractor** (`30 s` total timeout, `20 s` per request, **`10 min` cache** keyed by YouTube URL).
- Calls InnerTube API with 3 spoofed clients in priority order:
  1. `visionos` (`clientId=101`, `RealityDevice17,1`, `visionOS 26.5.23O471`, priority `0` — preferred for separate streams!)
  2. `android` (`clientId=3`, `20.10.35`, Android 14, priority `1`)
  3. `ios` (`clientId=5`, `20.10.1`, `iPhone16,2`, iOS 17.4, priority `2`)
- **Desktop extraction helpers (`desktopMain/.../trailer/TrailerExtractionPlatform.desktop.kt`):**
  - **IPv6-aligned DNS on Windows (`playerAlignedDns`):** YouTube binds stream URLs to the requesting IP address family. Because libmpv prefers IPv6 on Windows dual-stack networks while JVM defaults to IPv4, OkHttp sorts `Inet6Address` first whenever a non-ULA global IPv6 address exists.
  - **Separate format rules:** Windows accepts any codec/container (`supportsSeparateVideo/Audio = true`); macOS/Linux restrict separate streams to **`mp4` video + `m4a` audio**.
  - **Stream preference:** Non-Windows prefers HLS manifest when `manifest.height >= bestVideo.height`; Windows prefers separate adaptive video+audio streams.
  - **Alternate CDN host probing (`googlevideo.com`):** Reads `mn` query parameter, builds alternate `rr{i+1}---...sn-...` hosts, races concurrent `Range` probes (first 64 KB + last 64 KB via `clen`, `2 s` connect/read timeout, `4 s` total timeout).

### 9.2 Inline Hero Trailer Rendering Surface

| Platform | File | Engine & Rendering |
|---|---|---|
| **Windows** | `windowsDesktopMain/.../HeroTrailerPlayerSurface.desktop.kt`, `NativeMpvSurfacePlayer.kt`, `LibMpv.kt` | Custom **JNA `LibMpv` (`libmpv-2.dll`)** on dedicated daemon thread (`nuvio-trailer-mpv`), `vo=libmpv`, `hwdec=auto-copy`, `cache=yes`, `demuxer-max-bytes=64MiB`, `demuxer-readahead-secs=2`, separate audio via `loadfile <v> replace -1 audio-files-append=%<byteLen>%<a>`. Uses **`mpv_render_context` software render API (`sw`, `bgr0`)** double-buffered into Skia `Bitmap(BGRA_8888, OPAQUE, sRGB)` (max `1920×1080`), forces opaque alpha byte when needed, draws via Compose `Canvas` with `300 ms` alpha fade. Avoids Win32 HWND airspace bugs over hero banners! `15 s` first-frame timeout. |
| **macOS & Linux** | `nonWindowsDesktopMain/.../HeroTrailerPlayerSurface.desktop.kt` | **`io.github.kdroidfilter.composemediaplayer`** (`rememberVideoPlayerState()` + `VideoPlayerSurface`), `openUri(uri, audioUri, InitialPlayerState.PAUSE)`, `12 s` open timeout, `ContentScale.Crop` + **`1.35f` scale** when `fillFrame=true`. |

- **Full popup trailer player (`commonMain/.../trailer/TrailerPlayer.kt`):** Reuses `PlatformPlayerSurface` (the main native libmpv + WebView player!) with `useYoutubeChunkedPlayback=true`, `useNativeController=false`, and Compose `TrailerPlayerControls`.
- **Letterbox detection (`commonMain/.../trailer/LetterboxDetector.kt`):** Samples `64×120` frames every `400 ms` during first `20%` of duration; detects dark rows (`luma ≤ 40`, `< 3%` bright pixels), bar fraction `3..20%`, adds `1%` padding, requires `4` stable samples (`±1.5%`) before zooming `1 / (1 - 2*bar)`.

---

## 10. Known Source Quirks, Bugs & Doc Drift

1. **`controls.js` duplicate window hook definitions:** `window.nuvioNativeViewportChanged` and `window.nuvioNativeResizeEnded` are defined at lines `2463-2481` (with `nativeViewportTimer`, `syncSkipPromptPlacement`, `renderActiveModal`) and **silently overwritten** at lines `3924-3936` by stripped-down versions that drop the timer, skip-prompt placement sync, and modal re-render!
2. **`stream-lavf-o` typo in Win & Mac bridges:** `reconnect_on_http_error=%23%408,429,...` (`windows/player_bridge.cpp:1892`, `macos/player_bridge.mm:1744`) likely meant `408` instead of `%23%408`.
3. **macOS `PlayerMetalView` naming misdirection:** Named Metal, actually uses deprecated `CAOpenGLLayer` + OpenGL 3.2 Core.
4. **Linux `seekTo` / `clearExternalSubtitles` / `volume` / `demuxer` parity gaps vs Win/Mac:**
   - Linux `seekTo` uses `"absolute"` (keyframe) instead of `"absolute+exact"`.
   - Linux `clearExternalSubtitles` calls `sub-remove` with no ID (only removes current track) instead of looping all `external==yes` sub tracks.
   - Linux `adjustVolume(delta)` treats `delta` as `0..1` fraction (`delta * 100.0`), while Win/Mac treat `delta` as `0..100` percent (harmless currently because `NativePlayerController` uses `setVolume`, not `adjustVolume`).
   - Linux omits `config=no`, `demuxer-max-bytes=150MiB`, `stream-lavf-o`, `dither-depth=auto`, `tone-mapping=bt.2390`, `target-colorspace-hint-strict=no`.
   - Linux `setSpeed` does not clamp to `0.25..4.0`.
   - Linux `buildTracksJson` omits `codecDisplayName` beautification (shows raw codec strings).
   - Linux `applySubtitleStyle` uses `sub-border-color`/`sub-border-size` while Win/Mac use `sub-outline-color`/`sub-outline-size` (mpv aliases, functionally equivalent).
5. **Stale `docs/subtitle-autosync.md`:** Contradicts actual defaults (`true`, `300 ms`), libmpv support (`AutoSyncMpvCoordinator`), and audio fallback (`MpvSpotAudioSyncFallback`).
6. **Windows `mpvEndFileError` vs `mpvEndFileAudioError`:** All 3 bridges emit `mpvEndFileAudioError` on audio errors, while `NativePlayerController.kt:139` only checks `type == "mpvEndFileError"` for the inline error path (delegating `mpvEndFileAudioError` through generic `onEvent`).
7. **macOS `mpv_set_option_string` after `start` / Windows `start`:** Windows & macOS pass `start` as `loadfile` option; Linux sets global option `start` before `loadfile`.

---

## 11. 1:1 Rebuild Notes & Priority Risks

1. **Decide overlay strategy early:** Rebuilding the exact native-WebView-over-libmpv split requires maintaining 3 C++/ObjC++ bridges + 3 WebView engines + an offscreen XComposite snapshot pipeline on Linux. If targeting a fresh rebuild with Rust/Tauri/Flutter/Qt/modern GPU UI, prefer **single GPU texture compositing** (e.g., libmpv render API / Metal / D3D11 / Vulkan texture behind your native UI layer) — it eliminates macOS `CAOpenGLLayer` deprecation, Linux XComposite CPU snapshots (~30 fps BGRA `overlay-add`), and Windows HWND airspace hacks in one stroke.
2. **Fix macOS renderer on day one:** If staying on libmpv on macOS, target `vo=gpu-next` + MoltenVK/Metal or `libmpv` Metal/Vulkan interop rather than Apple-deprecated `CAOpenGLLayer`.
3. **Preserve high-value engineering wins verbatim:**
   - macOS `avfoundation` `ao-volume` (`0..100`) + softvol (`>100`) split.
   - `setlocale(LC_NUMERIC, "C")` before `mpv_create()`.
   - ClearKey `demuxer-lavf-o` `%n%` quoting + single-key fallback.
   - Windows dual-stack IPv6-aligned DNS for YouTube trailer extraction + `mn` alternate-host range probing.
   - AutoSync V2 delay-preflight → affine/banded-DP → in-place text retimer (fixing the stale doc expectations).
   - Pure-Kotlin/portable Silero VAD v5 + masked FFT Pearson correlation + optional Zipformer ASR word-anchor bridge.
   - Watch Party `PartySync` hysteresis (`250 ms` nudge start / `80 ms` stop / `1,500 ms` seek / adaptive `seekLeadMs` / `15 s` buffering wait limit / server-token share guard).
   - `DesktopPlaybackUserAgent` Chrome 133 → `NuvioPlayer/1.0` single retry on HTTP `403`/`428`.
4. **Close the desktop parity gaps if desired:** Implement `setAudioDelayMs` (`audio-delay`), `af=volume`/`dynaudnorm` (amplification & night mode), screenshot/frame-step, `secondary-sid` dual subtitles, `deinterlace`, and `stats` overlay — all trivial once libmpv is directly wrapped.
