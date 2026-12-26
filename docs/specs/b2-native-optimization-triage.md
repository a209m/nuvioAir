# B2 — NuvioAir Size Optimization Blueprint, Native Strategy & Reference Bug/Parity Triage

> **Reference audited:** `NuvioDesktop 0.1.45-beta` (`VERSION_CODE=45`, `com.nuvio.media.desktop`) at [`NuvioDesktop-0.1.45-beta`](https://github.com/NuvioMedia/NuvioDesktop/tree/0.1.45-beta)  
> **Inputs:** Audits [a1-shell-design.md](./a1-shell-design.md), [a2-player-media.md](./a2-player-media.md), [a3-discovery-catalog.md](./a3-discovery-catalog.md), [a4-sources-streaming.md](./a4-sources-streaming.md), [a5-accounts-sync-tracking.md](./a5-accounts-sync-tracking.md), [a6-settings-packaging.md](./a6-settings-packaging.md), plus direct inspection of `composeResources/`, `desktopMain/resources/`, `desktopMain/native/`, `composeApp/libs/`, `native/usenet/`, `composeApp/build.gradle.kts`, and `scripts/linux/nuvio-flatpak.yml`.  
> **Honest measurement rule:** Sizes from files on disk and Git LFS pointer `size` headers are labeled **Exact**. Build-time downloaded artifacts (`nuvio-usenet`, `sherpa-onnx`, `quickjs-kt`, Temurin JDK 25, Skiko, Maven JARs) and runtime telemetry not present in this checkout are labeled **Not materialized** / **Baseline est.** — no fabricated measurements.

---

## Executive Highlights (New Findings Beyond Audits 1–6)

Direct binary inspection uncovered **four material facts** missed by Audits 1–6:

1. **`nuvio_engine` IS a `libtorrent/2.0.12.0` + `OpenSSL 3.5.7` C ABI wrapper.** Audit 4 stated "NOT libtorrent"; binary symbol/string inspection across all three OS binaries (`nuvio_engine.dll`, `libnuvio_engine.so`, `libnuvio_engine.dylib`) proves `nuvio_engine` wraps **`libtorrent/2.0.12`** + **`OpenSSL 3.5.7`** behind **26 clean C ABI exports** (`nuvio_engine_*`). No JVM wrapper is required for a Rust rebuild.
2. **All 6 colorway `.icns` files in `desktopMain/resources/icons/` have corrupt little-endian lengths inside a big-endian Apple ICNS header.** Only `nuvio-app-icon-transparent.icns` (`456,341 B`) is valid big-endian ICNS. Switching app icons on macOS via `MacAppIconUpdater` copies malformed headers (and `gold` is missing entirely).
3. **282,158 B of cross-folder duplicate icon PNGs** exist between `composeResources/drawable/` and `desktopMain/resources/icons/` (all 6 non-gold transparent PNGs are byte-identical duplicates; `original` exists **3 times**), plus **407,914 B** of legacy Android locale alias XMLs (`values-iw` has drifted **80 strings behind** `values-he`).
4. **License constraint:** Root `LICENSE` and `nuvio-usenet` are **GPL-3.0**. Because `nuvio_engine` embeds **OpenSSL 3.5.7 (Apache-2.0)**, any combined distribution with FFmpeg/`libmpv` **must build FFmpeg/mpv as GPLv3** (`--enable-gpl --enable-version3`), never GPLv2-only (Apache-2.0 is incompatible with GPLv2-only). Also, `nuvio_engine`'s own wrapper license is absent from `desktopMain/resources/licenses/` and `nuvio-engine-jvm-0.1.9.jar`.

---

## 1. Asset & Binary Bloat Audit

### 1.1 Exact Breakdown of `composeResources` (`commonMain`)

Total measured on disk: **`12,375,596 B` (`11.80 MiB`)** across `376` files. Gzip (optimal) total: **`3,802,613 B` (`3.63 MiB`)**.

| Category | Files | Raw Bytes | Raw MiB | Gzip Bytes | % of Raw | Notes & Key Offenders |
| :--- | ---: | ---: | ---: | ---: | ---: | :--- |
| `values*` (33 locale dirs) | 252 | `9,099,728` | `8.68` | `1,776,051` | 73.5% | Base `values/` = 10 XMLs (`307,388 B`, 3,478 `<string>`, 10 `<plurals>`). Largest: `values-el` (`416,384 B`), `values-ru` (`405,218 B`), `values-ta` (`394,009 B`, fragmented into **32 XML files**), `values-bn` (`360,376 B`). Includes drifted Android aliases `values-iw` (`282,872 B`, 80 fewer strings than `values-he`) & `values-in` (`125,042 B`, dup of `values-id`). |
| `files/` | 9 | `1,841,440` | `1.76` | `~769,000` | 14.9% | `silero_vad_v5_16k.bin` (`487,238 B`, `456,151 B` gz) + **7 Lottie splash JSONs** (`1,340,437 B` raw / `299,090 B` gz; `191,469–191,510 B` each, 12 layers, 0 embedded raster assets, `1536×1536` 60fps 72 frames / 1.2s) + `licenses/audio_sync_NOTICE.md` (`13,765 B`). |
| `drawable/` | 47 | `1,002,154` | `0.96` | — | 8.1% | 8 wordmarks (`1085×344` RGBA PNG, `468,755 B`), 7 transparent icons (`256×256` RGBA, `272,657 B`), 7 opaque icons (`256×256` RGB, `137,333 B`), `launch_symbol.png` (`588×588` RGBA, `41,696 B`), `jellyfin_logo.png` (`192×192`, `25,199 B`), `introdb_favicon.png` (`256×256`, `22,040 B`), 22 small SVGs/XMLs (`34,474 B`). |
| `font/` | 3 | `265,452` | `0.25` | — | 2.1% | `jetbrains_sans_{regular,semibold,bold}.ttf` (`88,220` / `88,636` / `88,596 B`). No italic/medium/extrabold bundled. |
| `drawable-{mdpi..xxxhdpi}/` | 65 | `166,822` | `0.16` | — | 1.3% | 13 rating badge PNGs × 5 Android DPI buckets: `mdpi` (`11,233 B`), `hdpi` (`18,794 B`), `xhdpi` (`25,223 B`), `xxhdpi` (`45,273 B`), `xxxhdpi` (`66,299 B`, `65,037 B` gz). |
| **Total** | **376** | **`12,375,596`** | **`11.80`** | **`3,802,613`** | **100%** | |

#### Verified Duplicate, Unused & Mobile-Only Assets in `composeResources`

| Issue | Asset(s) | Wasted Raw Bytes | Evidence |
| :--- | :--- | ---: | :--- |
| Legacy Android locale aliases | `values-iw/` (8 files, `282,872 B`), `values-in/` (2 files, `125,042 B`) | `407,914` | Exact duplicate SHA-256 on 8 XMLs (`values-he`/`iw` & `values-id`/`in`); `values-iw/strings.xml` drifted 80 strings behind `values-he`. |
| Unreferenced template drawable | `drawable/compose-multiplatform.xml` | `1,493` | 0 Kotlin references. |
| Unreferenced SVG | `drawable/trailer_play_button.svg` | `1,811` | 0 Kotlin references. |
| Legacy wordmark (superseded) | `drawable/app_logo_wordmark.png` | `52,070` | 0 Kotlin references (`AppIconResources.kt:32-38` references `_original`, `_gold`, `_arctic_blue`, `_emerald`, `_rose_gold`, `_copper`, `_graphite` only). |
| Unused nav drawables | `drawable/sidebar_home.xml` (`2,239 B`), `drawable/sidebar_settings.xml` (`2,661 B`) | `4,900` | `AppShellComponents.kt:530,836,869` uses `Icons.Filled.Home` & `Icons.Rounded.Settings` instead (only string `"sidebar_home"`/`"sidebar_settings"` IDs match). |
| Redundant Lottie color variants | 6 of 7 `files/splash_*.json` | `~1,148,968` | All 7 share identical 12-layer `1536×1536` geometry (`op=72`, `fr=60`, `assets=0`); `splash.json` vs `splash_gold.json` differ by only 25 B in length (color shift shifts byte offsets). |
| Redundant Android DPI buckets | `drawable-{mdpi,hdpi,xhdpi,xxhdpi}/` (52 PNGs) | `100,523` | Desktop only needs crisp vector SVGs or single `@3x`/`xxxhdpi` assets. |
| Duplicate `AppIcon` PNGs across resource roots | 6 `app_icon_*_transparent.png` duplicated in `desktopMain/resources/icons/` (+ 3rd copy `nuvio-app-icon-transparent.png`) | `282,158` | Exact SHA-256 match across roots (see §1.2). |

---

### 1.2 Exact Breakdown of `desktopMain/resources`

Total measured on disk: **`1,850,867 B` (`1.77 MiB`)** across `31` files. Gzip (optimal) total: **`1,517,769 B` (`1.45 MiB`)**.

| Subdir | Files | Raw Bytes | Raw MiB | Details |
| :--- | ---: | ---: | ---: | :--- |
| `icons/` | 21 | `1,477,036` | `1.41` | `nuvio-app-icon-transparent.icns` (`456,341 B`, **valid** 10-size Apple ICNS), `nuvio-app-icon-transparent.png` (`46,147 B`, **dup #3**), 7× `.ico` (`503,226 B`, 11 sizes each incl. `gold` `79,488 B`), 6× colorway `.icns` (`235,709 B`, **all 6 corrupt LE headers**, `gold` missing), 6× colorway `.png` (`235,613 B`, **all 6 exact dups of `composeResources`**, `gold` missing). |
| `player-ui/` | 6 | `354,660` | `0.34` | `controls.js` (`177,381 B`), `controls.css` (`74,915 B`), `controls.html` (`44,770 B`), `party.js` (`32,161 B`), `party.css` (`22,712 B`), `loading-indicator.js` (`2,721 B`). |
| `controller/audio/` | 3 | `17,948` | `0.02` | Mono 44.1 kHz 16-bit PCM: `select.wav` (`7,982 B`), `back.wav` (`7,100 B`), `navigate.wav` (`2,866 B`). |
| `licenses/` | 1 | `1,223` | `0.001` | `react-native-jelly-tabs.txt` (MIT). |
| **Total** | **31** | **`1,850,867`** | **`1.77`** | |

> **Resource Optimization Target (Combined `composeResources` + `desktopMain/resources`):**  
> From **`14.23 MB` raw (`5.32 MB` gz)** down to **`~3.0–3.6 MB` raw (`~1.5–1.9 MB` gz)** — **~75% raw reduction** with 100% visual & localization parity:
> 1. **Deduplicate & fix icons:** Keep single source of truth for 7 transparent icon PNGs + generate valid multi-size `.ico` (Windows) and valid big-endian `.icns` (macOS, **fixing Gold + all 6 corrupt LE headers**). Delete `nuvio-app-icon-transparent.png` dup & `compose-multiplatform.xml` / `trailer_play_button.svg` / `app_logo_wordmark.png` / `sidebar_{home,settings}.xml`. Saves **`~342 KB`**.
> 2. **Convert raster wordmarks/icons to WebP or SVG:** 7× `app_logo_wordmark_*.png` (`416 KB`) -> 1 template SVG recolored by theme accent (~3–5 KB, or lossless WebP ~90 KB); 7× opaque + 7× transparent `256×256` icons -> WebP q90 (~60–80 KB total vs 410 KB); `launch_symbol.png` + `jellyfin_logo.png` + `introdb_favicon.png` -> WebP/SVG (~15 KB vs 89 KB); 65 rating badge PNGs -> 13 SVGs or 13 `@3x` WebP (~20 KB vs 167 KB). Saves **`~550–650 KB`**.
> 3. **Collapse 7 Lottie JSONs -> 1 template + palette map (or native vector animation):** Keep 1 `splash.json` (~43 KB gz, minified ~120 KB raw) and tint layers dynamically per `AppIconOption` (or re-author the 12-layer logo intro natively in canvas/shader ~5 KB). Saves **`~1.15–1.33 MB` raw**.
> 4. **Compile locales (drop `values-iw`, `values-in`, merge `values-ta` 32 XMLs):** Convert XML strings to compact binary/MessagePack/phf or brotli-compressed JSON table loaded lazily per selected locale (`en` always bundled ~60 KB gz, remaining 30 locales ~1.1 MB brotli or lazy-downloaded). Saves **`~6.5–7.5 MB` raw** and eliminates startup XML parsing.
> 5. **Keep `jetbrains_sans_{regular,semibold,bold}.ttf` (`265 KB`)** (convert to `.woff2` ~150 KB only if served to WebView; keep `.ttf` for native renderer).
> 6. **Keep `silero_vad_v5_16k.bin` (`487 KB` raw / `456 KB` gz)** OR move it into the optional lazy AudioSync pack alongside `sherpa-onnx` (only needed when AudioSync/AutoSync audio fallback is active).
> 7. **Minify `player-ui/` (`355 KB` -> `~160 KB`)** if retaining WebView player UI (eliminated entirely if rendering controls natively on GPU).
> 8. **Keep `controller/audio/*.wav` (`18 KB`)** (or synthesize at runtime using the existing PCM fallback formulas in `DesktopControllerSound.kt` — 0 B on disk!).

---

### 1.3 Native Runtime Artifacts, Versions, Licenses & Binary Interfaces

#### Exact Measured Native Payload Sizes (`desktopMain/native/`)

| Artifact | Windows x64 | macOS arm64 | macOS x86_64 | Linux x64 | Origin / ABI / License |
| :--- | ---: | ---: | ---: | ---: | :--- |
| **`libmpv` + FFmpeg runtime** | **`109.98 MiB`** (`115,320,296 B`, 1 static DLL, LFS) | **`51.99 MiB`** (`54,517,696 B`, **69 `.dylib`**, LFS) | **`62.38 MiB`** (`65,407,504 B`, **71 `.dylib`**, LFS) | **0 MiB bundled** (system `libmpv2`/`mpv-libs`; Flatpak builds `libmpv 0.41.0` + `libplacebo v7.360.1` + `libass 0.17.5` + `uchardet 0.0.8`) | C ABI (`libmpv.so.2` / `libmpv-2.dll` / `libmpv.2.dylib`); **GPL-2.0+/GPL-3.0** (`--enable-gpl --enable-version3` required alongside Apache-2.0!) |
| **`nuvio_engine` (P2P)** | **`11.35 MiB`** (`11,903,488 B`, on disk) | **`15.98 MiB`** (`16,755,200 B`, **universal fat Mach-O `CAFEBABE`!**) | **`15.98 MiB`** (same fat binary!) | **`11.81 MiB`** (`12,386,864 B`, on disk) | C ABI (26 `nuvio_engine_*` exports); wraps **`libtorrent/2.0.12.0`** (BSD-3-Clause) + **`OpenSSL 3.5.7`** (Apache-2.0). Wrapper JAR `composeApp/libs/nuvio-engine-jvm-0.1.9.jar` (`112,032 B`, JNA). **Wrapper license unverified** (absent from `licenses/` & JAR `META-INF/`). |
| **`nuvio-usenet` (Go sidecar)** | Not materialized (SHA-256 pinned, `usenet-desktop-7aa1cabcf859a259`) | Not materialized (`macos-arm64` slice) | Not materialized (`macos-x64` slice) | Not materialized (`linux-x64` slice) | **Child process sidecar** (stdin JSON + loopback HTTP protocol v1, Bearer token). **GPL-3.0** (`native/usenet/licenses/Usenet-engine-GPL-3.0.txt`). *Separate release pin from Android `usenet-native-cbd2eff07c6471de`!* |
| **`sherpa-onnx` v1.13.8 (ASR)** | Not materialized (`win-x64` JAR, SHA-256 pinned) | Not materialized (**BOTH `osx-aarch64` AND `osx-x64` JARs bundled unconditionally!**) | Not materialized (**BOTH arches!**) | Not materialized (`linux-x64` JAR, SHA-256 pinned) | JVM JAR + JNI native ONNX Runtime (`com.k2fsa.sherpa.onnx`). Upstream license: **Apache-2.0** (verify in pinned release artifact; not vendored in repo). ASR Zipformer int8 model (`~74 MB`) already lazy-downloaded at runtime! |
| **`quickjs-kt` v1.0.15** | Not materialized (`jni/windows_x64/libquickjs.dll`) | Not materialized (`macos_aarch64/libquickjs.dylib`) | Not materialized (`macos_x64`) | Not materialized (`linux_x64/libquickjs.so`) | JNI inside Maven JAR (`io.github.dokar3:quickjs-kt:1.0.15`). Verify upstream license (QuickJS core = MIT). |
| **Native player bridge** | `player_bridge.dll` + `WebView2Loader.dll` + 8 MSVC DLLs (`vcruntime140*`, `msvcp140*`, `concrt140.dll`) + `upgrade.dll` (MSI) | `libplayer_bridge.dylib` (ObjC++17 + Swift compat + Apple frameworks) | Same | `libplayer_bridge.so` (linked against system GTK3, WebKitGTK 4.1, X11, XComposite, libmpv) | JNI (`NativePlayerBridge.kt`). Root repo license: **GPL-3.0**. |
| **JVM + Skiko + ProGuard-OFF JARs** | Temurin JDK 25 `jlink` (9 explicit modules + `java.desktop` etc.) + Skiko native + `materialIconsExtended` + Compose/Supabase/Ktor/OkHttp/Coil/Haze/Sentry/JNA | Same | Same | Same | **Fixed managed-runtime bloat eliminated completely in a native Rust/GPU NuvioAir rebuild.** |

#### Exact `macos/runtime/` Homebrew Over-Bundling Breakdown (Why macOS `libmpv` Is 52–62 MiB!)

Inspection of all 69 `arm64` `.dylib`s (`51.99 MiB`) and 71 `x86_64` `.dylib`s (`62.38 MiB`) shows wholesale Homebrew transitive closure dumping — **over 22 MiB is dead weight for playback**:

| Dead / Replaceable Group | Exact Dylibs Found in `macos/runtime/arm64/` | Exact arm64 Size | Why Unneeded / Replacement |
| :--- | :--- | ---: | :--- |
| **TLS stack (replace w/ OS)** | `libgnutls.30` (1.78M), `libunistring.5` (1.75M), `libp11-kit.0` (1.38M), `libgmp.10` (0.43M), `libnettle.8` (0.32M), `libhogweed.6` (0.30M), `libidn2.0` (0.25M), `libtasn1.6` (0.10M) | **`6.31 MiB`** | Use macOS native **SecureTransport (`Security.framework`)** / Windows **SChannel**. |
| **X11 on macOS!** | `libX11.6` (0.98M), `libxcb.1` (0.19M), `libxcb-xfixes` (0.08M), `libxcb-shape` (0.07M), `libxcb-shm` (0.07M), `libXdmcp` (0.05M), `libXau` (0.05M) | **`1.49 MiB`** | Dead X11 linkage on macOS (from Homebrew `mpv`/`ffmpeg`). |
| **JPEG XL / WebP / JPEG / Brotli-enc** | `libjxl.0.10` (1.53M; **2.53M x64**), `libbrotlienc.1` (0.63M), `libjpeg.8` (0.45M), `libwebp.7` (0.34M), `libjxl_cms` (0.11M), `libhwy.1` (0.09M), `libsnappy.1` (0.08M), `libwebpmux.3` (0.07M), `libsharpyuv.0` (0.07M), `libjxl_threads` (0.05M) | **`3.42 MiB`** | Image codecs / encoders unused for video playback (`libavcodec` has PNG/MJPEG built-in if ever needed). |
| **ZeroMQ + libsodium** | `libzmq.5` (0.62M), `libsodium.26` (0.39M) | **`1.01 MiB`** | Streaming IPC filter unused. |
| **Scripting runtimes** | `libluajit-5.1.2` (0.52M), `libmujs` (0.28M) | **`0.80 MiB`** | Bridges set `config="no"`, `osc="no"`, `load-scripts=no`. |
| **Misc unused libs** | `libglib-2.0.0` (1.14M) + `libpcre2-8.0` (0.54M) + `libintl.8` (0.16M) (only for fontconfig/harfbuzz GLib path), `libsamplerate.0` (1.48M), `libarchive.13` (0.65M), `libbluray.2` (0.33M), `librubberband.2` (0.33M — mpv built-in `scaletempo2` handles pitch!), `libavdevice.61` (0.17M), `libspeex.1` (0.12M), `libvidstab.1.2` (0.11M), `libpostproc.58` (0.08M), `libzimg.2` (0.38M, optional) | **`5.49 MiB`** | Disable unused filters/devices/archivers/bluray/GLib (use CoreText / DirectWrite for `libass`). |
| **Shader/Vulkan compiler** | `libshaderc_shared.1` (**6.62M arm64 / 6.92M x64**), `libvulkan.1` (0.54M) | **`7.16 MiB`** | Needed **only** if using `vo=gpu-next` (`libplacebo`) with runtime GLSL->SPIR-V compilation (see §1.4 trade-off). |
| **x64 GCC C++ stdlib** | `libstdc++.6` (**3.90M**), `libgcc_s.1.1` (x86_64 only) | **`>4.0 MiB` (x64)** | Artifact of mixing GCC-built deps on x86_64; build everything with Apple `clang++`/`libc++`. |

*Note on `nuvio-usenet` binary pins:* `composeApp/build.gradle.kts:979-985` pins desktop release `usenet-desktop-7aa1cabcf859a259` (SHA-256 verified), distinct from Android's `native/usenet/prebuilt/manifest.json` (`usenet-native-cbd2eff07c6471de`, Go 1.27.2, NDK 29.0.14206865).

*Note on `composeApp/build.gradle.kts:1143-1152` macOS dual-arch bug:* On a macOS host, Gradle unconditionally adds **both** `sherpa-onnx-native-lib-osx-aarch64-1.13.8.jar` AND `sherpa-onnx-native-lib-osx-x64-1.13.8.jar` instead of gating on `macosPlayerBridgeArch`! Every DMG wastes an entire second ONNX Runtime architecture.

---

### 1.4 Custom Playback-Only `libmpv` + FFmpeg Build Blueprint (Per OS)

**Goal:** Cut Windows `libmpv-2.dll` from **`109.98 MiB` -> `~20–30 MiB`** uncompressed (**~7–12 MiB** compressed in MSI/NSIS) and macOS `libmpv` runtime from **`51.99 / 62.38 MiB` -> `~14–22 MiB`** per arch, while keeping **100% parity** for codecs, HW decode, HDR10/HLG/Dolby Vision, ASS/SSA (`libass`), ClearKey CENC, `ao=pcm` AudioSync spot decoding, and Windows RTX VSR / True HDR.

#### A. Shared FFmpeg `./configure` Flags (Playback-Only, GPLv3)

```sh
./configure \
  --enable-gpl --enable-version3 --enable-shared --disable-static \
  --disable-programs --disable-doc --disable-debug --enable-stripping \
  --disable-everything --disable-avdevice --disable-postproc --disable-encoders \
  --disable-muxers --disable-bsfs --disable-indevs --disable-outdevs \
  \
  # Hardware decode (per-OS additions below) + SW codecs (100% streaming parity)
  --enable-decoder=h264,hevc,vp8,vp9,av1,mpeg1video,mpeg2video,mpeg4,vc1,wmv3,msmpeg4v3,mjpeg,png,webp \
  --enable-decoder=aac,aac_latm,ac3,eac3,truehd,mlp,dca,opus,vorbis,flac,alac,mp3,mp2,wmav2,wmapro \
  --enable-decoder=pcm_s16le,pcm_s16be,pcm_s24le,pcm_s24be,pcm_s32le,pcm_f32le,pcm_f32be,pcm_u8,pcm_alaw,pcm_mulaw \
  --enable-decoder=srt,subrip,ass,ssa,webvtt,mov_text,dvdsub,hdmv_pgs_subtitle,dvbsub,microdvd,subviewer,subviewer1,text,realtext,stl,mpl2,jacosub,vplayer,sami \
  --enable-parser=h264,hevc,vp8,vp9,av1,mpegvideo,mpeg4video,vc1,aac,aac_latm,ac3,dca,opus,vorbis,flac,mpegaudio \
  \
  # Demuxers (incl. DASH, HLS, MKV, MP4/MOV, TS, ClearKey CENC)
  --enable-demuxer=matroska,mov,mpegts,mpegps,hls,dash,flv,avi,ogg,wav,flac,aac,ac3,eac3,dts,mp3,asf,concat \
  --enable-demuxer=srt,ass,webvtt,sup,microdvd,subviewer,subviewer1,realtext,stl,mpl2,jacosub,vplayer,sami,vobsub,image2 \
  \
  # Minimal bitstream filters needed for remux/HW/AV1/DV/ClearKey
  --enable-bsf=h264_mp4toannexb,hevc_mp4toannexb,extract_extradata,av1_frame_split,av1_metadata,vp9_superframe,aac_adtstoasc,dovi_rpu,dca_core \
  \
  # Protocols (ClearKey uses built-in libavutil AES-CTR + crypto protocol; NO OpenSSL/GnuTLS!)
  --enable-protocol=file,http,https,httpproxy,tcp,udp,crypto,data,pipe,subfile,tls \
  \
  # Minimal filters (video crop/scale/format/hw + audio resample/volume/norm/tempo)
  --enable-filter=format,aformat,scale,crop,pad,null,anull,volume,aresample,pan,atempo,dynaudnorm,loudnorm,hwupload,hwdownload,hwmap \
  \
  # External codec libs ONLY where essential (AV1 SW decode; libxml2 ONLY for DASH MPD)
  --enable-libdav1d \
  --enable-libxml2 \
  --enable-zlib --enable-bzlib --enable-iconv
```

> **ClearKey CENC parity check:** `demuxer-lavf-o` passes `cenc_decryption_keys=%n%...,decryption_keys=%n%...,seg_format_options=%n%...` (`ClearKeyLavfOptions.kt:14-26`). Keeping `--enable-demuxer=mov,dash,hls` + `--enable-protocol=crypto` + `--enable-libxml2` preserves full ClearKey + MPD parsing without OpenSSL/GnuTLS (FFmpeg's CENC decryption uses built-in `libavutil/aes_ctr.c`). **Validate** against a CENC multi-key test fixture and single-key fallback in CI.

#### B. Per-OS FFmpeg + mpv Flags & Size Projection

| OS | FFmpeg Extra Flags | mpv `meson` Flags | Critical Trade-offs & Size Target |
| :--- | :--- | :--- | :--- |
| **Windows x64** | `--enable-schannel --enable-d3d11va --enable-dxva2 --enable-nvdec --enable-cuvid --enable-ffnvcodec --enable-filter=d3d11vpp` *(or skip `nvdec`/`cuvid` if relying on `d3d11va`)* | `-Dlibmpv=true -Dcplayer=false -Dbuild-date=false -Dmanpage-build=disabled -Dlua=disabled -Djavascript=disabled -Dlibbluray=disabled -Ddvdnav=disabled -Dlibarchive=disabled -Dzimg=disabled -Drubberband=disabled -Duchardet=disabled -Dsixel=disabled -Dgl=enabled -Dd3d11=enabled -Ddirect3d=enabled -Dwasapi=enabled -Dlibass=enabled -Dlibplacebo=enabled` *(choose `shaderc` or `glslang` — see note below)* | **`d3d11vpp` RTX VSR + True HDR:** `windows/player_bridge.cpp:2144-2150` uses **`d3d11vpp=scale=2:scaling-mode=nvidia:format=x2bgr10:nvidia-true-hdr,format=x2bgr10:transfer=pq:primaries=bt.2020`** — requires FFmpeg `d3d11vpp` + mpv `d3d11` (`gpu-next` requires `libplacebo` + shader compiler `shaderc`/`glslang` to compile GLSL→HLSL). **Size note:** Static `libmpv-2.dll` w/ `libplacebo` + `shaderc` + `libdav1d` + `libass` + `harfbuzz`/`freetype`/`fribidi` + stripped FFmpeg = **`~24–32 MiB`** raw (`~9–12 MiB` compressed); using `vo=gpu` D3D11 (no `libplacebo`/`shaderc`) drops further to **`~18–22 MiB`**, **but** loses `gpu-next` tone-mapping parity! Test `vo=gpu-next` + `glslang` (smaller than `shaderc` ~6.9 MiB) vs `shaderc` before cutting. |
| **macOS (`arm64` & `x86_64`)** | `--enable-securetransport --enable-videotoolbox --enable-audiotoolbox --cc=clang --extra-cflags='-mmacosx-version-min=12.0'` | `-Dlibmpv=true -Dcplayer=false -Dlua=disabled -Djavascript=disabled -Dx11=disabled -Dlibbluray=disabled -Dlibarchive=disabled -Drubberband=disabled -Dzimg=disabled -Duchardet=disabled -Dgl=enabled -Dcocoa=enabled -Dcoreaudio=enabled -Davfoundation=enabled -Dvideotoolbox-gl=enabled -Dvideotoolbox-pl=enabled -Dlibplacebo=enabled` *(+ CoreText font provider for `libass` — drops `glib`/`fontconfig`/`pcre2`)* | Eliminates `6.31 MiB` GnuTLS stack, `1.49 MiB` X11, `3.42 MiB` JXL/WebP/JPEG/Brotli, `1.01 MiB` ZMQ/sodium, `4+ MiB` GCC `libstdc++` (x64). **Target:** **`~14–22 MiB`** per arch raw (`~5–9 MiB` compressed in DMG). Use `vo=gpu-next` + Metal/MoltenVK (or `libplacebo` Vulkan/Metal) to kill deprecated `CAOpenGLLayer`. Keep `avfoundation` AO + `ao-volume` split! |
| **Linux x64** | DEB/RPM/AppImage: **use system `libmpv2` / `mpv-libs` (`0 MiB` bundled)**. Flatpak: apply same trimmed FFmpeg flags + `--enable-gnutls` (or system OpenSSL) + `--enable-vaapi --enable-vdpau --enable-nvdec` | Same as [nuvio-flatpak.yml](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/scripts/linux/nuvio-flatpak.yml) (`wayland`, `x11`, `vulkan`, `gl`, `egl`, `vaapi`, `cuda-hwaccel`, `vdpau`) + add `-Dlua=disabled -Djavascript=disabled -Dlibbluray=disabled -Dlibarchive=disabled -Drubberband=disabled` | **0 MiB** in DEB/RPM/AppImage; trimmed Flatpak runtime layer smaller and faster to build. |

> **Verification gate for every custom build:** Run automated media matrix test covering H.264 8-bit, HEVC 10-bit HDR10 + HLG + DV Profile 5/8, AV1 10-bit (SW `dav1d` + HW), E-AC-3 Atmos / TrueHD / DTS-HD / Opus downmix, ASS/SSA styled karaoke + PGS bitmap subs, ClearKey CENC single- & multi-key MP4/DASH, HTTPS TLS 1.3 + HTTP `403`/`428` header override, `ao=pcm` 16 kHz mono spot extraction, and (Windows) `d3d11vpp` RTX VSR + True HDR.

---

### 1.5 Lazy-Download & Single-Arch Splitting Strategy

| Component | Default Core Bundle? | Rationale & Action |
| :--- | :--- | :--- |
| **`sherpa-onnx` v1.13.8 + `silero_vad_v5_16k.bin` + 74 MB Zipformer model** | **NO — Lazy-download add-on pack** | `AudioSyncSettings.fallbackEnabled` defaults to **`false`**. AutoSync V2 (container index + DP retimer) needs zero ML runtime. Make the entire ASR runtime + ONNX Runtime + 74 MB model a SHA-256-verified on-demand download (`<dataDir>/addons/audiosync/`). Keep `silero_vad_v5_16k.bin` (`456 KB` gz) either bundled for instant VAD-only fallback or inside the pack. Also **immediately fix `build.gradle.kts:1143-1152`** to stop bundling both `osx-aarch64` and `osx-x64` JARs in one DMG! |
| **`nuvio_engine` (P2P)** | **Optional pack** *(or bundled if < 6–8 MB compressed)* | `p2pEnabled` in user settings defaults to **`false`** behind `P2pConsentDialog`. Bundling costs `~4–5 MiB` compressed (x64/arm64 single-arch); lazy-downloading saves `11.35–11.81 MiB` installed disk until user accepts P2P consent. **Split macOS fat `libnuvio_engine.dylib`** (`15.98 MiB` -> `~8 MiB` per arch via `lipo -thin arm64` / `x86_64`). |
| **`nuvio-usenet` (Go sidecar)** | **Optional pack** *(recommended)* | `usenetEnabled` user setting defaults to **`false`** (`firstUseAccepted = false`). Lazy-downloading on first Usenet enable saves the entire Go binary from every non-Usenet install (and cleanly separates GPL-3.0 sidecar packaging). Verify SHA-256 before exec. |
| **Non-English locales (30 packs)** | **Bundle compressed OR lazy-download** | All 30 non-English locales gzip to only `~1.7 MB` (probably `~1.0 MB` Brotli/Zstd) — cheap enough to bundle in a compact binary table once `values-iw`/`values-in` are removed. Lazy-download only if chasing sub-15 MB ultra-minimal installer. |

---

## 2. P2P & Usenet Strategy (Reuse vs Pure Rust Rewrite)

### 2.1 P2P / Torrent Engine: Reuse `nuvio_engine` C ABI vs `librqbit` (Rust)

**Fact check:** All three desktop binaries wrap **`libtorrent/2.0.12.0` + `OpenSSL 3.5.7`** behind 26 versioned C ABI symbols (`nuvio_engine_api_version`, `nuvio_engine_config_init_sized`, `nuvio_engine_create`, `nuvio_engine_destroy`, `nuvio_engine_add_torrent`, `nuvio_engine_remove_torrent`, `nuvio_engine_get_file_count`, `nuvio_engine_get_file`, `nuvio_engine_prepare_stream`, `nuvio_engine_stop_stream`, `nuvio_engine_poll_event`, `nuvio_engine_get_stats`, `nuvio_engine_get_stream_stats`, `nuvio_engine_reclaim_disk_cache`, `nuvio_engine_status_message`, `nuvio_engine_version_string`, `nuvio_engine_protocol_backend_version`, etc. — note `nuvio-engine-jvm-0.1.9.jar` also shows `preloadStream` / `addMagnet`).

| Dimension | Option A: Reuse `nuvio_engine` C ABI directly (thin Rust FFI, split macOS fat dylib) | Option B: Pure Rust rewrite via `librqbit` |
| :--- | :--- | :--- |
| **Binary size (raw / compressed)** | `11.35 MiB` Win, `~8 MiB` Mac/arch (after `lipo`), `11.81 MiB` Linux (~4–5 MiB gz) | **~4–6 MiB** raw (~1.8–2.5 MiB gz), single toolchain, no OpenSSL |
| **BTv1 (`40-hex`) + BTv2 (`64-hex`/`btmh:1220...`)** | **100% parity** (`libtorrent 2.0.12` native hybrid v1/v2!) | **Risk:** Verify exact BTv2 (`btmh`) + hybrid torrent support in target `librqbit` release before committing |
| **20 default trackers + DHT / PEX / LSD / uTP / MSE-PE** | **100% parity** battle-tested across millions of swarms | Tracker/DHT/uTP mostly present; **MSE/PE obfuscation** & edge-case ISP throttling parity lags `libtorrent` |
| **Memory vs Disk cache modes** | **100% parity:** `Memory` (`(totalRam/8).clamp(128 MiB, 2 GiB)`) vs `Disk` (`GB_2`/`GB_5`/`GB_10`/`NONE`), `reclaimDiskCache(0)` | Custom implementation required for bounded ring/LRU RAM storage & `reclaimDiskCache` semantics |
| **Streaming HTTP seek & piece prioritization** | **100% parity:** `prepareStream` + `preloadStream` + `SOFT`/`BALANCED`/`FAST` + `NuvioUploadMode` (`Unlimited`/`Disabled`) + `DOWNLOAD` mode | Good sequential reader, but fast random seek inside huge 4K remuxes needs careful benchmarking + readahead tuning |
| **Base32 `infoHash` bug fix** | Fix in host layer (convert 32-char base32 -> 40-hex before `buildP2pMagnetUri`) | Same |
| **License & build risk** | **Item to verify:** `nuvio_engine` wrapper source/license not vendored in ref repo; `libtorrent` (BSD-3) + `OpenSSL 3.5.7` (Apache-2.0) compatible with GPL-3.0 | Clean Apache-2.0 / MIT Rust deps (verify `librqbit` license) |

**Recommendation:** **Option A (reuse `nuvio_engine` C ABI, split macOS fat dylib, optionally lazy-downloaded on P2P consent)** for v1. Eliminates JVM/JNA completely (direct C FFI), keeps 100% `libtorrent 2.0.12` swarm/BTv2/Memory-mode/seek parity on day one, and saves weeks of swarm-debugging. Run a timeboxed **Phase 2 spike on `librqbit`** *only* if `nuvio_engine`'s wrapper license is closed/incompatible or if an all-Rust zero-C++ build is strictly required.

---

### 2.2 Usenet / NZB Engine: Reuse `nuvio-usenet` Go Sidecar vs Pure Rust NNTP/yEnc Rewrite

**Fact check:** `nuvio-usenet` (`usenet-desktop-7aa1cabcf859a259`, **GPL-3.0**) runs as an **isolated child process** communicating over stdin JSON bootstrap (open pipe = lifetime tether!) + loopback `http://127.0.0.1:<port>` Bearer-token HTTP protocol v1 (`POST /sessions`, `DELETE /sessions/<id>`, `GET /sessions/<id>/diagnostics`, `/stream/<id>/<path>`, `/subtitle/<id>/<subId>/<name>`). Newznab client, anti-XXE XML parser (`UsenetXml.kt`), RE2J ranker, fallback controller, and unplayable/stats stores already live outside the Go binary.

| Feature / Protocol Requirement | Option A: Reuse `nuvio-usenet` sidecar (optional lazy download) | Option B: Pure Rust NNTP / yEnc rewrite |
| :--- | :--- | :--- |
| **Pipelined NNTP pool** | `nntppool` v4.23.0 (vendored fixes: commit buffered replies before write, suppress abandoned callbacks, join reader before slab reuse); up to 64 providers, 4,096 conns, priority 1–5 fill pools | High engineering effort to match pipelined slab-reuse concurrency & TLS/fill-server edge cases without stalling 4K streams |
| **SIMD yEnc decoding** | `animetosho/rapidyenc` native SIMD kernels (AVX2/SSE2/NEON) + Go CRC32 | Very doable in Rust (`yenc` / SIMD intrinsics), moderate effort |
| **RAR4 / RAR5 stored-data extent mapping + AES header/file decrypt** | **100% parity** (`rardecode` v2.2.4, zero decompression, multi-volume naming, encrypted headers) | **VERY HIGH RISK.** RAR5 header parsing, split-volume extent stitching, and RAR4/RAR5 AES key derivation are subtle and bug-prone |
| **7z directory parsing (LZMA/AES headers) + lazy AES decrypt** | **100% parity** (`javi11/sevenzip` + brotli/lz4/xz/klauspost) | **VERY HIGH RISK.** Most Rust 7z crates target full extraction, not lazy HTTP range-mapped extent streaming + AES decryption |
| **BDMV/STREAM/... hierarchy & `/subtitle/...` serving** | **100% parity** | Must re-implement virtual filesystem mapping & subtitle sidecar extraction |
| **Bounded ECMAScript `fileMustInclude`** | `dlclark/regexp2` v2.7.2 (bounded backtracking time/stack) | Rust `regex` lacks lookaround/backreferences used by some addon `fileMustInclude` patterns (RE2/linear-only) — parity break unless adding bounded backtracking engine |
| **`fastMkvStartup`, `holeFilling`, `X-Usenet-Failure` (8 codes), `X-Usenet-Providers` stats** | **100% parity** | Full re-implementation + real NNTP benchmark suite required |
| **ClearKey / Newznab** | **Note:** ClearKey is *player/FFmpeg* side (`demuxer-lavf-o`), **Newznab** is *app host* side (`NewznabClient.kt`) — neither lives in `nuvio-usenet`! | Same (rewrite Newznab + anti-XXE XML in Rust either way; small, clean task!) |
| **Process / security isolation** | **Strong:** crashes/OOM in archive parsing cannot crash main UI process; `stderr` drained; stdin EOF reaps child cleanly | In-process safety via Rust memory safety, fewer process boundaries |

**Recommendation:** **Option A (reuse `nuvio-usenet` sidecar verbatim, lazy-downloaded on first Usenet opt-in)** + rewrite the tiny **Newznab client + anti-XXE XML parser + RE2 ranking engine** natively in the NuvioAir host. Rewriting RAR4/RAR5/7z lazy AES streaming + pipelined NNTP + `regexp2` is multi-month high-risk work with poor ROI when the Go sidecar already has a clean versioned loopback protocol v1, GPL-3.0 license clarity, and SHA-256-pinned prebuilts. *(Minor security improvement in NuvioAir: bind strictly to `127.0.0.1:0` with ephemeral CSPRNG 256-bit token — check `X-Usenet-Failure` / keep stderr redacted.)*

---

## 3. Complete Reference Bug & Gap Triage Table

Every bug, security flaw, parity gap, and behavioral drift uncovered across Audits 1–6 and direct binary inspection.

### 3.1 P0 — Security, Data Integrity & Destructive Bugs (Fix Mandatory in NuvioAir)

| ID | Area | Reference Location | Defect / Risk | Required NuvioAir Fix |
| :--- | :--- | :--- | :--- | :--- |
| **P0-01** | Storage / Secrets | [DesktopStorage.kt](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/core/storage/DesktopStorage.kt), A5 §2.2, A6 §1.1 | **Plaintext `.properties` credential storage:** Debrid API keys, TMDB/MDBList/IntroDB/AnimeSkip keys, Trakt/Simkl/MDBList OAuth tokens (+ PKCE verifier), NNTP provider passwords (`nuvio_usenet_sources`), and Jellyfin/Emby/Plex/Silo tokens (`server_credentials`) stored unencrypted on disk (contradicting comment in `UsenetRepository.kt:21`). | Store all secrets/tokens in OS-native credential vault: **Windows DPAPI / Credential Manager**, **macOS Keychain**, **Linux Secret Service (`libsecret`)** with encrypted-file fallback only if headless keyring absent. |
| **P0-02** | Auth Session | [SupabaseProvider.kt](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/core/network/SupabaseProvider.kt), A5 §1.5 | **Unencrypted Supabase session in `java.util.prefs`:** Default `SettingsSessionManager` writes refresh/access tokens in plaintext to Windows Registry (`HKCU\Software\JavaSoft\Prefs`), macOS `~/Library/Preferences`, or Linux `~/.java/.userPrefs`. Also orphaned by `DesktopStorage.wipe()`. | Persist Supabase session tokens exclusively in the OS keychain; guarantee `wipe()` explicitly deletes both keychain entries and `cacheDir`. |
| **P0-03** | Auto-Updater | [AppUpdaterPlatform.desktop.kt](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/updater/AppUpdaterPlatform.desktop.kt), A6 §4.2 | **Zero checksum or signature verification:** Client downloads installers from GitHub Releases and executes them (`msiexec`/`open`/`cp -f`) without fetching/verifying `SHA256SUMS.txt` or checking Authenticode/codesign/GPG/Ed25519 signature (only checks `Content-Length` if present). | Require **detached Ed25519/minisign signature** (or TUF-style signed manifest) **AND** SHA-256 verification before launching installer; reject unsigned/mismatched artifacts. |
| **P0-04** | QuickJS / HTTP | [AddonPlatform.desktop.kt:134-143](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/features/addons/AddonPlatform.desktop.kt#L134-L143), A4 §2.4 | **`httpRequestRaw` binary corruption:** Constructs `RawHttpResponse` without `bodyBytes`; defaults to `body.encodeToByteArray()` after UTF-8/charset decoding and 1 MiB string truncation (`"\n...[truncated]"`), corrupting `fetch().arrayBuffer()` for binary plugin responses. | Preserve raw unmodified `Vec<u8>`/`ByteArray` before text decoding (enforce bounded byte cap without corrupting bytes with ASCII marker). |
| **P0-05** | QuickJS Sandbox | [PluginRuntime.desktop.kt:9](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/features/plugins/runtime/PluginRuntime.desktop.kt#L9), `FetchBridge.kt`, A4 §2.3-2.4 | **Unbounded, unsandboxed JS runtime:** `configurePluginRuntime()` is a no-op (no heap cap, stack limit, or CPU interrupt handler — infinite loop hangs serialized single-thread `pluginDispatcher`); `FetchBridge` has **no SSRF/private-network allowlist** (arbitrary LAN/loopback fetches); `globalThis.TMDB_API_KEY` exposes user's personal TMDB key to every untrusted scraper! | Set strict QuickJS `memoryLimit` (e.g. 64 MiB), `maxStackSize`, and periodic interrupt handler (hard wall/CPU cap); block private/loopback/link-local IPs in `FetchBridge` (unless explicit opt-in); gate personal `TMDB_API_KEY` behind per-plugin permission or return blank/proxy token. |
| **P0-06** | Plugin UI / Sync | [PluginSettingsDialog.kt:79](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/fullCommonMain/kotlin/com/nuvio/app/features/plugins/PluginSettingsDialog.kt#L79), `PluginRepository.kt:536`, A4 §2.2/2.4 | **Unmasked password field + unsafe plugin sync push:** `isPassword` boolean is parsed and ignored (secrets displayed in plaintext). `pushToServer` lacks anonymous-auth check, 500ms debounce, and `p_origin_client_id`. | Mask `isPassword` inputs; add anonymous guard, 500ms debounce, and `p_origin_client_id` (if server RPC accepts it — check PGRST202 fallback!). |
| **P0-07** | Installer Safety | [prepare-msi.ps1](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/native/windows/installer/prepare-msi.ps1), `upgrade.cpp`, A6 §4.4 | **Legacy Windows `WixRemoveFoldersEx` recursive-delete hazard:** Older MSIs (`1.1.1`..`1.1.44`) wrote `RM_RF48431AECBD69377EA800D62616352F20` that could wipe shared install dirs and follow junctions during upgrade. | Keep `RejectSharedFolder` + `UpgradeGuard` cleanup if reusing `UpgradeCode`, OR use a fresh NuvioAir `UpgradeCode` and never emit `WixRemoveFoldersEx`. |
| **P0-08** | Release Signing | [desktop-release.yml](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/.github/workflows/desktop-release.yml), A6 §6.2 | **Unsigned installers:** `MACOS_NOTARIZATION_ENABLED: 'false'` and Windows MSI is unsigned (triggers SmartScreen / Gatekeeper blocks & allows tampering). | Enable Authenticode + Apple Developer ID codesign & notarization in CI release pipeline (plus signed updater manifests). |
| **P0-09** | Concurrency / Memory | [TmdbMetadataService.kt](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/features/tmdb/TmdbMetadataService.kt), A3 §8.4 | **Data races & unbounded memory leaks:** 7 of 9 TMDB caches (`moreLikeThis`, `collection`, `trailer`, `person`, `entityBrowse`, `entityHeader`, `entityRail`) are unsynchronized `mutableMapOf` with **zero TTL or eviction**; `imdbToTmdbCache` / `tmdbToImdbCache` are unbounded. | Replace all caches with thread-safe bounded LRU + explicit TTL (e.g., 6–24h metadata, 7d ID maps). |
| **P0-10** | Player IPC Bug | `player-ui/controls.js:2463-2481, 3924-3936`, A2 §10.1 | **Silent hook overwrite:** `window.nuvioNativeViewportChanged` and `window.nuvioNativeResizeEnded` are redefined at line 3924, overwriting the timer/skip-prompt-placement/modal-re-render logic from line 2463. | Keep single canonical definition (or eliminate WebView player UI in GPU-native rebuild). |
| **P0-11** | Watch Party Security | [PlayerScreenRuntimeParty.kt:190](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/features/player/PlayerScreenRuntimeParty.kt#L190), A2 §8.4 | **Auth-token leak guard (preserve as P0):** Never share `stream.serverTarget != null` carrying auth headers or loopback URLs (`localhost`/`127.*`/`0.0.0.0`/`[::1]`). Also never log `clearKeys` (`demuxer-lavf-o`) or NNTP/Usenet `stderr`. | Enforce identically in NuvioAir; add automated unit test verifying header stripping & loopback rejection. |
| **P0-12** | Licensing / Compliance | `composeApp/libs/nuvio-engine-jvm-0.1.9.jar`, `desktopMain/resources/licenses/`, A6 §7 | **Missing license notices:** `nuvio_engine` embeds `libtorrent/2.0.12.0` (BSD-3) + `OpenSSL 3.5.7` (Apache-2.0) with no shipped notice/wrapper license; `sherpa-onnx` & `quickjs-kt` notices also absent; root GPL-3.0 + Apache-2.0 requires GPLv3 FFmpeg/`libmpv` build flags. | Bundle full third-party license notices for every native artifact (`libmpv`, FFmpeg, `libtorrent`, `OpenSSL`, `nuvio-usenet`, `sherpa-onnx`, `quickjs`) and verify `nuvio_engine` wrapper redistribution rights before release. |
| **P0-13** | XML Security | `UsenetXml.kt`, A4 §6.4 | **Anti-XXE invariant:** Newznab parses untrusted third-party indexer XML. | Reject `<!DOCTYPE` and `<!ENTITY` strictly (preserve `UsenetXml.kt` protection) + keep `MAX_XML_BYTES = 4 MiB` cap. |
| **P0-14** | Plugin Key Sync | `ProviderCredentialSync.kt`, `ProfileSettingsCredentialPolicy.kt`, A5 §4.2 | **Empty remote credential wipes local key:** On `sync_pull_provider_credentials`, an empty/missing remote value overwrites & clears local key. (Also `ProfileSettingsCredentialPolicy` strips `tmdb_api_key` in both directions.) | Guard against accidental wipe on partial/empty pull; surface explicit user clear vs remote-absent semantics while keeping wire format identical. |

---

### 3.2 P1 — Desktop Parity, Platform & Functional Fixes

| ID | Area | Reference Location | Parity Gap / Bug | NuvioAir Fix |
| :--- | :--- | :--- | :--- | :--- |
| **P1-01** | i18n / RTL | `App.kt`, `Theme.kt`, [AppearanceSettingsPage.kt:129](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/features/settings/AppearanceSettingsPage.kt#L129), A1 §5.3 | **No root desktop `LocalLayoutDirection`:** Selecting `ar`/`he`/`ur` calls `Locale.setDefault(...)` only — UI does not flip RTL live, and RTL restart prompt only triggers on `isIos == true`. | Bind root layout direction reactively from `AppLanguage.isRightToLeft()` (keeping player timeline/controls/gestures explicitly LTR as in ref). |
| **P1-02** | Icons / Tray | `desktopMain/resources/icons/`, [Main.kt:202-204,328-330](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/Main.kt#L202-L204), A1 §5.1 | **Missing Gold `.png`/`.icns` + ALL 6 colorway `.icns` corrupt:** Selecting Gold breaks Windows `closeToTray` (forcibly sets `false`!) and silently skips macOS swap. All 6 `app-icon-*-transparent.icns` write little-endian lengths into big-endian ICNS headers! | Generate valid multi-size big-endian `.icns`, `.ico`, and `.png` for all 7 colorways from single vector master; fix tray fallback. |
| **P1-03** | Details / Dates | [PersonDetailScreen.kt:1272-1275](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/features/details/PersonDetailScreen.kt#L1272-L1275), A3 §4.6 | **Hardcoded date `2026-04-03`:** `calculateAge()` uses hardcoded `"2026-04-03"` when `deathday == null`. | Use live local date (`CurrentDateProvider.todayIsoDate()`). |
| **P1-04** | Windows Deep Links / IPC | `composeApp/build.gradle.kts:1562-1575`, A1 §2.6-2.7 | **Missing Windows `nuvio://`/`stremio://` protocol registration + zero single-instance lock across ALL OSes:** Launching a deep link opens a second app window; Windows MSI registers no URL protocol handlers. | Register `HKCR`/`HKCU\Software\Classes\{nuvio,stremio}` in installer; add OS single-instance lock + local IPC (named pipe / Unix socket) forwarding URI args to existing window. |
| **P1-05** | Windows Media Controls | A6 §3.1 | **Zero Windows SMTC / hardware media keys:** No `SystemMediaTransportControls` anywhere in ref repo. | Implement WinRT `SystemMediaTransportControls` (play/pause/stop/seek ±10s + title/artist/artwork). |
| **P1-06** | Linux MPRIS2 | [LinuxMprisPlayer.kt](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/features/player/LinuxMprisPlayer.kt), A6 §3.2 | **Stubbed MPRIS2 methods/props:** `Position=0L`, `Volume=1.0`, `Rate=1.0`, `CanSeek=false`, `CanRaise=false`, `CanQuit=false`, `seek`/`setPosition`/`next`/`previous`/`raise`/`quit`/`openUri` are all no-ops. | Wire live position, volume, speed, seek, next/prev (±10s), raise, and quit via MPRIS2. |
| **P1-07** | Media Servers | [PlexClient.kt:37](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/features/servers/plex/PlexClient.kt#L37), `SiloClient.kt:40-47`, `ServerPlayback.kt:150-153`, A4 §7.1 | **`"Android"` UA + `ExoPlayer` `directPlayAll=false` bug:** Desktop identifies itself as `"Android"` to Plex/Silo, and `directPlayAll = isIos \|\| androidPlaybackEngine == Libmpv` evaluates **`false`** (default is `ExoPlayer`!), needlessly forcing transcodes instead of direct-playing on `libmpv`! | Report actual OS platform (`"Windows"` / `"macOS"` / `"Linux"`) and set `directPlayAll = true` on desktop `libmpv`. |
| **P1-08** | Downloads | [DownloadsPlatformDownloader.desktop.kt](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/kotlin/com/nuvio/app/features/downloads/DownloadsPlatformDownloader.desktop.kt), A4 §8.3 | **Offline subtitles never downloaded + orphan `.subtitles/` leak:** `DownloadSubtitles.prepare()` is **never called** on desktop completion, and `removeFile()` never removes `<video>.subtitles/`. | Invoke `DownloadSubtitles.prepare()` on completion and delete `.subtitles/` on delete/cancel/replace. |
| **P1-09** | Episode Ratings | [ImdbEpisodeRatingsRepository.kt](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/commonMain/kotlin/com/nuvio/app/features/details/ImdbEpisodeRatingsRepository.kt), `SeriesGraphApi.kt`, A3 §4.4 | **SeriesGraph requires `tmdbId != null`:** Returns empty ratings when only `imdbId` is available and TMDB lookup fails or TMDB is disabled. | Add `imdbId` -> `tmdbId` resolution fallback (or query SeriesGraph `imdbId` endpoint if supported) so episode ratings work without TMDB toggle. |
| **P1-10** | macOS Video Renderer | [player_bridge.mm:73,502,1010](https://github.com/NuvioMedia/NuvioDesktop/blob/0.1.45-beta/composeApp/src/desktopMain/native/macos/player_bridge.mm#L73), A2 §1, §10.3 | **Deprecated OpenGL masquerading as Metal:** `PlayerMetalView` uses `NuvioPlayerOpenGLLayer : CAOpenGLLayer` + `kCGLOGLPVersion_3_2_Core` + `MPV_RENDER_API_TYPE_OPENGL`. | Render via **`vo=gpu-next` + Metal/MoltenVK (`libplacebo`)** directly into a `CAMetalLayer` texture (true Metal HDR/EDR, zero deprecation, no airspace!). |
| **P1-11** | Linux Bridge Parity | `linux/player_bridge.cpp`, A2 §10.4 | **7 parity gaps vs Win/Mac:** `seekTo` uses keyframe `"absolute"` instead of `"absolute+exact"`; `clearExternalSubtitles` removes only current track; `adjustVolume` expects `0..1` vs `0..100`; omits `config=no`, `demuxer-max-bytes=150MiB`, `stream-lavf-o`, `dither-depth=auto`, `tone-mapping=bt.2390`, `target-colorspace-hint-strict=no`; `setSpeed` unclamped; raw codec names. | Unify a single cross-platform Rust `libmpv` controller so Win/Mac/Linux share identical options, seeking, subtitle clearing, clamping, and codec names. |
| **P1-12** | `stream-lavf-o` Typo | `windows/player_bridge.cpp:1892`, `macos/player_bridge.mm:1800` | **`%23%408` mangled HTTP 408:** Literal `reconnect_on_http_error=%23%408,429,500,502,503,504` breaks reconnect on HTTP 408 Request Timeout. | Fix to `reconnect_on_http_error=408,429,500,502,503,504`. |
| **P1-13** | Player Error Event | `NativePlayerController.kt:139`, A2 §10.6 | **`mpvEndFileAudioError` unhandled inline:** Bridges emit `mpvEndFileAudioError`, controller only checks `mpvEndFileError` for inline error UI. | Handle both `mpvEndFileError` and `mpvEndFileAudioError` consistently. |
| **P1-14** | Player Controls Gap | `NativePlayerController.kt`, `player-ui/`, A2 §2.4 | **Missing desktop controls present in `commonMain` or expected:** `audio-delay`, `audio-amplification` (dB), `centerMix`, `nightMode` (`dynaudnorm`), dual subs (`secondary-sid`), screenshots, frame-step, deinterlace, arbitrary zoom/pan, loudness norm, storyboard/BIF scrubbing, `stats` overlay (dropped frames/graphs). | Wire `audio-delay`, `af=volume`/`dynaudnorm`, `deinterlace`, `screenshot`, `frame-step`, `secondary-sid`, and stats overlay cleanly onto unified `libmpv` wrapper (keep optional UI tidy). |
| **P1-15** | Platform Parity | A2 §1, A1 §2.2, §2.5 | **Linux PiP unsupported; macOS/Linux system tray unsupported; no main-window `minimumSize`.** | Support PiP on all 3 OSes (or Wayland-safe floating window), system tray on Win/Mac/Linux, and sane `minimumSize` (e.g. `800×520`). |
| **P1-16** | TMDB Rate Limiter | `TmdbMetadataService.kt`, A3 §8.4 | **No HTTP 429 backoff or retry** (unlike MDBList which has Mutex + `Retry-After` + 5xx backoff). | Add bounded concurrency limiter + `429`/`Retry-After` + 5xx exponential backoff matching MDBList. |
| **P1-17** | Linux AppImage Update | `AppUpdaterPlatform.desktop.kt`, A6 §4.3 | **Non-atomic `cp -f`** replaces running AppImage (can truncate/corrupt on disk error or concurrent exec). | Write to temp sibling file on same filesystem -> `chmod +x` -> atomic `mv -f`. |
| **P1-18** | QuickJS Polyfill Bugs | `JsBindings.kt:1032-1043`, `FetchBridge.kt`, A4 §2.4 | **`cheerio`:** `parent()` always empty, `children(sel)` matches all descendants (`find`), `filter(str)` no-op. `AbortController` doesn't cancel HTTP request. `URLSearchParams.getAll()` returns max 1 value. `PluginRuntime.kt:169-171` double `await()`. | Fix `cheerio` traversal, wire `AbortSignal` to HTTP cancellation token, fix multi-value `URLSearchParams`, keep JS global contract compatible. |
| **P1-19** | Platform Identifiers | `DeviceLinkAuthRepository.kt`, `SyncClientIdentity.kt`, `MdbListScrobbleService.kt`, A5 §1.3, §4.1, §5.3 | Desktop sends `"p_device_type": "mobile"`, `"nuvio-mobile-<32>"`, and `"app_name": "NuvioMobile"`. | **Confirm backend accepts `"desktop"` before changing!** If backend enumerates `"mobile"` strictly, preserve wire value and track in compatibility comment (see §3.4). |
| **P1-20** | Downloads Queue & Formats | `DownloadsRepository.kt:611-618`, A4 §8.1-8.2 | No global concurrency limit (spawns unbounded downloads); no HLS/DASH/ClearKey downloader (rejects `.m3u8`/`.mpd`/ClearKey). | Add configurable concurrent download cap (default 3); optionally evaluate HLS/DASH remux download later if requested. |
| **P1-21** | Thread Blocking | `LocalizedUiText.kt:203-207`, A1 §5.2, A3 §10.6 | Non-composable helpers call `runBlocking { getString(...) }` on calling thread. | Use synchronous in-memory locale lookup table (zero async/blocking in NuvioAir). |
| **P1-22** | Locale Drift | `composeResources/values-iw/` vs `values-he/`, A1 §5.2 | `values-iw` is missing 80 strings relative to `values-he`; `values-de` (~37%) and `values-id` (~43%) are partial. | Remove legacy `values-iw`/`values-in` aliases; map `iw -> he` and `in -> id` in locale resolver. |
| **P1-23** | Unsynced / Missing UX | A4 §1.4, A5 §1.3, §2.5, §7.2, A6 §1.4, §3.1 | `notificationsEnabled=false`; `accountDeletionEnabled=false`; no backup/export/import UI; no desktop debug log viewer/export; no QR bitmap on Device-Link auth; `countryWhitelist` ignored; no cross-addon stream dedup; `selected_app_language` & `show_addon_logo` & `desktop_external_player_*` unsynced; `MetaDetails.{website,links,awards}` parsed/unused; no `Library` bulk multi-select; `SearchScreen` addon+server only (no TMDB/People/Collections); `Calendar` TV-only (no movies). | Decide explicitly per feature: **P1 quick wins** = QR bitmap on device-link, debug log export, Linux `.desktop` icon update, account deletion toggle. **Keep ref behavior** for sync exclusions / search scope / calendar scope unless product explicitly expands scope. |
| **P1-24** | Stale Docs & Hash Bug | `docs/subtitle-autosync.md`, `P2pStreaming.kt:173-180`, A2 §10.5, A4 §5.3 | Stale AutoSync doc contradicts code defaults (`true`, `300ms`, `MpvSpotAudioSyncFallback`). `isValidInfoHash()` accepts 32-char base32 but `canonicalP2pInfoHash()` accepts 40/64-hex only. | Trust source code over stale doc; decode base32 -> 40-hex before magnet build. |
| **P1-25** | Desktop Storage / Wipe | `DesktopStorage.kt`, A5 §2.2 | `DesktopStorage.wipe()` does not wipe `cacheDir` or JVM prefs; `AppIcon` Windows updater uses PowerShell COM `-Verb RunAs` + `900ms` exit relaunch. | Ensure sign-out/wipe clears all vaults, caches, and temp dirs cleanly; keep non-elevated per-user shortcut updates only where writable. |
| **P1-26** | Unimplemented `App` | `App.kt` / `ExternalPlayer`, A4 §3.6 | No local HTTP proxy for `proxyHeaders` (works directly in `libmpv` via `http-header-fields`, **fails** for generic external players needing arbitrary headers). | Keep `http-header-fields` for internal `libmpv`; only add ephemeral loopback header proxy if external-player header forwarding is needed. |
| **P1-27** | `nuvio_app_icon` Linux | `AppIconPlatform.desktop.kt`, A1 §5.1 | Selecting app icon on Linux only saves key without updating `.desktop` icon. | Update user `~/.local/share/applications/nuvio.desktop` icon path (or notify restart). |

---

### 3.3 P2 — Cleanup, Dead Code & Minor Token Drift

- **Duplicate/dead assets:** Remove `compose-multiplatform.xml`, `trailer_play_button.svg`, `app_logo_wordmark.png`, `sidebar_home.xml`, `sidebar_settings.xml`, `nuvio-app-icon-transparent.png` dup, 6× duplicate icon PNGs, 52 redundant Android DPI badge PNGs, `values-iw`/`values-in`.
- **Dead stub / repo noise:** `WasmBridge.kt` is an empty stub (returns empty exports with warning). Root `store.json` / `store-beta.json` are AltStore/SideStore iOS IPA feeds — **do not** treat as JS plugin repos!
- **Design token inconsistencies:** `NuvioTokens.Radius.sheet = 24.dp` vs `NuvioModalBottomSheet = 28.dp`; `NuvioTokens.Radius.chip = 999.dp` vs `Chip.kt = 8.dp` (preserve rendered values `28.dp` / `8.dp` for visual 1:1 parity!).
- **Icon/theme asymmetry:** `AppIconOption.COPPER` has no `AppTheme`; `AppTheme.JADE` reuses `EMERALD` wordmark (`AppIconResources.kt:55-61`).

---

### 3.4 Strict 1:1 Behavioral Constraints to Preserve Unchanged

Breaking **any** item below breaks cloud compatibility, ecosystem addons/scrapers, Watch Party interop, or visual fidelity:

1. **Supabase Wire Contracts (A5 §1.7, §4.2):**
   - Exact PostgREST tables: `addons`, `plugins` (`eq("profile_id", id)`, `order("sort_order", ASC)`).
   - Exact Edge Functions: `tv-logins-exchange`, `delete-account`.
   - Exact Storage buckets: `avatars` (public), `membership-profile-backgrounds` (auth), `membership-profile-avatars` (auth + 1d signed URL).
   - Exact Realtime channel: private `watch-party:<partyId>`, `receiveOwnBroadcasts=false`, `acknowledgeBroadcasts=false`, presence key = `memberId`, exact `PARTY_EVENTS` (10) & `COMPANION_EVENTS` (4), Phoenix heartbeat replay on reconnect.
   - Exact **50+ RPC names & parameters** (incl. `p_origin_client_id`, `p_client_max_profiles=6`, batch limits `500` library / `900` progress & watched / `100` calendar, `PGRST202` fallback on `watch_party_*`, safe-read retry whitelist in `BackendRateLimit.kt:120-136`, **suppress fallback URL rewrite on HTTP 429 / 503+`Retry-After`**).
   - `/.well-known/nuvio` discovery v1 schema (`version == 1`, `service == "nuvio"`, `self_hosted == true`, refuse official hosts, no userinfo/query/fragment).
   - Keep `"p_device_type": "mobile"` / `"nuvio-mobile-"` / `"NuvioMobile"` **unless** server-side acceptance of `"desktop"` is explicitly confirmed.
2. **`ProfileSettingsSync` v4 & Sibling Sync Schemas (A5 §1.7, §4.2-4.3, A6 §1.1):**
   - `MobileProfileSettingsBlob` `version: 4`, `p_platform: "desktop"`, exact 16 `features` keys, typed envelope `{ "type": "string|boolean|int|float|string_set", "value": ... }` (`string_set` sorted/trimmed), `ProfileSettingsCredentialPolicy` stripping (`animeskip_client_id`, `introdb_api_key`, `debrid_*_api_key`, `mdblist_api_key` on push / preserve local on pull; `tmdb_api_key` stripped **both** directions).
   - `HomeCatalogSettingsSyncService` uses `p_platform: "home_catalog_shared"`; blocks push until initial pull completes; merges unknown keys; empty remote `items` preserves local order.
   - `ProviderCredentialSync`: `"debrid:<id>"`, `"tmdb"`, `"mdblist"`, `"introdb"` -> `api_key`; `"animeskip"` -> `client_id`.
   - `CollectionSyncService`: preserve unknown JSON fields (`CollectionJsonPreserver`).
3. **QuickJS Scraper Global Surface (A4 §2.4-2.5):**
   - Entrypoints: `(module.exports.getStreams || globalThis.getStreams)(tmdbId, mediaType, season, episode)` (`undefined` when omitted) and `onSettings()`.
   - Globals: `SCRAPER_ID`, `SCRAPER_SETTINGS`, `TMDB_API_KEY` (permission-gated per P0-05!), `global = window = self = globalThis`, `console`, `fetch`, `AbortController`, `atob`/`btoa`, `TextEncoder`/`TextDecoder`, `URL`/`URLSearchParams`, `setTimeout`/`setInterval` (clamped `0..60s`), `CryptoJS` (incl. OpenSSL `Salted__` EVP_KDF MD5), `crypto.subtle` (WebCrypto AES-CBC/GCM/HMAC/PBKDF2/RSA/ECDSA), `cheerio` (`require('cheerio'|'cheerio-without-node-native'|'react-native-cheerio'|'crypto-js')`), all `__*` host functions, `60s` timeout, `MAX_CONCURRENT_PLUGINS = 10`, bytecode caching for bootstrap scripts, `"series"` restored from `"tv"` when `supportedTypes` contains `"series"`, discard `"[object"` strings, strip `Range` header & mark `notWebReady = true` when request headers remain.
4. **Stremio Addon, Stream & Debrid Quirks (A4 §1, §3, §4, A2 §2.3):**
   - URL normalization (`stremio://` -> `https://`, strip `#fragment`, append `/manifest.json`, **forward `?query` verbatim**, strict RFC-3986 encoding).
   - `catalog` extra segment order: `search=...&genre=...&skip=...`; `DUPLICATE_CATALOG_PAGE_ADVANCE_LIMIT = 3`; `CATALOG_PAGE_SIZE = 100`.
   - `subtitle` alias for `subtitles`, `"tv" -> "series"`, OpenSubtitles 64-bit hash (`HEAD` + two 64 KiB `Range` reads).
   - `player`/`library` tracking resources require `TrackingAddonConsentDialog`, skip `srv1:*`, chunk `videoId` at `100`, `Cache-Control: no-cache`, `10s` timeout.
   - `proxyHeaders != null` forces `notWebReady = true`; `clearKeys` normalized to lowercase hex `kid:key` & passed via `%n%` quoting + single-key fallback in `demuxer-lavf-o`.
   - `StreamAutoPlaySelector`: preserve negative-lookahead alternation extraction `\(\?![^)]*?\(([^)]+)\)\)` -> `\b(w1|w2)\b` exclusion quirk!
   - Keep **both** parsers distinct: `DebridStreamMetadata` uses **decimal GB** (`1_000_000_000L`), `StreamRankingEngine` uses **binary GiB** (`1_073_741_824.0`).
   - `DebridFileSelectors`: strict `singleOrNull()` — never fall back to `fileIdx`/largest if explicit `names`/`episodePattern` fails to match.
   - `TorBox`: alternative-hash alias re-query & `16 MiB` truncation limit-halving loop.
   - `DesktopPlaybackUserAgent`: Chrome 133 UA -> **single retry** with `NuvioPlayer/1.0` on HTTP `403`/`428` (64-host LRU cache).
5. **Trakt / Simkl / MDBList Scrobble Thresholds & Sync Rules (A5 §5-6, A3 §9):**
   - Local completion threshold **`90%`**; tracker scrobble completion bar **`80%`**; IntroDB credits marker tolerance **`5.0 s`** early; `localCompletionThresholdFor` **only raises** above 90%, never lowers.
   - Short clip guard: ignore `durationMs in 1 until 121_000L`; minimum stored position `1_000 ms`; Trakt next-up seed `>= 95%` (3 min window); disable auto-complete on `simkl_playback` / `mdblist_playback`.
   - Simkl: `100ms` GET / `1000ms` POST-DELETE spacing, `user_limit_exceeded`/`app_limit_exceeded` immediate stop, `48h` rewatch min gap, `pro`/`vip` gate (`markPlanAsFree` on `pro_required`), settle polls `[3s, 10s, 25s]`, `simklHistoryPushItems` blocks whole-series wipes.
   - Scrobble HTTP **`409` on `STOP` = soft success** across Trakt/Simkl/MDBList; Trakt `8s` / `1.5%` dedup, `700ms` seek debounce, `60s` internal / `10s` external persist, `5s` write dedup, `1s` snapshot conflict tolerance, `preferFurthestEpisode = true`.
   - MDBList: global `Mutex`, `50ms` / `200`-ID ratings batch coalescing, `order=asc`/`desc` reversal verification (`MdbListLibrarySorter`), `30d` journal retention.
   - `WatchProgress`: preserve raw `lastPositionMs` (don't clamp 94% -> 100%).
6. **Watch Party NTP / Realtime Protocol (A2 §8):**
   - 6-char unambiguous room alphabet `ABCDEFGHJKLMNPQRSTUVWXYZ23456789` (no `0/O/1/I`), default max members `3`.
   - Clock sync: `4` `watch_party_clock` RPC samples spaced `0.4s`, keep **minimum RTT** sample only (`serverMs + rtt/2` on monotonic clock).
   - Sync loop: `250ms` loop, `500ms` drift eval, `2.5s` seek settle; paused drift `> 500ms` hard seek; playing drift `> 1,500ms` hard seek (+ adaptive `0..3,000ms` `seekLeadMs`); rate nudge start `> 250ms` (`±5%`), stop hysteresis `≤ 80ms`; outside play/pause mismatch `> 1,200ms`; own-seek / toast gap `2,000ms`.
   - Buffering coordinator (`500ms`): `1,000ms` continuous loading before reporting `Buffering`, `3s` grace after resume, `15s` `WAIT_LIMIT`.
   - Heartbeat `2 min`, update debounce `1.5s`, chat max `500` chars / `100` fetch / `200` cap, URL-safe Base64 `partyChatSend:<b64>`, `20`-char `clientId` dedup, seq+lexicographic `member_id` ordering.
7. **Desktop Scaling, Visuals, Input & Playback Invariants (A1 §1-4, A2 §2, §6-9, A3 §1):**
   - **`NuvioDesktopFontScale = 1.08f`** + **`desktopUiScaleForWindow(w, h) = min(w / 1280, h / 820).coerceIn(1.0, 1.18)`** + `LocalNuvioPlatformDensity` escape hatch (`Theme.kt:200-241`).
   - Dark-only (AMOLED overrides `background`/`nativeChrome` only to `#000000`), `JetBrainsSans` 400/600/700, all 13 palettes, `SurfaceEdge` 1dp gradient, `0.42f` dominant backdrop blend, `1.4f` desktop catalog poster scale, `DesktopHoverSidebar` (`68/192dp`) & `TopBar` (`48+64=112dp`), `4ms` frame prefetch budget.
   - Startup ordering: GTK init before GUI/WM globals (Linux), `fullWindowContent`/`transparentTitleBar` before peer (macOS), `EventQueue` mouse remaps after peer (Linux X11 buttons 4/5 horiz wheel & 6 thumb back; Win touch scroll).
   - Dual activity split: `isNavigationActive` (focus rings, `0.82f` sibling dimming, blank cursor) vs `isControllerActive` (Xbox hint toolbar).
   - Playback: **`setlocale(LC_NUMERIC, "C")`** before `mpv_create()`; macOS `avfoundation` `ao-volume` (`0..100`) + softvol (`>100`) split + flush seek on `|Δspeed| >= 0.25`; Windows dual-stack IPv6-aligned DNS for YouTube InnerTube + `mn` alternate-host `Range` probing; AutoSync V2 defaults (`true`, `true`, `300ms`) + `DETECTOR_BIAS_MS = 200.0 ms` + `Silero VAD v5`.
   - `DesktopWindowState`: `MinUsableSize = 200f` + center-inside-connected-screen validation + Windows multi-monitor `maximizedBounds` fix.

---

## 4. Target Performance & Footprint Budgets (NuvioAir vs NuvioDesktop `0.1.45-beta`)

> **Honest baseline note:** Installer MB (`157–214 MB`) and measured repo asset/native sizes are exact from Audit 6 & direct inspection. Exact runtime RAM, cold-start ms, and idle CPU% were **not** profiled in this static source checkout — `0.1.45-beta` estimates reflect the verified runtime architecture (Temurin JDK 25 `-Xms256m -Xmx2g` + Skiko + Compose + WebView2/WKWebView/WebKitGTK + 110 MB static `libmpv` + `nuvio_engine` + `nuvio-usenet` + `sherpa-onnx` + 256 MB Coil memory cache). Measure both binaries side-by-side on reference hardware before locking CI regression gates.

### 4.1 Installer & Installed Disk Budgets

| Platform | Metric | NuvioDesktop `0.1.45-beta` | NuvioAir **Target** (Core, lazy ASR/Usenet) | NuvioAir **Stretch** (+ lazy P2P) | Delta vs Ref |
| :--- | :--- | ---: | ---: | ---: | ---: |
| **Windows x64** | Installer (`.msi` / `.exe`) | **~185–214 MB** *(157–214 MB range across OSes; exact ref)* | **`<= 28 MB`** *(est.: ~11 MB trimmed `libmpv`, ~5 MB Rust UI/core, ~4 MB `nuvio_engine`, ~1.7 MB resources, ~2 MB QuickJS/ICU/misc)* | **`<= 20 MB`** | **-85% to -90%** |
| **Windows x64** | Installed disk (Core) | **~380–520 MB** *(baseline est.: JDK 25 + 110 MB `libmpv` + `nuvio_engine` 11.4M + `nuvio-usenet` + `sherpa-onnx` + Skiko/JARs + 14.2M res)* | **`<= 75 MB`** *(~28 MB `libmpv`, ~15 MB app, ~12 MB `nuvio_engine`, ~3.5 MB res, ~15 MB QuickJS/misc)* | **`<= 58 MB`** | **-80% to -88%** |
| **macOS arm64** | Installer (`.dmg`) | **~165–195 MB** *(ships dual-arch `nuvio_engine` + dual-arch `sherpa-onnx`!)* | **`<= 22 MB`** *(~7 MB trimmed `libmpv`, ~5 MB app, ~3.5 MB arm64 `nuvio_engine`, ~1.7 MB res)* | **`<= 16 MB`** | **-87% to -92%** |
| **macOS arm64** | Installed disk (Core) | **~320–450 MB** *(baseline est.)* | **`<= 55 MB`** *(~18 MB `libmpv`, ~14 MB app, ~8 MB arm64 `nuvio_engine`, ~3.5 MB res)* | **`<= 42 MB`** | **-83% to -90%** |
| **macOS x86_64** | Installer (`.dmg`) | **~175–210 MB** | **`<= 25 MB`** | **`<= 18 MB`** | **-86% to -91%** |
| **macOS x86_64** | Installed disk (Core) | **~340–480 MB** *(baseline est.)* | **`<= 62 MB`** | **`<= 48 MB`** | **-82% to -90%** |
| **Linux x64** | Installer (`.deb`/`.rpm`/`.AppImage`) | **~157–180 MB** *(system `libmpv`/WebKitGTK)* | **`<= 14 MB`** *(DEB/RPM, system `libmpv`)* / **`<= 35 MB`** *(AppImage)* | **`<= 9 MB`** *(DEB/RPM)* | **-91% (DEB/RPM)** |
| **Linux x64** | Installed disk (Core) | **~240–330 MB** *(baseline est.)* | **`<= 38 MB`** *(DEB/RPM)* | **`<= 24 MB`** *(DEB/RPM)* | **-84% to -92%** |
| **Optional Lazy Packs** | On-demand download | Bundled (except 74 MB ASR model) | Usenet sidecar (pinned), AudioSync (`sherpa-onnx` + 74 MB Zipformer model), optional P2P (`~8–12 MB`) | Same | Loaded only on opt-in |

### 4.2 Runtime Memory, Startup & CPU Budgets

*Reference baseline hardware assumption: 16 GB RAM, NVMe SSD, 2022+ midrange laptop (e.g. Ryzen 5 / i5-1240P / Apple M1-M2), 1440p/4K display, warm OS page cache, Home loaded with 8–10 catalog shelves.*

| Metric | NuvioDesktop `0.1.45-beta` *(Baseline Est.)* | NuvioAir **Target** | NuvioAir **Hard Gate (CI/QA Fail)** | Key Driver of Win |
| :--- | ---: | ---: | ---: | :--- |
| **Idle RAM (Home loaded, settled 60s)** | `420–680 MB` *(JVM `-Xms256m` + Skiko + AWT + 256 MB image cache + Sentry + unused loaded JARs)* | **`<= 110 MB`** | `<= 160 MB` | No JVM/GC overhead, bounded 96–128 MB decoded image cache, native GPU UI, no idle WebView |
| **4K HDR Playback RAM (direct HTTP, HW decode)** | `750–1,150 MB` *(above + `150 MiB` demuxer + `50 MiB` back buffer + WebView2/WKWebView/WebKitGTK subprocess `150–350 MB`!)* | **`<= 340 MB`** *(incl. `150 MiB` demuxer + `50 MiB` back)* | `<= 450 MB` | **Eliminating WebView overlay subprocess** saves 150–350 MB immediately; zero-copy GPU texture compositing |
| **4K HDR + P2P Memory-Mode RAM** | `1,000–2,800 MB` *(+ `libtorrent` Memory cache up to `2 GiB`)* | **`<= 340 MB + cap`** *(default `Disk` 2 GiB, `Memory` capped `(RAM/8).clamp(128M, 1G)`)* | Cap-enforced | Explicit hard cap + prompt reclamation on `stopStream` |
| **4K HDR + Usenet (`balanced`, 144 MiB)** | `900–1,350 MB` | **`<= 500 MB`** | `<= 620 MB` | Sidecar `memoryMiB: 144` retained verbatim; idle-stops after 30s |
| **Cold Start (launch -> interactive Home)** | `1,800–4,200 ms` *(JVM classloading + resource extract + Swing/Skiko + WebView2 warmup + XML strings)* | **`<= 450 ms`** *(cached profile)* / **`<= 800 ms`** *(cold network)* | `<= 750 ms` *(cached)* | Zero JVM/JNI extraction, compiled binary locale table, deferred non-critical init |
| **Player Open (click -> first frame + controls)** | `600–1,500 ms` *(WebView2/WKWebView/XComposite spawn + `controls.js` parse)* | **`<= 250 ms` local / stream-ready** | `<= 450 ms` | Native GPU controls already resident — zero WebView spawn/parse |
| **CPU % at Idle (Home, settled, no trailer)** | `1.5–4.5%` *(G1 periodic GC, FrameWatcher, Skiko, polling threads)* | **`<= 0.3%`** | `<= 1.0%` | Event-driven rendering (0 fps when static; shimmer stops when inactive) |
| **CPU % during 4K60 HDR Playback (HW dec)** | `4–12%` *(Linux XComposite 30fps BGRA snapshot higher: `10–25%`!)* | **`<= 3–5%`** *(all 3 OSes!)* | `<= 8%` | Kills Linux XComposite CPU snapshots & macOS `CAOpenGLLayer` overhead |

### 4.3 Concrete Measurement & Release Gate Checklist

1. Add a CI size-budget script failing PRs that regress:
   - Core installer MB > target (+5% margin),
   - Any duplicate SHA-256 across packaged assets,
   - Any fat Mach-O (`CAFEBABE`) or mismatched-arch native binary inside a single-arch DMG,
   - Any `.icns` failing strict big-endian header validation (`iconutil` / magic + BE chunk-sum check),
   - Any missing license notice for bundled binaries.
2. Profile `NuvioDesktop 0.1.45-beta` *released* artifacts (`*-contents.txt` from CI) on all 4 targets once available to replace the baseline estimates above with exact numbers (exact `nuvio-usenet`, `sherpa-onnx`, JDK 25, Skiko, and JAR byte totals).
3. Run 4K HDR media matrix + ClearKey + RTX VSR/True HDR + `ao=pcm` AudioSync verification against custom trimmed `libmpv`/FFmpeg builds before promoting them to CI defaults.
4. Confirm backend tolerance for `"desktop"` identifiers (`P1-19`) and verify `nuvio_engine` wrapper redistribution license (`P0-12`) before public release.
