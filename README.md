<div align="center">
  <img src="assets/logos/nuvioair_aero_wing.svg" alt="nuvioAir Aero Wing logo" width="76" height="76" />

  <h1>nuvioAir</h1>

  <p><strong>A fast, lightweight desktop media streaming app built with Rust, Tauri v2, SolidJS, and trimmed <code>libmpv</code>.</strong></p>

  <p>
    <a href="https://github.com/a209m/nuvioAir/actions/workflows/ci-gates.yml"><img src="https://github.com/a209m/nuvioAir/actions/workflows/ci-gates.yml/badge.svg" alt="CI Gates" /></a>
    <a href="https://github.com/a209m/nuvioAir/releases"><img src="https://img.shields.io/github/v/release/a209m/nuvioAir?include_prereleases" alt="Latest Release" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPL--3.0--or--later-blue.svg" alt="License: GPL-3.0-or-later" /></a>
    <a href="Cargo.toml"><img src="https://img.shields.io/badge/Rust-edition%202024-orange.svg" alt="Rust edition 2024" /></a>
  </p>

  <p>
    <a href="#features">Features</a> ·
    <a href="#benchmarks--footprint">Benchmarks</a> ·
    <a href="#quick-start">Quick Start</a> ·
    <a href="#installation--platform-setup">Installation</a> ·
    <a href="#usage-cli-flags--deep-links">Usage</a> ·
    <a href="#configuration--account-modes">Configuration</a> ·
    <a href="#architecture">Architecture</a> ·
    <a href="#platform-support--known-limitations">Platform Support</a> ·
    <a href="#contributing--support">Contributing</a>
  </p>
</div>

`nuvioAir` is an independent native desktop rebuild aiming for 1:1 feature, visual, and protocol parity with [`NuvioDesktop 0.1.45-beta`](https://github.com/NuvioMedia/NuvioDesktop/releases/tag/0.1.45-beta). It replaces the JVM 25 + Compose/Skiko + kitchen-sink media stack with a single UI-agnostic Rust core, a native OS WebView shell with only 4 runtime npm dependencies, and lazily downloaded optional engines.

---

## Features

- **Native hardware-accelerated playback** — Embedded `libmpv` (`vo=gpu-next`) supporting 4K 10-bit HDR10/HLG/Dolby Vision, ClearKey CENC/DASH, multilingual ASS/SRT subtitles, Windows RTX VSR/True HDR (`d3d11vpp`), adaptive demuxer RAM budgets, PiP, and external players.
- **Unified streaming & local sources** — Stremio addons, hardened QuickJS (`rquickjs`) plugin sandbox, Debrid (TorBox, Premiumize, Real-Debrid), Jellyfin/Emby/Plex/Silo media servers, resumable downloads, plus opt-in lazy P2P (`nuvio_engine`) and Usenet (`nuvio-usenet`).
- **Zero-ONNX subtitle auto-sync** — Pure-Rust MKV EBML / MP4 `moov` AutoSync V2 and headless `libmpv` + pure-Rust Silero VAD v5 AudioSync (`0 MB` ONNX runtime), with optional lazy `sherpa-onnx` ASR.
- **Multi-profile & cloud sync** — Up to 6 independent profiles with offline salted SHA-256 PINs, auto-remembered startup (opt-out in Settings), full 59-RPC `NuvioDesktop` wire compatibility, Trakt/Simkl/MDBList/SeriesGraph integration, and Watch Party rooms.
- **Desktop-first UI & accessibility** — 13 themes + AMOLED + custom gradient editor, 7 Aero Wing app-icon colorways, 31 compiled locales with live RTL (`ar`/`he`/`ur`), gamepad navigation with SFX, system tray, opt-in Discord Rich Presence, and zero idle background timers.
- **Private by design** — Secrets stay in the OS keyring (`DPAPI` / Keychain / SecretService), zero hardcoded Supabase keys or secrets in source, and crash-only sanitized Sentry reporting is **OFF by default**.

---

## Benchmarks & Footprint

Measurements are taken from empirical Windows 11 x64 runs in [`docs/phase0/go-no-go-report.md`](docs/phase0/go-no-go-report.md) (Intel Arc 140T UMA, WebView2 `158.0.4370.61`, `rustc 1.96.0`) and CI budgets enforced by [`scripts/size-budget-check.py`](scripts/size-budget-check.py).

| Metric | `NuvioDesktop 0.1.45-beta` | `nuvioAir` | Notes |
| :--- | :--- | :--- | :--- |
| **Core installer (lazy P2P)** | `209.45 MB` Win MSI / `160.8 MB` Linux DEB | `<= 34 MB` Win / `<= 20 MB` Linux DEB-RPM / `<= 32 MB` macOS arm64 | Enforced CI budgets; current Windows release `.exe` is `~29.0 MiB` raw (`libmpv-2.dll` ships separately) |
| **Idle RAM (all processes)** | `~420–680 MB` *(est.)* | **`~143 MiB`** physical *(Windows)* | **`4.5 MiB`** Rust host + `138.1 MiB` OS WebView2 processes |
| **1080p playback RAM** | — | **`~230 MB`** *(Windows)* | Live desktop playback RAM usage |
| **2160p (4K) playback RAM** | — | **`~670 MB`** *(Windows)* | Live 4K desktop playback RAM usage |
| **Warm startup to IPC** | Multi-second JVM/Skiko init | **`340–420 ms`** | Hard cold-start CI gate: `<= 1,300 ms` |
| **4K 10-bit HDR10 playback** | Higher (JVM + Skiko + WebView + static `libmpv`) | **`0.2%` CPU**, `24.0 fps`, `0` drops | Net app + WebView2 overhead above raw `libmpv`: `~217 MiB` on Intel Arc UMA |
| **UI runtime dependencies** | JVM 25 + Compose/Skiko + OS WebView | **4 npm deps** + Vanilla CSS Modules | `solid-js`, `@tanstack/solid-virtual`, `@tauri-apps/api`, `lottie-web` |
| **Background idle timers** | — | **0** | Event-driven watchers only |
| **Automated tests** | — | **351 Rust tests + 37 UI unit tests** | Plus Python hygiene, size-budget, and checksum self-tests |

> **Why installers stay small:** Heavy optional packs — `nuvio_engine` (P2P), `nuvio-usenet` (Go sidecar), and `sherpa-onnx` (ASR) — are excluded from the core binary and downloaded lazily on first opt-in.

---

## Quick Start

### Option A: Prebuilt Release

1. Download the latest Windows (`.msi` / `.exe`) or Linux (`.deb` / `.rpm` / `.AppImage`) package from [GitHub Releases](https://github.com/a209m/nuvioAir/releases). *(Releases are unsigned unless repository signing secrets are configured.)*
2. Launch `nuvioAir`.
3. Click **Continue without an account** for instant local/offline mode, sign in, or connect a custom server from the top-right `⋮` menu.

### Option B: Build & Run from Source

Requires **Rust** (`edition = "2024"`), **Node.js 22+**, **pnpm 11+**, and **`libmpv-2`** (see [Installation & Platform Setup](#installation--platform-setup) for OS-specific packages).

```bash
git clone https://github.com/a209m/nuvioAir.git
cd nuvioAir
pnpm --dir apps/desktop-tauri/ui install --frozen-lockfile && pnpm --dir apps/desktop-tauri/ui run build
cargo run --release -p nuvio-desktop-tauri
```

Expected result: the native `nuvioAir` window opens, plays the Aero Wing intro animation, and lands directly on the Home screen.

---

## Installation & Platform Setup

### Windows x64

- Ensure `libmpv-2.dll` is placed alongside `nuvio-desktop-tauri.exe` (or built via [`scripts/libmpv/build-windows.sh`](scripts/libmpv/build-windows.sh)).
- For GNU toolchain builds (`x86_64-pc-windows-gnu`), add MSYS2 MinGW64 `bin` (for `windres.exe`) to `PATH`:

```powershell
$env:PATH = "C:\msys64\mingw64\bin;$env:PATH"
pnpm --dir apps/desktop-tauri/ui install --frozen-lockfile
pnpm --dir apps/desktop-tauri/ui run build
cargo +stable-x86_64-pc-windows-gnu build --release --target x86_64-pc-windows-gnu -p nuvio-desktop-tauri
```

### Linux x64 (Ubuntu / Debian)

Install system dependencies matching [`.github/workflows/ci-gates.yml`](.github/workflows/ci-gates.yml):

```bash
sudo apt-get update && sudo apt-get install -y \
  pkg-config libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev \
  librsvg2-dev libxdo-dev libx11-dev libxcomposite-dev libdbus-1-dev libsecret-1-dev \
  libudev-dev libasound2-dev libmpv-dev libmpv2 libssl-dev rpm zsync desktop-file-utils appstream
```

Build installers with Tauri CLI (`apps/desktop-tauri` working directory):

```bash
pnpm --dir apps/desktop-tauri/ui install --frozen-lockfile && pnpm --dir apps/desktop-tauri/ui run build
(cd apps/desktop-tauri && cargo tauri build --bundles deb,rpm,appimage)
```

For bundled AppImage `libmpv` builds, see [`scripts/libmpv/build-linux.sh`](scripts/libmpv/build-linux.sh).

### macOS (`arm64` / `x86_64`)

Install `libmpv` (or build trimmed single-arch `libmpv` + MoltenVK via [`scripts/libmpv/build-macos.sh`](scripts/libmpv/build-macos.sh)), then run:

```bash
pnpm --dir apps/desktop-tauri/ui install --frozen-lockfile && pnpm --dir apps/desktop-tauri/ui run build
(cd apps/desktop-tauri && cargo tauri build --bundles dmg)
```

See [Platform Support & Known Limitations](#platform-support--known-limitations) before relying on macOS or Linux native video embedding.

---

## Usage: CLI Flags & Deep Links

### CLI Flags

Parsed in [`apps/desktop-tauri/src/main.rs`](apps/desktop-tauri/src/main.rs#L79-L103):

```bash
# Auto-play a local file or media URL on launch
nuvio-desktop-tauri --play /path/to/video.mkv

# Emit startup benchmark JSON and exit cleanly after 3 seconds
nuvio-desktop-tauri --bench-startup --auto-exit-ms 3000
```

`--bench-startup` prints a single-line JSON report to stdout:

```json
{"event":"startup_bench","startup_ms":398.4,"os":"windows","arch":"x86_64","video_host":"same-hwnd","libmpv_loaded":true,"libmpv_api":"2.7","ram_tier":"high","demuxer_max_bytes_mib":150}
```

When `--auto-exit-ms` is set during active playback, a second `{"event":"player_bench","telemetry":{...}}` line is emitted before clean shutdown.

### Deep Links

Registered schemes in [`apps/desktop-tauri/tauri.conf.json`](apps/desktop-tauri/tauri.conf.json) and parsed in [`crates/nuvio-core/src/deeplink.rs`](crates/nuvio-core/src/deeplink.rs):

| Link Pattern | Action |
| :--- | :--- |
| `nuvio://movie/<id>` · `nuvio://series/<id>` | Open title details (`movie` or `series`) |
| `nuvio://meta/<type>/<id>` | Open title details by explicit media type |
| `nuvio://party/<code>` · `https://nuvio.tv/party/<code>` | Join a Watch Party room by code |
| `nuvio://downloads` | Navigate to Downloads |
| `stremio://<host>/manifest.json` | Open Addons install flow |

---

## Configuration & Account Modes

No Supabase URL or anon key is hardcoded in source. Choose one of three modes:

1. **Offline / Local Mode:** Click **Continue without an account** on Sign-In to keep profiles, library, and settings strictly local.
2. **Custom Server:** Open the top-right `⋮` server menu on Sign-In and connect to any `/.well-known/nuvio`-compatible server.
3. **Optional Local Config (gitignored):** Provide keys via process env vars or a `runtime.env` / `local.properties` file placed next to `nuvio-desktop-tauri.exe` or in the OS app data directory.

**Precedence:** process env vars > compile-time env vars > local `runtime.env` / `local.properties` (next to binary, then OS app data dir) > built-in default.

### OS Data, Cache & Legacy Migration Paths

Defined in [`crates/nuvio-core/src/paths.rs`](crates/nuvio-core/src/paths.rs). On first run, `nuvioAir` performs a one-shot **read-only** import from an existing `NuvioDesktop` directory when present.

| OS | App Data (`nuvio.db`, `vault.enc`, `runtime.env`) | Cache Dir | Legacy Import Source |
| :--- | :--- | :--- | :--- |
| **Windows** | `%APPDATA%\NuvioAir` | `%LOCALAPPDATA%\NuvioAir\Cache` | `%APPDATA%\Nuvio` |
| **macOS** | `~/Library/Application Support/NuvioAir` | `~/Library/Caches/NuvioAir` | `~/Library/Application Support/Nuvio` |
| **Linux** | `$XDG_CONFIG_HOME/nuvio-air` (`~/.config/nuvio-air`) | `$XDG_CACHE_HOME/nuvio-air` (`~/.cache/nuvio-air`) | `$XDG_CONFIG_HOME/nuvio` |

<details>
<summary><strong>Environment variables (all 13 supported keys)</strong></summary>

Verified against [`crates/nuvio-core/src/config.rs`](crates/nuvio-core/src/config.rs) and [`crates/nuvio-app/src/facade.rs`](crates/nuvio-app/src/facade.rs#L1031):

| Variable | Default | Purpose |
| :--- | :--- | :--- |
| `NUVIO_SUPABASE_URL` | `""` | Official/custom Supabase backend base URL |
| `NUVIO_SUPABASE_ANON_KEY` | `""` | Supabase publishable/anon key |
| `NUVIO_SUPABASE_FALLBACK_URL` | `""` | Optional secondary backend endpoint |
| `NUVIO_TMDB_API_KEY` | `""` | Default TMDB API key (per-profile override in Settings) |
| `NUVIO_MDBLIST_CLIENT_ID` | `""` | MDBList OAuth client ID |
| `NUVIO_IMDB_RATINGS_API_BASE_URL` | `""` | Optional IMDb ratings API endpoint |
| `NUVIO_TRAKT_CLIENT_ID` | `""` | Trakt OAuth client ID |
| `NUVIO_TRAKT_CLIENT_SECRET` | `""` | Trakt OAuth client secret |
| `NUVIO_TRAKT_REDIRECT_URI` | `nuvio://auth/trakt` | Trakt OAuth redirect URI |
| `NUVIO_SIMKL_CLIENT_ID` | `""` | Simkl OAuth client ID |
| `NUVIO_SIMKL_REDIRECT_URI` | `nuvio://auth/simkl` | Simkl OAuth redirect URI |
| `NUVIO_SIMKL_APP_NAME` | `nuvio` | Simkl client identifier |
| `NUVIO_SENTRY_DSN` | `""` | Crash-only sanitized Sentry DSN (reporting stays OFF unless enabled in Settings) |

</details>

---

## Architecture

Zero `tauri::*` or WebView imports exist inside `crates/*`. The shell binds `AppFacade` and `UiHost` in `apps/desktop-tauri`, keeping the entire core cleanly reusable.

```mermaid
flowchart LR
    UI["SolidJS UI (4 npm deps + CSS Modules)"] <-->|"Tauri IPC + custom protocols"| Shell["Tauri v2 Shell (apps/desktop-tauri)"]
    Shell <-->|"UiHost + AppFacade"| App["nuvio-app"]
    App --> Core["nuvio-core (SQLite WAL + Keyring + i18n)"]
    App --> Cloud["nuvio-cloud (Supabase + Sync + Watch Party)"]
    App --> Catalog["nuvio-catalog (Home, Details, Library, TMDB/MDBList)"]
    App --> Streams["nuvio-streams + nuvio-plugins (Addons, Debrid, QuickJS)"]
    App --> Media["nuvio-mpv + nuvio-autosync (libmpv + Silero VAD)"]
    App --> Packs["Lazy Packs (nuvio-p2p + nuvio-usenet)"]
    App --> OS["nuvio-os (Tray, Media Keys, Gamepad, Updater)"]
```

| Path | Responsibility |
| :--- | :--- |
| [`apps/desktop-tauri`](apps/desktop-tauri) | Thin Tauri v2 host, windowing, tray, custom protocols, and SolidJS UI (`ui/`) |
| [`crates/nuvio-app`](crates/nuvio-app) | `AppFacade`, `UiHost`, and `VideoSurfaceTarget` orchestration (zero shell deps) |
| [`crates/nuvio-core`](crates/nuvio-core) | Config, paths, SQLite WAL, OS keyring vault, legacy importer, SSRF guard, deep links, 31-locale i18n |
| [`crates/nuvio-cloud`](crates/nuvio-cloud) | 59-RPC Supabase client, Phoenix Realtime WS, auth/device-link/QR, 6 profiles + PIN, cloud sync |
| [`crates/nuvio-catalog`](crates/nuvio-catalog) | Home/Search/Details/Library/Collections/Calendar/Shuffle, TMDB, MDBList, SeriesGraph |
| [`crates/nuvio-streams`](crates/nuvio-streams) | Stremio addons, release parsers (GB/GiB), template DSL, auto-play selector, Debrid, media servers |
| [`crates/nuvio-plugins`](crates/nuvio-plugins) | Hardened `rquickjs` sandbox (memory/CPU/SSRF guards), `DomBridge`, WebCrypto/`CryptoJS` shims |
| [`crates/nuvio-mpv`](crates/nuvio-mpv) | Dynamic `libmpv` FFI, adaptive demuxer budgets, ClearKey/DASH flags, per-OS surface hosting |
| [`crates/nuvio-autosync`](crates/nuvio-autosync) | MKV EBML / MP4 `moov` AutoSync V2, headless PCM + pure-Rust Silero VAD v5 + `rustfft` Pearson |
| [`crates/nuvio-p2p`](crates/nuvio-p2p) | `P2pBackend` trait + lazy `nuvio_engine` v0.1.9 C ABI bindings (23 exports) |
| [`crates/nuvio-usenet`](crates/nuvio-usenet) | Verified lazy `nuvio-usenet` Go sidecar host, anti-XXE Newznab XML, NNTP tester/tuner |
| [`crates/nuvio-os`](crates/nuvio-os) | Media controls, keep-awake, Discord IPC, `gilrs` gamepad, `rodio` SFX, Ed25519 updater, Sentry, 7 icon colorways |

---

## Platform Support & Known Limitations

| Platform | CI Status | Runtime Status |
| :--- | :--- | :--- |
| **Windows x64** | Push CI + Release (`.msi` / `.exe`) | **Validated end-to-end** on Windows 11 (`same-hwnd` transparent WebView2 + DX11 `libmpv` HDR10) |
| **Linux x64** | Push CI + Release (`.deb` / `.rpm` / `.AppImage`) | Core & probe logic tested; native Wayland `wl_subsurface` / X11 XID surface capture + hardware validation still open |
| **macOS (`arm64` / `x64`)** | Manual dispatch (`include_macos`) | Core & MoltenVK option logic tested; native `NSView` sibling layering + `WKWebView` transparency + hardware validation still open |

**Known limitations & non-goals:**

- **No bundled content or keys** — `nuvioAir` does not host media, provide scrapers, or embed Supabase/TMDB/Trakt/Simkl credentials.
- **Unsigned releases by default** — Windows/macOS installers and Ed25519 `SHA256SUMS.txt.sig` / `packs-manifest.json.sig` are only signed when signing secrets are configured in [`.github/workflows/release.yml`](.github/workflows/release.yml).
- **Watch Party playback sync** — The player entry point, Start/Active drawer, `party_create`, `party_end`, and availability checks are wired; the continuous `libmpv` drift-sync loop inside `PlayerOverlay` is not yet wired.
- **Hardware-specific verification** — Windows RTX VSR/True HDR (`d3d11vpp`) requires a live NVIDIA RTX GPU for final visual confirmation.
- **OpenGL renderer toggle** — Saved locally in Settings; WebView2 currently picks the Windows graphics backend automatically.

---

## Documentation

- Architecture & parity roadmap: [`PLAN.md`](PLAN.md)
- Subsystem specifications (`a1`–`c2`): [`docs/specs/`](docs/specs/)
- Phase 0 benchmarks & Go/No-Go report: [`docs/phase0/go-no-go-report.md`](docs/phase0/go-no-go-report.md)
- Trimmed `libmpv` build notes: [`docs/phase0/libmpv-build-notes.md`](docs/phase0/libmpv-build-notes.md)
- Legal & upstream wire audit: [`docs/phase0/legal-and-preflight.md`](docs/phase0/legal-and-preflight.md)
- Build, hygiene, size-budget & signing scripts: [`scripts/`](scripts/)

---

## Contributing & Support

Bug reports, parity fixes, and docs improvements are welcome via [GitHub Issues](https://github.com/a209m/nuvioAir/issues) and pull requests. Before opening a PR, run the full check suite matching [`.github/workflows/ci-gates.yml`](.github/workflows/ci-gates.yml):

```bash
# UI checks
pnpm --dir apps/desktop-tauri/ui install --frozen-lockfile
pnpm --dir apps/desktop-tauri/ui run typecheck
pnpm --dir apps/desktop-tauri/ui run test:unit
pnpm --dir apps/desktop-tauri/ui run build

# Rust workspace tests
cargo test --workspace

# Hygiene, size-budget, and checksum self-tests
python3 scripts/ci/verify-release-hygiene.py
python3 scripts/ci/verify-release-hygiene.py --self-test
python3 scripts/size-budget-check.py --self-test
python3 scripts/ci/sign-checksums.py --self-test
```

Open an issue before large architectural changes so work stays aligned with [`PLAN.md`](PLAN.md).

---

## License & Acknowledgments

- **License:** [`GPL-3.0-or-later`](LICENSE) — see [`NOTICE`](NOTICE) and [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md) for bundled/optional component licenses.
- **GPLv3 Corresponding Source:** Custom trimmed `libmpv` (`0.41.0`) and FFmpeg (`8.0.4`) builds under [`scripts/libmpv/`](scripts/libmpv/) ship with Complete Corresponding Source metadata (`ccs-manifest.json`) alongside releases per GPL-3.0 Section 6.
- **Upstream Attribution:** Built independently for protocol and parity compatibility with [`NuvioMedia/NuvioDesktop`](https://github.com/NuvioMedia/NuvioDesktop) (`0.1.45-beta`, commit `1d282e566d35438e20906bf5e71ac8cabef03797`). See upstream proposal [`NuvioMedia/NuvioDesktop#1561`](https://github.com/NuvioMedia/NuvioDesktop/issues/1561).
