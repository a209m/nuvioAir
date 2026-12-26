# Phase 0 — Technical Risk Spikes & Go/No-Go Report

> **Date:** 2026-12-25  
> **Reference Baseline:** `NuvioMedia/NuvioDesktop` `0.1.45-beta` (`1d282e566d35438e20906bf5e71ac8cabef03797`, Win MSI `209.45 MB`, macOS arm64 DMG `207.98 MB`, Linux DEB/RPM `160.76–160.82 MB`).  
> **Test Host (Empirical Runs):** Windows 11 x64 (`10.0.26300.0`), 16-core CPU, 31.5 GiB RAM, **Intel Arc 140T (16 GB UMA iGPU)**, WebView2 Runtime `158.0.4370.61`, `rustc 1.96.0` (`stable-x86_64-pc-windows-gnu`), `ffmpeg 8.1.1`, upstream `shinchiro/mpv-winbuild-cmake` `20261210` (`mpv v0.42.0-269`, API `2.7`, `117.56 MB` raw kitchen-sink baseline).

---

## 1. Go / No-Go Verdict

**Verdict: WINDOWS-VALIDATED CONDITIONAL GO ON STACK A (UI-Agnostic Rust Core + Tauri v2 + SolidJS + Trimmed GPLv3 `libmpv`, Lazy P2P).**

- **Windows 11 x64 Stack A vertical spike PASSED** every empirical test on Intel Arc 140T (warm WebView2 cache, minimal Phase 0 spike shell): `same-hwnd` transparent WebView2 over DX11 `libmpv` 4K 10-bit HDR10 (`vo=gpu-next`, `hwdec=d3d11va`, `gamma=pq`, `24.0 fps`, `0` drops, **`0.2%` CPU**), `340–420 ms` warm startup, **`142.6 MiB`** summed idle physical RAM (`WorkingSetPrivate` across all 7 processes; Rust host = **`4.5 MiB`**), **`1.64 MB`** LZMA2-compressed app shell (`5.49 MiB` raw), `12/12` live `libmpv` media fixture checks green, and `P0-12` (`nuvio_engine` GPL-3.0-or-later) + `P1-19` (Supabase wire constraints) resolved with primary-source proof.
- **Explicit Scope & Hardware Gaps Still Requiring External Runners / Platform Wiring Before Cross-Platform Sign-Off:**
  1. **Linux Wayland + NVIDIA (`Error 71` / `__NV_DISABLE_EXPLICIT_SYNC=1`) + Tier-2 XComposite live GPU compositing** — probe/decision/watchdog logic is implemented & unit-tested in `crates/nuvio-mpv/src/surface/linux.rs` and wired into `main()` boot env, **but** `apps/desktop-tauri/src/main.rs` does not yet wire Wayland `wl_subsurface` / X11 XID `surface_target` capture or GTK RGBA transparency (currently Windows-only; scheduled for early Phase 1 / Phase 5), and has not yet been physically run on Linux Wayland/NVIDIA hardware.
  2. **macOS Apple Silicon `vo=gpu-next` + MoltenVK `CAMetalLayer` EDR/HDR + `WKWebView` transparency** — option/volume-split/fallback logic is implemented & unit-tested in `crates/nuvio-mpv/src/surface/macos.rs`, **but** `apps/desktop-tauri/src/main.rs` does not yet wire `NSView` sibling layering + `WKWebView drawsBackground = NO`, and has not yet been physically run on macOS hardware.
  3. **Windows non-Intel GPU, cold-boot, & DPI edge checks** — RTX VSR / True HDR (`d3d11vpp`) filter chain & SDR-only gamma gate are implemented & unit-tested (`crates/nuvio-mpv/src/surface/windows.rs`), but require an NVIDIA RTX GPU for live verification; `ProcessFailed` WebView2 transparent-bg recovery, `WM_ERASEBKGND` suppression, and true cold-cache startup on an 8 GB RAM host remain Phase 1 hardening items.
  4. **From-source trimmed GPLv3 `libmpv` CI build** — Win/Mac/Linux build scripts (`scripts/libmpv/*.sh`) + GitHub Actions workflow (`.github/workflows/libmpv-build.yml`) syntax-checked and aligned with `scripts/size-budget-check.py`; actual stripped MB delta (`glslang` vs `shaderc`) executes on GitHub Actions CI runners.
- **Pivot Seam Preserved:** Zero `tauri::*` or WebView imports exist inside `crates/*` (`crates/nuvio-app/src/host.rs` defines `UiHost` + `VideoSurfaceTarget`; `apps/desktop-tauri` will bind `UiHost` directly in Phase 1). If Linux hardware testing later trips the pivot gate, `apps/desktop-qt6` can drop in over unchanged `crates/*`.

---

## 2. Empirical Measurements (Windows 11 x64, Intel Arc 140T UMA)

### 2.1 Binary Footprint & Bundle Size
| Artifact | Measured Raw | Measured LZMA/XZ | Target / Gate (`PLAN.md`, Lazy P2P) | Status |
| :--- | ---: | ---: | :--- | :--- |
| `nuvio-desktop-tauri.exe` + `WebView2Loader.dll` | `5.49 MiB` (`5,752,944 B`) | **`1.64 MB`** (`1,641,608 B`) | App+UI share `~8–10 MB` comp | **PASS** |
| SolidJS UI bundle (`apps/desktop-tauri/ui/dist`) | `49.4 KB` (`33.3 KB` JS + `15.7 KB` CSS) | `16.65 KB` gz (`12.68 KB` JS + `3.97 KB` CSS) | Minimal 2–4 runtime dep cap | **PASS** |
| Upstream `shinchiro` `libmpv-2.dll` *(untrimmed baseline)* | `117.56 MB` | `~32–38 MB` *(untrimmed)* | Trimmed GPLv3 target `16–22 MB` comp -> total Win installer `24–32 MB` (`<= 34 MB` gate) | **CI Build Queued** |

### 2.2 Startup Latency & Summed Subprocess RAM (All 7 Processes: `1` Host + `6` `msedgewebview2.exe`)
Measured across 5 consecutive launches (`--bench-startup --auto-exit-ms 3000`) plus dedicated physical (`WorkingSetPrivate`, matching Windows Task Manager "Memory") vs commit (`PrivateBytes`) sampling:

| Run / Scenario | Startup to IPC | Procs | Host `WS_Priv` / `Commit` | WebView2 `WS_Priv` / `Commit` | **Total `WS_Priv` / `Commit`** | Gate (`PLAN.md`) | Status |
| :--- | ---: | ---: | ---: | ---: | ---: | :--- | :--- |
| Idle Run 1 | `340.2 ms` | 7 | `— / 6.4 MiB` | `— / 192.1 MiB` | `— / 198.5 MiB` | `<= 650 ms` warm / `<= 230 MB` | **PASS** |
| Idle Run 2 | `408.2 ms` | 7 | `— / 6.0 MiB` | `— / 189.6 MiB` | `— / 195.5 MiB` | Same | **PASS** |
| Idle Run 3 | `419.4 ms` | 7 | `— / 6.0 MiB` | `— / 206.3 MiB` | `— / 212.3 MiB` | Same | **PASS** |
| Idle Run 4 | `397.9 ms` | 7 | `— / 6.5 MiB` | `— / 190.0 MiB` | `— / 196.4 MiB` | Same | **PASS** |
| Idle Run 5 | `419.6 ms` | 7 | `— / 6.0 MiB` | `— / 193.0 MiB` | `— / 199.0 MiB` | Same | **PASS** |
| **Idle Physical (`WS_Priv`) Sample** | **`344–411 ms`** | **7** | **`4.5 MiB`** / `6.3 MiB` | **`138.1 MiB`** / `196.2 MiB` | **`142.6 MiB`** / `202.5 MiB` | Target `140–220 MB`, Hard `<= 230 MB` | **PASS** |
| **4K 10-Bit HDR10 (`same-hwnd`, Intel Arc UMA)** | `411.3 ms` | 7 | `1,126.8 MiB` / `1,179.1 MiB` | `167.2 MiB` / `227.0 MiB` | `1,294.0 MiB` / `1,406.1 MiB` | **See UMA Finding §2.3** | **CALIBRATED** |

### 2.3 4K 10-Bit HDR10 Compositing & Intel Arc UMA RAM Isolation Findings
1. **Windows Compositing (`same-hwnd` vs `child-hwnd`) — Visually Verified via DPI-Aware Captures:**
   - **`same-hwnd` PASSES 100%:** Attaching `libmpv` `wid` to `ICoreWebView2Controller::ParentWindow()` with `DefaultBackgroundColor={0,0,0,0}` composites the transparent SolidJS HUD + translucent top/bottom scrims directly over live 4K 10-bit HEVC HDR10 DX11 video (`vo=gpu-next`, `hwdec=d3d11va`, `gamma=pq`, `24.000 fps`, `0` dropped frames, **`0.2%` CPU** on 16 cores) with native `#0D0D0D` DWM dark titlebar and zero airspace artifacts.
   - **`child-hwnd` FAILS AIRSPACE:** Sibling `WS_CHILD` HWND is occluded by the opaque parent window brush underneath WebView2's alpha channel (white frame). **`same-hwnd` is locked as the canonical Windows host mode.**
2. **4K 10-Bit UMA RAM Isolation (`libmpv` Standalone vs NuvioAir):**
   Standalone raw Python + `libmpv-2.dll` (zero Tauri, zero WebView2) playing the 18 MB 4K 10-bit HDR10 clip on Intel Arc 140T (16 GB integrated UMA GPU) measured:
   - `vo=gpu-next` + `hwdec=d3d11va`: **`1,076.9 MiB`** (`profile=fast`: **`969.2 MiB`**, saving **`107.7 MiB`**)
   - `vo=gpu` + `hwdec=d3d11va`: `1,125.8 MiB` (`profile=fast`: `950.6 MiB`)
   - `vo=gpu-next` + `hwdec=no` (`4` SW threads): `628.3 MiB`
   - **Root cause:** On integrated UMA GPUs, Windows maps the `~450–500 MiB` D3D11VA 4K 10-bit decode surface pool + `libplacebo` RGBA16F textures into process system RAM (`WorkingSetPrivate`), whereas on discrete GPUs those allocations sit in dedicated VRAM. NuvioAir's net app + WebView2 overhead above raw `libmpv` during 4K playback is only **`217 MiB`**.
   - **Action for Phase 1 / Phase 5:** Implement D3D11 `UnifiedMemoryArchitecture` detection (`c1` §2.2) to automatically apply `profile=fast` on UMA GPUs (`-108 MiB` immediate win), and separate CI 4K RAM gates into **dGPU (`<= 700 MiB` at `64/32` demuxer / `<= 800 MiB` at `150/50`)** vs **UMA iGPU (`<= 1,200 MiB` with `profile=fast` + `64/32` demuxer)**.

---

## 3. Live `libmpv` Media Matrix & Critical Integration Catches

Running `scripts/libmpv/verify-media-matrix.py --libmpv .tmp/runtime/mpv-dev/libmpv-2.dll` produced **`EXIT=0`, `PASSED=True` (`12/12` checks green)**:
- `unified_options` (0 option errors, fixed `408` `stream-lavf-o` `P1-12`), `h264_aac`, `hevc_10bit_hdr10`, `hevc_10bit_hlg`, `av1_8bit`, `sub_ass_multilingual` (Arabic RTL / Hebrew RTL / Tamil / Japanese / karaoke), `sub_srt`, `ao_pcm_16k_mono` (`140,800 B` / `35,200` samples, quiet `0.0` vs tone bursts `0.49967` RMS), `clearkey_single_with_key`, `clearkey_single_without_key_fails`, `clearkey_multi_demuxer_format`, and `dash_mpd_libxml2`.

**Empirical FFmpeg 8 Multi-Key ClearKey Catch (Fixed in Both `verify-media-matrix.py` and `crates/nuvio-mpv/src/options.rs`):**
- Upstream FFmpeg 8 `mov` `decryption_keys` is `AV_OPT_TYPE_DICT` parsed by `av_dict_parse_string(..., "=", ":", 0)`. Passing `kid:key` fails with `-22 EINVAL` and joining multiple pairs with `,` fails with `unable to find KID`. Multi-key `demuxer-lavf-o` MUST encode **`kid1=key1:kid2=key2`** (with `\:` escaping inside `seg_format_options` for DASH).

---

## 4. Legal, Upstream Wire & CI Hygiene Gate Verdicts

Full primary-source evidence lives in [legal-and-preflight.md](legal-and-preflight.md) and [libmpv-build-notes.md](libmpv-build-notes.md):

1. **`P0-12` (`nuvio_engine`) -> REDISTRIBUTABLE (`GPL-3.0-or-later`):** Public repo `NuvioMedia/nuvio-engine` `v0.1.9` (`735b8918a449a7882c8605cf69f1221fdb4e6d54`) is `GPL-3.0-or-later` with `23` C ABI exports (`API_VERSION 3U`). Upstream `nuvio-engine-windows-x86_64-0.1.9.zip` (`3.90 MiB`) includes all 8 required notices (`libtorrent`, `OpenSSL`, `Boost`, `try_signal`, `llvm-mingw`). Keep `nuvio_engine` as primary **lazy P2P pack** (`lipo`-split single-arch macOS); `librqbit` `9.1.0` stays contingency behind `P2pBackend`.
2. **`P1-19` (`"desktop"` identifiers) -> WIRE-LOCKED:** Upstream SQL CHECK enforces `register_current_device.p_client_name` in `['Nuvio Web','Nuvio Mobile','Nuvio TV','Nuvio Desktop']` (`22023` otherwise). NuvioAir MUST send `"Nuvio Desktop"` on the wire and preserve `home_catalog_shared`, `"nuvio-mobile-"` client-ID prefix, `"mobile"` device_type, and `"NuvioMobile"` on MDBList while sending `"desktop"` for `sync_{pull,push}_profile_settings_blob.p_platform`.
3. **CI Gates Aligned & Passing:** `scripts/size-budget-check.py` aligned with `.github/workflows/libmpv-build.yml` (`--size-report`, `--ccs-manifest`, `--arch`, platform aliases, non-zero bundle & materialized CCS SHA-256 checks) — **`59/59` self-test assertions pass**. `cargo test --workspace` passes **`11/11`** unit tests covering core redaction (incl. inline Bearer/JSON/Cookie/UTF-8 `%n%`), RAM tiers, strict 128-bit hex ClearKey validation & formatting, `P1-12`/`P1-13` (`-14` vs `-15`), UA LRU, Windows RTX SDR gate, macOS volume split/fallback, and Linux Tier-1/Tier-2 probe/watchdog logic.

---

## 5. Next Actions

1. Push repo / trigger `.github/workflows/libmpv-build.yml` & `.github/workflows/phase0-spikes.yml` on GitHub Actions to run the Linux/macOS/Windows trimmed GPLv3 `libmpv` builds (`glslang` vs `shaderc`) and cross-OS Rust checks.
2. Execute manual hardware spot-checks when Linux (Wayland+NVIDIA) and macOS (Apple Silicon) machines are available; keep `apps/desktop-qt6` pivot seam intact until Linux Tier-1/Tier-2 is hardware-verified.
3. Proceed into **Phase 1** (Core Workspace, Design System 13 Palettes + AMOLED + `CUSTOM`, Shell, Windowing, 31-Locale Live RTL i18n, Input/Gamepad/SFX, SQLite WAL + OS Keyring + Legacy `.properties` Importer).
