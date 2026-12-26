# Third-Party Licenses & Attributions

NuvioAir is licensed under **GPL-3.0-or-later**. See [NOTICE](NOTICE) for the
upstream attribution statement and GPLv3 Complete Corresponding Source (CCS)
written offer.

> **Compatibility invariant:** Combined builds bundling `OpenSSL 3.5.7`
> (`Apache-2.0`) or optional `nuvio_engine` / `nuvio-usenet` packs MUST compile
> FFmpeg/`libmpv` with `--enable-gpl --enable-version3` and MUST NEVER enable
> `--enable-nonfree`. Apache-2.0 is compatible with GPL-3.0, **not** GPL-2.0-only.

---

## 1. Upstream Attribution

| Project | Baseline Pin | License | Source |
| :--- | :--- | :--- | :--- |
| **NuvioDesktop** | `0.1.45-beta` (`1d282e566d35438e20906bf5e71ac8cabef03797`) | `GPL-3.0` | https://github.com/NuvioMedia/NuvioDesktop |

---

## 2. Core Media Engine (`libmpv` + FFmpeg Trimmed GPLv3 Build)

Versions pinned in `scripts/libmpv/common-ffmpeg-flags.sh`. Per-release tarball
SHA-256 digests are emitted into `ccs-manifest.json` and attached to releases.

| Component | Pinned Version | License | Notes |
| :--- | :--- | :--- | :--- |
| **FFmpeg** | `8.0.4` | `GPL-3.0-or-later` | Playback-only configure flags: `--enable-gpl --enable-version3`, no `--enable-nonfree`. |
| **libmpv** (`mpv`) | `0.41.0` | `GPL-2.0-or-later` | Combined output distributed as `GPL-3.0-or-later`; `cplayer`/Lua/JS disabled. |
| **libplacebo** | `7.360.1` | `LGPL-2.1-or-later` | HDR tone mapping and `vo=gpu-next` renderer (DX11/Vulkan/OpenGL). |
| **libass** | `0.17.5` | `ISC` | DirectWrite (Win), CoreText (macOS), Fontconfig (Linux). |
| **dav1d** | `1.5.5` | `BSD-2-Clause` | Software AV1 decoder. |
| **OpenSSL** | `3.5.7` | `Apache-2.0` | Static `-fvisibility=hidden` on macOS & Linux bundles (Windows uses SChannel). |
| **glslang** | `15.2.0` | `BSD-3-Clause AND Apache-2.0` | Shader compiler (default leg). |
| **shaderc** | `2025.1` | `Apache-2.0` | Optional benchmark shader compiler leg. |
| **SPIRV-Cross** | `vulkan-sdk-1.4.304.0` | `Apache-2.0` | Shader translation dependency of `libplacebo`. |
| **MoltenVK** | `1.3.0` | `Apache-2.0` | Vulkan-on-Metal ICD (macOS single-arch dylib only). |
| **libxml2** | `2.13.6` | `MIT` | DASH MPD manifest parsing. |
| **FreeType / FriBidi / HarfBuzz / libunibreak** | `2.13.3` / `1.0.16` / `10.4.0` / `6.1` | `FTL` / `LGPL-2.1-or-later` / `MIT` / `Zlib` | Subtitle shaping and BiDi layout (`libass`). |
| **zlib / bzip2 / libiconv** | `1.3.1` / `1.0.8` / `1.18` | `Zlib` / `bzip2-1.0.6` / `LGPL-2.1-or-later` | Container decompression and text encoding. |
| **nv-codec-headers** | `12.2.72.0` | `MIT` | Linux NVDEC / optional Windows NVDEC headers. |
| **glad / fast_float** | `2.0.8` / `6.1.6` | `MIT` / `Apache-2.0 OR MIT` | Bundled `libplacebo` `3rdparty/` submodules. |

**Source offer (GPLv3 §6):** Every public release attaches `ccs-manifest.json`
and corresponding build scripts (`scripts/libmpv/*.sh`). Complete corresponding
source tarballs remain available for at least three (3) years from release via
https://github.com/a209m/nuvioAir/releases.

---

## 3. Optional Lazy On-Demand Packs (Ed25519 + SHA-256 Verified)

These components are **not** bundled into the core installer by default; each
pack includes its own `licenses/` directory alongside the downloaded binary.

| Component | Version / Pin | License | Required Bundled Notices |
| :--- | :--- | :--- | :--- |
| **`nuvio_engine`** (P2P / libtorrent) | `v0.1.9` (`735b8918a449a7882c8605cf69f1221fdb4e6d54`) | `GPL-3.0-or-later` | `NUVIO-ENGINE-LICENSE.txt`, `THIRD_PARTY_NOTICES.md` |
| ↳ `libtorrent` | `2.0.12` (`740a0b9a...`) | `BSD-3-Clause` | `LIBTORRENT-COPYING.txt`, `LIBTORRENT-LICENSE.txt` |
| ↳ `try_signal` | Bundled w/ `nuvio_engine` | `BSD-3-Clause` | `TRY_SIGNAL-LICENSE.txt` (Arvid Norberg) |
| ↳ `Boost` headers | `1.86.0` | `BSL-1.0` | `BOOST-LICENSE_1_0.txt` |
| ↳ `OpenSSL` (static) | `3.5.7` | `Apache-2.0` | `OPENSSL-LICENSE.txt` |
| ↳ `llvm-mingw` runtime (Win only) | `20260407` / LLVM `22.1.3` | `Apache-2.0 WITH LLVM-exception` + UCRT | `LLVM-MINGW-LICENSE.txt` |
| **`nuvio-usenet`** sidecar | `usenet-desktop-7aa1cabcf859a259` | `GPL-3.0` | `Usenet-engine-GPL-3.0.txt`, `Usenet-engine-NOTICE.md`, plus Go transitive dep licenses |
| **`sherpa-onnx`** + Zipformer int8 ORT | `v1.13.8` / `gigaspeech-2023-12-12-ort-v1` | `Apache-2.0` | `audio_sync_NOTICE.md` (macOS packs strictly single-arch) |

Upstream sources:
- `https://github.com/NuvioMedia/nuvio-engine` (`GPL-3.0-or-later`)
- `https://github.com/NuvioMedia/nuvio-usenet-engine` (`GPL-3.0`)
- `https://github.com/NuvioMedia/speech-models` (`Apache-2.0`)
- `https://github.com/k2-fsa/sherpa-onnx` (`Apache-2.0`)

---

## 4. Core Native, AudioSync & Rust Dependencies

| Component | License | Role |
| :--- | :--- | :--- |
| **`silero_vad_v5_16k.bin`** (Silero VAD v5) | `MIT` | Pure-Rust speech activity detector weights (`487 KB`, AudioSync). |
| **`rquickjs`** / **`quickjs-ng`** | `MIT` | Sandboxed QuickJS runtime for provider scraper plugins. |
| **`rustls`** | `Apache-2.0 OR ISC OR MIT` | Pure-Rust TLS stack (`reqwest`, `tokio-rustls`, `tokio-tungstenite`). |
| **`ring`** | `ISC` (+ legacy OpenSSL portions) | Cryptographic backend for `rustls` (zero `aws-lc-rs` / `openssl-sys`). |
| **`SQLite`** (via `rusqlite` `bundled`) | `Public Domain` | Embedded WAL database for local settings/cache/history. |
| **`Tauri`** (`v2`) | `MIT OR Apache-2.0` | Desktop WebView shell, custom protocols, tray, deep-link, single-instance. |
| **`ed25519-dalek`** | `BSD-3-Clause` | Auto-updater and lazy pack detached signature verification (`P0-03`). |
| **`rustfft`** | `MIT OR Apache-2.0` | AudioSync Layer 1 masked Pearson FFT cross-correlation. |
| **`tokio` / `serde` / `reqwest` / `quick-xml` / `scraper` / `regex` / `fancy-regex`** | `MIT` / `Apache-2.0` | Async runtime, serialization, HTTP, anti-XXE XML, DOM, regex. |
| **`zbus`** (Linux) | `MIT` | MPRIS2 media controls (`P1-06`) and keep-awake D-Bus integration. |
| **`windows` / `windows-sys` / `webview2-com`** (Windows) | `MIT OR Apache-2.0` | Win32 window chrome, URI handlers, SMTC, WebView2 integration. |

---

## 5. Frontend UI, Fonts & Design Attributions

`apps/desktop-tauri/ui/package.json` enforces strictly **4** runtime packages:

| Component | License | Role |
| :--- | :--- | :--- |
| **`SolidJS`** (`solid-js`) | `MIT` | Reactive UI runtime. |
| **`@tauri-apps/api`** | `MIT OR Apache-2.0` | Typed IPC bridge between UI and Tauri shell. |
| **`@tanstack/solid-virtual`** | `MIT` | Virtualized catalog/grid scrolling. |
| **`lottie-web`** | `MIT` | Colorway launch splash animation. |
| **JetBrains Sans** | `SIL OFL 1.1` | Bundled UI typeface. |
| **`react-native-jelly-tabs`** (adapted behavior) | `MIT` | Navigation pill/tab motion reference (from `NuvioDesktop` `licenses/`). |

---

## 6. Key License Texts Summary

### MIT License (applies to `silero_vad_v5_16k.bin`, `rquickjs`, `SolidJS`, `@tanstack/solid-virtual`, `lottie-web`, and MIT-licensed crates)

Permission is hereby granted, free of charge, to any person obtaining a copy of
this software and associated documentation files (the "Software"), to deal in
the Software without restriction, including without limitation the rights to
use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies
of the Software, and to permit persons to whom the Software is furnished to do
so, subject to the following conditions: the above copyright notice and this
permission notice shall be included in all copies or substantial portions of
the Software. THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND.

### Apache License, Version 2.0 (applies to `OpenSSL 3.5.7`, `sherpa-onnx`, Zipformer model, `MoltenVK`, `shaderc`, `SPIRV-Cross`, and dual-licensed Apache-2.0 crates)

Licensed under the Apache License, Version 2.0 (the "License"); you may not use
these components except in compliance with the License. Full text:
https://www.apache.org/licenses/LICENSE-2.0

### GNU General Public License, Version 3 (applies to NuvioAir, `FFmpeg 8.0.4` + `libmpv 0.41.0` combined build, `nuvio_engine v0.1.9`, and `nuvio-usenet`)

Full text: https://www.gnu.org/licenses/gpl-3.0.txt

### Public Domain Dedication (SQLite)

SQLite source code is dedicated to the public domain by its authors:
https://www.sqlite.org/copyright.html

### BSD-3-Clause & Boost Software License 1.0

- `libtorrent 2.0.12` / `try_signal` / `ed25519-dalek` / `glslang`: https://opensource.org/license/bsd-3-clause
- `Boost 1.86.0` headers: https://www.boost.org/LICENSE_1_0.txt
