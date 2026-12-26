# Phase 0 Track A — Legal Audit (`P0-12`), Wire Identifier Audit (`P1-19`) & Asset Cleanup Inventory

> **Date:** 2026-12-25  
> **Reference Baseline:** `NuvioMedia/NuvioDesktop` tag `0.1.45-beta` (commit `1d282e566d35438e20906bf5e71ac8cabef03797`, `VERSION_CODE=45`, GPL-3.0)  
> **Scope:** Read-only inspection of `NuvioMedia` public GitHub repos, `nuvio-engine-jvm-0.1.9.jar`, `nuvio-engine-windows-x86_64-0.1.9.zip`, `NuvioMedia/self-host`, `https://api.nuvio.tv/.well-known/nuvio`, and `librqbit` v9.1.0 (`crates.io` + `ikatson/rqbit`). No accounts created; no write requests sent.

---

## 1. Executive Verdicts

| Gate | Verdict | Action for NuvioAir |
| :--- | :--- | :--- |
| **P0-12 (`nuvio_engine` Legal)** | **Redistributable (GPL-3.0-or-later)** — *conditional on bundling notices + CCS* | Keep `nuvio_engine` v0.1.9 as primary backend behind `P2pBackend` (lazy on-demand pack). Ship all 8 license/notice files inside the pack and app `licenses/` dir; split macOS universal dylib per arch. |
| **P0-12 Fallback (`librqbit` v9.1.0)** | **Apache-2.0 (GPLv3-compatible), parity gaps remain** | Retain strictly as contingency fallback. BTv2 (BEP-52) piece layers and MSE/PE encryption are still open upstream. |
| **P1-19 (`"desktop"` Wire IDs)** | **Mixed — 2 fields already/safe `"desktop"`, 4 fields MUST preserve legacy strings** | Lock exact constants in one typed `wire_compat` module + golden contract tests (see §3). |
| **Asset Cleanup Inventory** | **Reconciled from `b2` §1.1–1.2 & §3.3** | Enforce via `scripts/size-budget-check.py --assets-dir` & `--check-icns` in CI (target `14.23 MB` -> `~3.0–3.6 MB` raw). |

---

## 2. P0-12 — Legal Audit: `nuvio_engine` & Fallback Evaluation

### 2.1 Primary-Source Evidence

Prior spec `b2` §1.3 & §3.1 flagged `nuvio_engine` because its wrapper license was absent from `NuvioDesktop/composeApp/src/desktopMain/resources/licenses/` and `composeApp/libs/nuvio-engine-jvm-0.1.9.jar`. Live org inspection resolves that gap:

1. **`NuvioMedia` GitHub org (14 public repos):**
   - `NuvioMedia/nuvio-engine` — **GPL-3.0** (`SPDX: GPL-3.0`, README states *"GNU General Public License v3.0 or later"*, pushed `2026-12-14T23:05:17Z`).
   - `NuvioMedia/nuvio-usenet-engine` — **GPL-3.0** (pushed `2026-12-14T18:11:55Z`).
   - `NuvioMedia/NuvioDesktop` — **GPL-3.0** (pushed `2026-12-23T03:46:14Z`).
   - `NuvioMedia/MPVKit` — **LGPL-3.0**.
   - `NuvioMedia/self-host` — **Apache-2.0**.
   - `NuvioMedia/speech-models` — **Apache-2.0**.
2. **`NuvioDesktop 0.1.45-beta` (`1d282e56...`) missing vendored notices (root cause of original P0-12 flag):**
   - `composeApp/src/desktopMain/resources/licenses/` contains only `react-native-jelly-tabs.txt` (`1,223 B`, MIT).
   - `composeApp/src/commonMain/composeResources/files/licenses/` contains only `audio_sync_NOTICE.md` (`13,765 B`, Silero VAD MIT + `sherpa-onnx` v1.13.8 & Zipformer Apache-2.0).
   - `native/usenet/licenses/` contains 24 files incl. `Usenet-engine-GPL-3.0.txt` (`35,148 B`) and `Usenet-engine-NOTICE.md` (`3,265 B`).
   - `composeApp/libs/nuvio-engine-jvm-0.1.9.jar` (`112,032 B`): `META-INF/` contains only `MANIFEST.MF` (`96 B`, `Implementation-Title: Nuvio Engine JVM`, `Implementation-Version: 0.1.9`) and `nuvio-engine-jvm.kotlin_module` (`74 B`) — **zero license or notice files inside the JAR**.
3. **`NuvioMedia/nuvio-engine` tag `v0.1.9` (`735b8918a449a7882c8605cf69f1221fdb4e6d54`, published `2026-12-14T23:05:39Z`):**
   - `LICENSE` (`35,148 B`): byte-identical to `NuvioDesktop/LICENSE` (**GPL-3.0**; README explicitly grants **GPL-3.0-or-later**).
   - `THIRD_PARTY_NOTICES.md` (`3,033 B`) + `cmake/Dependencies.cmake` pin all dependencies and SHA-256 hashes.
   - `nuvio-engine-windows-x86_64-0.1.9.zip` (`4,094,645 B` / `3.90 MiB` compressed; `bin/nuvio_engine.dll` = `11,903,488 B` / `11.35 MiB`, exact match to `b2` §1.3) **already bundles all 8 license files** under `licenses/`:
     - `NUVIO-ENGINE-LICENSE.txt` (`35,148 B`, GPL-3.0-or-later)
     - `THIRD_PARTY_NOTICES.md` (`3,033 B`)
     - `LIBTORRENT-COPYING.txt` (`1,524 B`, BSD-3-Clause) + `LIBTORRENT-LICENSE.txt` (`9,082 B`)
     - `TRY_SIGNAL-LICENSE.txt` (`1,513 B`, BSD-3-Clause, Arvid Norberg)
     - `BOOST-LICENSE_1_0.txt` (`1,338 B`, Boost Software License 1.0)
     - `OPENSSL-LICENSE.txt` (`10,175 B`, Apache-2.0)
     - `LLVM-MINGW-LICENSE.txt` (`15,141 B`, Windows release consolidated LLVM/UCRT terms)
   - Other `v0.1.9` release archives: `nuvio-engine-linux-x86_64-0.1.9.tar.gz` (`4.58 MiB`), `nuvio-engine-macos-universal-0.1.9.zip` (`6.86 MiB` — universal fat binary; **must `lipo`-split per arch** for single-arch DMGs).
4. **C ABI Export Count Reconciliation (`23`, superseding `b2` `26`):**
   - `include/nuvio_engine/nuvio_engine.h` (`NUVIO_ENGINE_API_VERSION 3U`), `cmake/nuvio-engine-windows.def`, and `cmake/nuvio-engine-apple.exports` each declare **exactly 23** `nuvio_engine_*` exports (`linux.map` uses wildcard `nuvio_engine_*`).
   - `nuvio-engine-jvm-0.1.9.jar` references those same 23 C symbols (the 24th regex match `nuvio_engine_jvm` is the `.kotlin_module` filename).

### 2.2 Dependency & License Compatibility Matrix

| Component | Version / Pin | License | GPL-3.0 Compatible? | Shipping Requirement |
| :--- | :--- | :--- | :--- | :--- |
| `nuvio-engine` wrapper | `v0.1.9` (`735b8918...`) | GPL-3.0-or-later | **Yes** (same) | Bundle `NUVIO-ENGINE-LICENSE.txt` + `THIRD_PARTY_NOTICES.md`; provide CCS / source link |
| `libtorrent` (+ `try_signal`) | `2.0.12` (`740a0b9a...`) | BSD-3-Clause | **Yes** | Bundle `LIBTORRENT-COPYING.txt`, `LIBTORRENT-LICENSE.txt`, `TRY_SIGNAL-LICENSE.txt` |
| `Boost` headers | `1.86.0` | BSL-1.0 | **Yes** | Bundle `BOOST-LICENSE_1_0.txt` |
| `OpenSSL` (static in `nuvio-engine`) | `3.5.7` LTS | Apache-2.0 | **Yes (GPLv3 ONLY)** | Bundle `OPENSSL-LICENSE.txt`. **Incompatible with GPLv2-only** — combined FFmpeg/`libmpv` MUST use `--enable-gpl --enable-version3` |
| `llvm-mingw` runtime (Win only) | `20260407` / LLVM `22.1.3` | LLVM Apache-2.0 w/ exception + UCRT | **Yes** | Bundle `LLVM-MINGW-LICENSE.txt` in Windows lazy P2P pack |
| `Text::Template` | `1.61` | Perl 5 (GPL / Artistic) | N/A (build-only) | Not linked or packaged |
| `nuvio-usenet` (lazy sidecar) | `usenet-desktop-7aa1cabcf859a259` | GPL-3.0 | **Yes** | Bundle `Usenet-engine-GPL-3.0.txt`, `Usenet-engine-NOTICE.md` + 22 Go dep licenses |
| `libmpv` + FFmpeg (core) | Custom trimmed | GPL-3.0 (`--enable-gpl --enable-version3`, no `--enable-nonfree`) | **Yes** | Publish Complete Corresponding Source tarball per release + license text |
| `sherpa-onnx` + Zipformer int8 (lazy) | `v1.13.8` / `gigaspeech-2023-12-12-ort-v1` | Apache-2.0 | **Yes** | Bundle `audio_sync_NOTICE.md` (covers Silero VAD MIT + `sherpa-onnx`/model Apache-2.0) |
| `react-native-jelly-tabs` (port) | `f93c79ce...` | MIT | **Yes** | Bundle `react-native-jelly-tabs.txt` |

### 2.3 Formal P0-12 Determination

**Determination: `Redistributable` (GPL-3.0-or-later) — Conditional.**
1. Source code and explicit GPL-3.0-or-later licensing for `nuvio_engine` **exist publicly** at `NuvioMedia/nuvio-engine`, and upstream release archives (`v0.1.9`) include all 8 required notice files.
2. **NuvioAir distribution rule (Ratified Lazy P2P):** Download `nuvio_engine` on first P2P opt-in (Ed25519 + SHA-256 verified), split macOS universal dylib to single-arch, and install all 8 `licenses/*` files alongside the binary + expose them in Settings → About → Licenses & Attributions.
3. **Hard GPLv3 rule:** Never combine OpenSSL 3.5.7 (Apache-2.0) or `librqbit` (Apache-2.0) with a GPLv2-only `libmpv`/FFmpeg build; always pass `--enable-gpl --enable-version3` and omit `--enable-nonfree`.
4. **Build-info note:** `nuvio-engine` uses 17 libtorrent patches (`cmake/patches/libtorrent-2.0.12-*.patch`); `THIRD_PARTY_NOTICES.md` notes they stay BSD-3-Clause, and publishing the pinned commit `735b8918...` satisfies GPL-3.0 CCS obligations if redistributing unmodified `v0.1.9`.

### 2.4 Contingency Fallback Evaluation: `librqbit`

Evaluated directly against `crates.io` API and `ikatson/rqbit` tag `v9.1.0` (`2026-10-29`):

| Criterion | `librqbit` v9.1.0 Finding | Assessment vs `nuvio_engine` v0.1.9 |
| :--- | :--- | :--- |
| **Version / Activity** | `9.1.0` stable (`2026-10-29T20:05:38Z`), `306,642` downloads, Rust 2024 edition | Active, mature Rust crate |
| **License / GPL-3.0** | `Apache-2.0` (`LICENSE` verified); optional `rust-tls` feature avoids native OpenSSL | **GPLv3-compatible** (still incompatible with GPLv2-only) |
| **BTv1 / BTv2 / Hybrid** | BTv1 complete (BEP-3/5/7/9/10/11/12/14/15/20/23/27/29/32/47/53); `#701` fixed `.pad/<length>` duplicate names in hybrid metainfo; `#72` closed for v2 magnet parsing. **Full BEP-52 piece-layer verification & v2-only/hybrid support still open** (`#748`, `#554`, `#70`, `#546`) | **Regression** vs `libtorrent 2.0.12` native hybrid v1/v2 |
| **MSE / PE Encryption** | **Not implemented** (`#633`, `#617` open) | **Regression** on ISP-throttled swarms |
| **HTTP 206 Range Streaming** | **Supported** (`crates/librqbit/src/http_api/handlers/streaming.rs`): `Accept-Ranges: bytes`, `206 Partial Content`, `416 Range Not Satisfiable`, `Content-Range`, DLNA headers, `AsyncSeek` on `FileStream`, `PER_STREAM_BUF_DEFAULT = 32 MiB` lookahead, `64 KiB` `ReaderStream` | Good sequential streaming; needs 4K remux seek benchmarking |
| **Memory & Disk Bounds** | Disk via `storage/filesystem/` (sparse support). `InMemoryExampleStorage` is an unbounded `RwLock<HashMap<ValidPieceIndex, InMemoryPiece>>` example — **no built-in bounded ring/LRU RAM storage or `reclaimDiskCache`**. Includes `disable-upload` Cargo feature | Custom `TorrentStorage` impl required for bounded Memory mode |
| **Lazy Pack Size** | ~4–6 MiB raw (~1.8–2.5 MiB gz), single Rust toolchain | Smaller than `nuvio_engine` (~11.35 MiB raw / 3.90 MiB zip Win) |

**Recommendation:** Keep **`nuvio_engine` v0.1.9** as the primary lazy-downloaded `P2pBackend` (full BTv2, MSE/PE, `Memory`/`Disk` cache eviction, playback-aware piece patches). Treat **`librqbit` v9.1.0** strictly as a contingency backend behind `P2pBackend` if upstream `nuvio-engine` breaks or becomes unmaintained.

---

## 3. P1-19 — Upstream `"desktop"` Identifier Wire-Compatibility Audit

### 3.1 Sources & Honesty Boundary

- **Client sources (`NuvioDesktop 0.1.45-beta`, `1d282e56...`):** `DeviceLinkAuthRepository.kt`, `SyncClientIdentity.kt`, `SyncPlatform.kt`, `ProfileSettingsSync.kt`, `MdbListScrobbleService.kt`, `DeviceSessionRegistration.kt` + `.desktop.kt`, `ServerDiscovery.kt`.
- **Public backend source (`NuvioMedia/self-host`, Apache-2.0, pushed `2026-10-16`):** `database/migrations/00000000000000_baseline.sql`, `00000000000009_guard_profile_settings_writes.sql`, `00000000000011_hosted_sync_updates.sql`, `volumes/functions/tv-logins-exchange/index.ts`.
- **Public discovery check (read-only GET):** `https://api.nuvio.tv/.well-known/nuvio` returned `HTTP 200` (`version: 1`, `service: "nuvio"`, `self_hosted: true`, `backend_url: "https://api.nuvio.tv"`, `capabilities: { email_password_auth: true, tv_login: true, watch_party: true }`; `publishable_key` omitted here).
- **Honesty boundary:** `NuvioMedia/self-host` may lag closed hosted `api.nuvio.tv` migrations and `/link` web UI, and `api.mdblist.com` is closed-source. No write requests were sent to either service.

### 3.2 Definitive Wire-Compatibility Matrix

| RPC / Endpoint | Field | `0.1.45-beta` Value | `self-host` DB / Check Evidence | Hosted / 3rd-Party Status | **NuvioAir Value (Locked)** |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `sync_pull_profile_settings_blob` / `sync_push_profile_settings_blob` | `p_platform` | **`"desktop"`** (`SyncPlatform.kt:4`, `ProfileSettingsSync.kt:86-87`) | `profile_settings_blobs.platform text NOT NULL DEFAULT 'tv'`; `UNIQUE (user_id, profile_id, platform)`; **no CHECK enum**. Trigger `normalize_tv_subtitle_colors` fires only `WHEN (NEW.platform = 'tv')`. | Already in production from `NuvioDesktop` | **`"desktop"`** |
| `sync_pull_home_catalog_settings` / `sync_push_home_catalog_settings` | `p_platform` | **`"home_catalog_shared"`** (`SyncPlatform.kt:5`) | Keyed directly by `platform = p_platform`; no CHECK enum. | Already in production | **`"home_catalog_shared"`** *(MUST preserve)* |
| `register_current_device` | `p_client_name` | **`"Nuvio Desktop"`** (`DeviceSessionRegistration.desktop.kt:21`) | **STRICT CHECK (`user_session_devices_official_client` + RPC guard):** ONLY `'Nuvio Web'`, `'Nuvio Mobile'`, `'Nuvio TV'`, `'Nuvio Desktop'`. Any other value (incl. `'Nuvio Air'`) raises `SQLSTATE 22023 'Unsupported Nuvio client'`. | Enforced server-side | **`"Nuvio Desktop"`** *(MUST preserve)* |
| `register_current_device` | `p_platform` | `"<os.name> <os.version>"` (`DeviceSessionRegistration.desktop.kt:16-23`) | Free-form text, `CHECK (char_length(platform) <= 80)`, defaults to `'Unknown'`. | Already in production | **OS string** (e.g. `"Windows 11"`, `"macOS 15"`, `"Linux 6.x"`, capped 80 chars) |
| `register_current_device` + all `sync_*` RPCs | `p_installation_id` / `p_origin_client_id` | **`"nuvio-mobile-<32 [a-z0-9]>"`** (`SyncClientIdentity.kt:8`, 45 chars) | `sync_set_origin_client_id`: trims/truncates to `96` chars (no prefix check). `register_current_device`: `16..96` chars, regex `^[A-Za-z0-9_-]+$` (no prefix check). | Prefix migration would churn `user_session_devices` `(user_id, installation_id)` and could break hosted prefix heuristics | **`"nuvio-mobile-"`** *(preserve for wire parity & migrated IDs)* |
| `start_device_login_session` | `p_device_type` | **`"mobile"`** (`DeviceLinkAuthRepository.kt:110`, hardcoded in `commonMain`) | `sh-hosted.sql:1317,1360`: `text DEFAULT 'device'`, `left(coalesce(nullif(lower(trim(p_device_type)), ''), 'device'), 32)`; **no CHECK enum**. Returned to web `/link` via `get_device_login_session` / `approve_device_login`. | **Unverified on hosted `nuvio.tv/link` UI** (how `/link` renders/icons `"desktop"` vs `"mobile"` unknown without live session) | **`"mobile"`** *(safe default until hosted `/link` confirms `"desktop"`)* |
| `POST https://api.mdblist.com/v2/scrobble/{start\|pause\|stop}` | `app_name` | **`"NuvioMobile"`** (`MdbListScrobbleService.kt:76-80`) | N/A (external API) | Closed-source 3rd-party API; write probe prohibited | **`"NuvioMobile"`** *(MUST preserve unless MDBList confirms `"NuvioDesktop"`/`"NuvioAir"`)* |
| `GET <server>/.well-known/nuvio` | `User-Agent` | `"Mobile/<version>"` (`ServerDiscovery.kt:163`) | N/A (HTTP header) | Separate from `AppUserAgent` (`NuvioDesktop/0.1.45-beta`) | Keep `"NuvioDesktop/<version>"` (or configurable fallback) — flag for self-host parity check |

### 3.3 NuvioAir Guard Mechanism

1. Define all locked wire strings in **one** module (`crates/nuvio-cloud/src/wire_compat.rs`) with inline comments citing `self-host` constraints and `P1-19` — forbid ad-hoc string literals across call sites.
2. Add offline golden contract tests asserting serialized JSON contains:
   - `p_platform == "desktop"` for `ProfileSettingsSync` and `"home_catalog_shared"` for `HomeCatalogSettingsSync`
   - `p_client_name == "Nuvio Desktop"` (never `"NuvioAir"`)
   - `p_device_type == "mobile"` (behind a single constant ready to flip to `"desktop"` once hosted `/link` confirms)
   - `p_origin_client_id` matches `^nuvio-mobile-[a-z0-9]{32}$` (length `45`, valid under `16..96` `^[A-Za-z0-9_-]+$`)
   - MDBList scrobble `app_name == "NuvioMobile"`
3. Preserve legacy `installation_id` verbatim when importing from `.properties` (`nuvio_sync_client_identity.properties`) so existing devices do not orphan sessions.

---

## 4. Asset Cleanup Inventory Summary (Reconciled from `b2` §1.1–1.2 & §3.3)

Reference measured totals: **`12,375,596 B` (`11.80 MiB`, 376 files)** in `composeResources` + **`1,850,867 B` (`1.77 MiB`, 31 files)** in `desktopMain/resources` = **`14,226,463 B` (`13.57 MiB` raw / `5.32 MB` gz)**. Target: **`~3.0–3.6 MB` raw (`~1.5–1.9 MB` gz)** — **~75% reduction** with 100% visual & 31-locale parity.

| Action | Asset(s) | Measured Raw Bytes Saved | Rationale / Enforcement |
| :--- | :--- | ---: | :--- |
| **Delete drifted locale aliases** | `values-iw/` (8 XMLs, 80 strings behind `values-he`), `values-in/` (2 XMLs, dup of `values-id`) | `407,914 B` | Resolve `iw -> he` and `in -> id` in code; **CI-forbidden** |
| **Delete dead drawables/SVGs** | `drawable/compose-multiplatform.xml` (`1,493 B`), `drawable/trailer_play_button.svg` (`1,811 B`), `drawable/app_logo_wordmark.png` (`52,070 B`), `drawable/sidebar_home.xml` (`2,239 B`), `drawable/sidebar_settings.xml` (`2,661 B`) | `60,274 B` | 0 Kotlin refs; **CI-forbidden** |
| **Deduplicate icon PNGs** | 6× `app_icon_*_transparent.png` dup across resource roots + 3rd copy `nuvio-app-icon-transparent.png` | `282,158 B` | Single source of truth; **CI-forbidden** via SHA-256 check |
| **Fix corrupt `.icns` + missing `gold`** | All 6 colorway `app-icon-*-transparent.icns` (corrupt LE lengths inside BE header) + missing `gold` `.png`/`.icns` | N/A (bugfix `P1-02`) | Regenerate all 7 valid big-endian `.icns`/`.ico`/`.png`; **CI-enforced** via `--check-icns` |
| **Collapse Lottie splash variants** | 6 of 7 `files/splash_*.json` (identical 12-layer `1536×1536` 60fps geometry) | `~1,148,968 B` | Keep 1 template `splash.json` tinted dynamically per colorway (destroy post-intro) |
| **Drop Android DPI buckets** | `drawable-{mdpi,hdpi,xhdpi,xxhdpi}/` (52 of 65 rating badge PNGs) | `100,523 B` (+ vectorize remaining 13 -> `~20 KB`) | Use 13 crisp SVGs or single `@3x` WebP |
| **Vectorize/WebP wordmarks & icons** | 7× `app_logo_wordmark_*.png`, 14× `256×256` app icons, `launch_symbol.png`, `jellyfin_logo.png`, `introdb_favicon.png` | `~550–650 KB` | Recolored SVG wordmark + lossless/q90 WebP icons |
| **Compile 31 locales** | Remaining 31 `values*` dirs (incl. `values-ta` merged from 32 fragmented XMLs) | `~6.5–7.5 MB` raw | Compact binary/brotli table; zero startup XML parsing or `runBlocking` |
| **Keep / Lazy / Minify** | `jetbrains_sans_{regular,semibold,bold}.ttf` (`265 KB` -> `.woff2` `~150 KB` for WebView); `silero_vad_v5_16k.bin` (`487 KB` raw / `456 KB` gz); `player-ui/` (`355 KB` -> `~160 KB` minified); `controller/audio/*.wav` (`18 KB`) | `~310 KB` | Retain for 1:1 visual, AudioSync & SFX parity |
| **Drop dead repo stubs** | `WasmBridge.kt` (stub); `store.json` / `store-beta.json` (iOS AltStore feeds, not plugins) | N/A | Do not port |

---

## 5. Automated CI Gate: `scripts/size-budget-check.py`

Pure Python 3 stdlib (zero third-party deps). Enforces ratified `PLAN.md` budgets (decimal `MB = 1,000,000 B`, stricter than MiB) and hygiene checks:

| Flag | Purpose |
| :--- | :--- |
| `--installer <path> --platform <...> --p2p <lazy\|bundled>` | Ratified `lazy` (default): `win-x64 <= 34 MB`, `mac-arm64/mac-x64 <= 32 MB`, `linux-deb/linux-rpm <= 20 MB`, `linux-appimage/linux-flatpak <= 55 MB`. `bundled`: `win-x64 <= 44 MB`, `mac-arm64/mac-x64 <= 40 MB` (*derived Linux bundled: `linux-deb/rpm <= 30 MB`, `linux-appimage/flatpak <= 65 MB`*). |
| `--assets-dir <dir>` | Fails on any duplicate SHA-256 hash or forbidden asset (`compose-multiplatform.xml`, `trailer_play_button.svg`, `app_logo_wordmark.png`, `sidebar_home.xml`, `sidebar_settings.xml`, `values-iw`, `values-in`). |
| `--check-icns <path>` | Validates `b'icns'` magic, big-endian total length == file size, and sequential 4-byte printable ASCII chunk type + big-endian length summing cleanly (explicitly flags LE-corrupt lengths). |
| `--check-macho <path>` | Recursively scans files for fat Mach-O magics (`0xCAFEBABE`, `0xBEBAFECA`, `0xCAFEBABF`, `0xBFBAFECA`) with `1 <= nfat_arch <= 20` heuristic to distinguish Java `.class` files. |
| `--check-licenses <dir>` | Verifies non-empty GPL-3.0, third-party notice, `libmpv`/FFmpeg, OpenSSL, `libtorrent`, and Boost license notices exist. |
| `--self-test` | Runs synthetic positive and negative assertions across all 5 checks in a temp dir. |

```sh
python scripts/size-budget-check.py --self-test
```
