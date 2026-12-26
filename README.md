# nuvioAir

Ultra-lightweight **Rust + Tauri v2 + SolidJS + trimmed `libmpv`** desktop rebuild targeting 1:1 feature and visual parity with [**NuvioDesktop `0.1.45-beta`**](https://github.com/NuvioMedia/NuvioDesktop).

- **License:** GPL-3.0-or-later ([`LICENSE`](LICENSE), [`NOTICE`](NOTICE), [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md))
- **Privacy & Security:** Zero hardcoded Supabase keys or secrets; Sentry crash reporting is **OFF by default** and runtime-toggleable in Settings.
- **Upstream Attribution:** Built independently for protocol and parity compatibility with [`NuvioMedia/NuvioDesktop`](https://github.com/NuvioMedia/NuvioDesktop) (`0.1.45-beta`, commit `1d282e566d35438e20906bf5e71ac8cabef03797`). See upstream proposal issue [`NuvioMedia/NuvioDesktop#1561`](https://github.com/NuvioMedia/NuvioDesktop/issues/1561).

## Measured Comparison (`0.1.45-beta` vs `nuvioAir`)

| Metric | `NuvioDesktop 0.1.45-beta` | `nuvioAir` (Windows release) |
| --- | --- | --- |
| Binary / installer size | ~157–214 MB installers | ~29.0 MiB raw / ~11.1 MiB LZMA |
| Idle RAM | ~420–680 MB | ~8 MB |
| Playback RAM | Higher (JVM + Skiko + WebView + static `libmpv`) | ~230 MB |
| Cold startup | Multi-second JVM/Skiko init | ~538 ms |
| UI runtime dependencies | JVM 25 + Compose + OS WebView | 4 runtime npm deps (`solid-js`, `@tanstack/solid-virtual`, `@tauri-apps/api`, `lottie-web`) |
| Background idle timers | — | 0 |
| Automated tests | — | 327 Rust tests + 27 UI unit tests passing |

> Heavy optional packs (P2P engine, Usenet engine, `sherpa-onnx` ASR) are excluded from the core binary and designed to download lazily on opt-in.

## Prerequisites

- **Rust** toolchain supporting `edition = "2024"`
- **Node.js** and **pnpm** (UI typecheck, unit tests, and Vite build)
- **`libmpv-2`** runtime library (Windows MinGW/MSVC, macOS, or Linux system package)
- On Windows GNU builds, ensure `windres` (e.g., MSYS2 MinGW64 `bin`) is on `PATH`

## Build, Test & Run

From the repository root:

```bash
# Install UI dependencies, typecheck, unit-test, and build frontend assets
pnpm --dir apps/desktop-tauri/ui install
pnpm --dir apps/desktop-tauri/ui run typecheck
pnpm --dir apps/desktop-tauri/ui run test:unit
pnpm --dir apps/desktop-tauri/ui run build

# Run all Rust workspace tests
cargo test --workspace

# Build release desktop binary
cargo build --release -p nuvio-desktop-tauri
```

## Account & Server Configuration

No Supabase URL or anon key is hardcoded in source. `nuvioAir` supports three modes:

1. **Offline / Local Mode:** Click **Continue without an account** on the Sign-In screen to keep data local.
2. **Custom Server:** Open the top-right `⋮` server menu on the Sign-In screen and connect to any `/.well-known/nuvio`-compatible server.
3. **Optional Local Config (gitignored):** Provide `NUVIO_SUPABASE_URL` and `NUVIO_SUPABASE_ANON_KEY` via process environment variables or a local `runtime.env` / `local.properties` file placed next to `nuvio-desktop-tauri.exe` or in the OS app data directory (e.g., `%APPDATA%\NuvioAir\runtime.env` on Windows).

Precedence: process environment variables > compile-time env > local `runtime.env` / `local.properties` > empty default.

## Documentation

- Architecture & parity roadmap: [`PLAN.md`](PLAN.md)
- Detailed subsystem specs (`a1`–`c2`): [`docs/specs/`](docs/specs/)
- Phase 0 Go/No-Go & `libmpv` build notes: [`docs/phase0/`](docs/phase0/)
- Release hygiene & size budget scripts: [`scripts/`](scripts/)
- Legal & third-party notices: [`NOTICE`](NOTICE), [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md)
