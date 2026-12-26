# Phase 0 Track B — Custom Minimal GPLv3 `libmpv` Build Notes

Reconciled against [PLAN.md](../../PLAN.md), [b2-native-optimization-triage.md](../specs/b2-native-optimization-triage.md) §1.3–1.4, [c1-architecture-contracts.md](../specs/c1-architecture-contracts.md) §2.2–2.3, and [a2-player-media.md](../specs/a2-player-media.md).

## 1. Authoritative Build Decisions

| Platform | TLS Backend | HW Decode / Filters | Font Provider (`libass`) | Output |
| :--- | :--- | :--- | :--- | :--- |
| **Windows x64** | **SChannel** (`--enable-schannel`, zero extra TLS bytes) | `d3d11va`, `dxva2`, `d3d11vpp` (RTX VSR + True HDR); optional `ENABLE_NVDEC=1` | DirectWrite (`-Dfontconfig=disabled -Ddirectwrite=enabled`, no GLib) | Single stripped `libmpv-2.dll` (`FFMPEG_LINK_MODE=static`) |
| **macOS `arm64` / `x86_64`** | **OpenSSL `3.5.7`** static with `-fvisibility=hidden` *(supersedes deprecated SecureTransport in `b2` §1.4)* | `videotoolbox`, `audiotoolbox`, `videotoolbox-pl`, `videotoolbox-gl`, MoltenVK (`-Dvulkan=enabled` for `vo=gpu-next` HDR/EDR) | CoreText (`-Dfontconfig=disabled -Dcoretext=enabled`, no GLib/X11) | Single-arch `libmpv.2.dylib` + `libMoltenVK.dylib` (`@rpath`), checked w/ `lipo -archs` |
| **Linux DEB/RPM** | System `libmpv2` / OpenSSL | Distro-provided | Distro-provided | `0 B` bundled (`--mode=verify-system`) |
| **Linux AppImage/Flatpak** | **OpenSSL `3.5.7`** static with `-fvisibility=hidden` | `vaapi`, `nvdec`, `cuvid`, `vulkan`, `wayland`, `x11`, `gl`, `egl` | System Fontconfig/HarfBuzz/FreeType | Stripped `libmpv.so.2*` (`--mode=bundle`, `$ORIGIN` rpath) |

**Mandatory GPLv3 rule:** Every build passes `--enable-gpl --enable-version3` and **never** `--enable-nonfree` (enforced by `assert_no_nonfree` in [common-ffmpeg-flags.sh](../../scripts/libmpv/common-ffmpeg-flags.sh)). Required because OpenSSL 3.5.7 (Apache-2.0) and `nuvio-usenet` (GPL-3.0) are incompatible with GPLv2-only.

## 2. Exact Pinned Versions & Build Commands

Pinned in `scripts/libmpv/common-ffmpeg-flags.sh`:
- `FFmpeg 8.0.4`, `mpv 0.41.0`, `libplacebo 7.360.1`, `libass 0.17.5`, `dav1d 1.5.5`, `OpenSSL 3.5.7` (macOS + Linux bundle)
- Companion pins: `shaderc 2025.1`, `glslang 15.2.0`, `SPIRV-Cross vulkan-sdk-1.4.304.0`, `MoltenVK 1.3.0`, `nv-codec-headers 12.2.72.0`

**Windows (MSYS2 `CLANG64` or `MINGW64`):**
```bash
# Default (glslang benchmark leg)
SHADER_COMPILER=glslang bash scripts/libmpv/build-windows.sh
# Alternate (shaderc benchmark leg)
SHADER_COMPILER=shaderc bash scripts/libmpv/build-windows.sh
```

**macOS (Apple `clang` / `libc++`, `-mmacosx-version-min=12.0`, strictly single-arch):**
```bash
ARCH=arm64 SHADER_COMPILER=glslang bash scripts/libmpv/build-macos.sh
ARCH=x86_64 SHADER_COMPILER=glslang bash scripts/libmpv/build-macos.sh
```

**Linux:**
```bash
# DEB/RPM system libmpv2 check (pkg-config + ldd + exported symbol check)
bash scripts/libmpv/build-linux.sh --mode=verify-system
# AppImage/Flatpak trimmed GPLv3 bundle
SHADER_COMPILER=glslang bash scripts/libmpv/build-linux.sh --mode=bundle
```

## 3. Shader Compiler Tradeoff (`glslang` vs `shaderc`)

`libplacebo` (`vo=gpu-next`) needs a GLSL→SPIR-V compiler for runtime shader generation (DX11/HLSL on Windows, Vulkan/MoltenVK on macOS/Linux):
- **`shaderc`** (`libshaderc_shared.1` measured **`6.62 MiB` arm64 / `6.92 MiB` x64** in `NuvioDesktop 0.1.45-beta`, `b2` §1.3) bundles full glslang + SPIRV-Tools optimizer. Heavy binary footprint.
- **`glslang`** links directly without SPIRV-Tools' full optimization wrapper; typically smaller raw and compressed.
- **CI decision loop:** [.github/workflows/libmpv-build.yml](../../.github/workflows/libmpv-build.yml) builds **both** `glslang` and `shaderc` on `windows-latest` and records `raw_bytes` + `lzma_xz_bytes` in `size-report.json`. Promote whichever passes `verify-media-matrix.py` within the reconciled `PLAN.md` Windows `libmpv` budget (`<= 45 MiB` raw / `<= 24 MB` compressed; target `16–22 MB` compressed so the full lazy-P2P Windows installer lands at `24–32 MB`, `<= 34 MB` hard gate).
- Note on `mpv 0.41.0`: `libass` and `libplacebo` are mandatory dependencies in `meson.build` rather than optional `-D` toggles. `mpv_meson_opt_if_supported` checks `meson.options` / `meson_options.txt` before appending `-Dlibass=enabled` / `-Dlibplacebo=enabled` so scripts stay compatible across mpv minor versions.

## 4. GPLv3 Complete Corresponding Source (CCS) Workflow

Every bundle build emits `ccs-manifest.json` via `emit_ccs_manifest` in `common-ffmpeg-flags.sh`:
1. Lists every bundled copyleft/third-party upstream tarball URL, version, license SPDX ID, file size, and computed SHA-256 digest (`sha256_verified` flips `true` once pinned env vars match).
2. `STRICT_SHA256=0` in initial Phase 0 bootstrap so first CI fetch computes and records authentic digests without fabricated hashes. Once captured from CI artifacts, commit the pinned `*_SHA256` values and flip `STRICT_SHA256=1` for release builds.
3. Publish all `ccs-manifest.json` files + mirrored source tarballs (or corresponding release tag archives) alongside every public binary release.
4. On macOS/Linux bundle builds, static OpenSSL `3.5.7` is built with `-fvisibility=hidden` and checked with `nm` to assert zero `SSL_*`/`EVP_*`/`CRYPTO_*`/`OPENSSL_*` symbols leak into the global/dynamic export table.
5. `.github/workflows/libmpv-build.yml` invokes `scripts/size-budget-check.py` (`--size-report`, `--ccs-manifest`, `--platform`, `--arch`) as a hard CI gate after `verify-media-matrix.py`.

## 5. Findings Caught During Local Fixture Verification (`ffmpeg 8.1.1`)

1. **ClearKey `decryption_keys` / `cenc_decryption_keys` delimiter (`kid=key` vs `kid:key`):**
   - `a2-player-media.md` §2.3 documented `kid:key` from ref `ClearKeyLavfOptions.kt`.
   - Tested live against `ffmpeg 8.1.1` `mov` + `dash` demuxers:
     - `cenc_decryption_keys="0011...eff:ffee...100"` → **failed `-22` (`Invalid argument`: `Error setting option decryption_keys`)**.
     - `cenc_decryption_keys="0011...eff=ffee...100"` → **passed exit `0`**.
   - `verify-media-matrix.py` uses `sep="="` by default (parameterized to test legacy `:` if needed). Phase 5 `nuvio-mpv` must match the exact delimiter expected by the shipped FFmpeg `8.0.4` build.
2. **Fragmented MP4 CENC muxing caveat:**
   - Passing `+faststart` with `frag_keyframe+empty_moov+default_base_moof` or encrypting muxed A+V in one pass caused FFmpeg `8.1.1` `movenc` to emit corrupt AAC/video decryption offsets.
   - Switching `clearkey_single.mp4` to video-only fMP4 without `+faststart` made both `clearkey_single.mp4` and `clearkey_single.mpd` decrypt cleanly (exit `0`, zero warnings).
3. **HDR10/HLG signaling in Matroska:**
   - Without `setparams=color_primaries=bt2020:color_trc=<trc>:colorspace=bt2020nc` (+ `hdr10=1` for PQ), `ffprobe` reported `color_transfer=unknown|color_primaries=unknown`. With `setparams`, `ffprobe` reports exact `bt2020` / `smpte2084` / `bt2020nc` and `bt2020` / `arib-std-b67` / `bt2020nc`.

## 6. Local Verification Output

Command run locally on Windows (`ffmpeg 8.1.1-full_build`, Python 3.11):
```powershell
python scripts/libmpv/verify-media-matrix.py --generate-only
```

Exact output (`0.193 MiB` total, budget `< 2 MiB`):
```json
{
  "generation": {
    "fixtures": {
      "h264_aac": { "file": "h264_aac.mp4", "status": "ok", "bytes": 25510 },
      "hevc_10bit_hdr10": { "file": "hevc_10bit_hdr10.mkv", "status": "ok", "bytes": 61618, "note": "audio=eac3, color=bt2020/smpte2084/bt2020nc" },
      "hevc_10bit_hlg": { "file": "hevc_10bit_hlg.mkv", "status": "ok", "bytes": 56966, "note": "audio=libopus, color=bt2020/arib-std-b67/bt2020nc" },
      "av1_8bit": { "file": "av1_8bit.mkv", "status": "ok", "bytes": 19603, "note": "encoder=libsvtav1" },
      "styled_multilingual_ass": { "file": "styled_multilingual.ass", "status": "ok", "bytes": 1170 },
      "sample_srt": { "file": "sample.srt", "status": "ok", "bytes": 163 },
      "clearkey_single_mp4": { "file": "clearkey_single.mp4", "status": "ok", "bytes": 9200, "note": "video-only fMP4, kid=00112233445566778899aabbccddeeff" },
      "clearkey_single_mpd": { "file": "clearkey_single.mpd", "status": "ok", "bytes": 1105 },
      "clearkey_multi_mp4": { "file": "clearkey_multi.mp4", "status": "fallback", "bytes": 0, "note": "Remux dropped distinct KIDs; verify multi-entry demuxer-lavf-o against clearkey_single.mp4." },
      "audiosync_pcm_probe": { "file": "audiosync_pcm_probe.mkv", "status": "ok", "bytes": 27264, "note": "48kHz stereo, 440Hz bursts at 0.5-0.7s and 1.5-1.7s" }
    },
    "notes": [
      "clearkey_multi.mp4 fell back to multi-entry demuxer-lavf-o test on clearkey_single.mp4."
    ],
    "total_bytes": 202599,
    "total_mib": 0.193
  }
}
```

Additional local spot checks passed:
- `ffprobe` HDR10: `codec_name=hevc|pix_fmt=yuv420p10le|color_space=bt2020nc|color_transfer=smpte2084|color_primaries=bt2020`
- `ffprobe` HLG: `codec_name=hevc|pix_fmt=yuv420p10le|color_space=bt2020nc|color_transfer=arib-std-b67|color_primaries=bt2020`
- `ffmpeg` ClearKey decrypt (`decryption_keys` / `cenc_decryption_keys` w/ `kid=key`): `clearkey_single.mp4` exit `0`, `clearkey_single.mpd` exit `0`
- `audiosync_pcm_probe.mkv` 16 kHz mono `f32le` RMS: `35200` samples; quiet `0.0`, burst 1 (`0.52–0.68s`) `0.4997`, quiet 2 `0.0`, burst 2 (`1.52–1.68s`) `0.4997`
- `C:\msys64\usr\bin\bash.exe -n` on all 4 `.sh` scripts: exit `0`
- Python `yaml.safe_load` on `.github/workflows/libmpv-build.yml`: valid (`jobs: ['linux', 'macos', 'windows']`)

### Live Windows `libmpv-2.dll` Verification (`--libmpv .tmp/runtime/mpv-dev/libmpv-2.dll`)

Executed against upstream `shinchiro/mpv-winbuild-cmake` `20261210` (`mpv v0.42.0-269-gafd386480`, `API 2.7`, `FFmpeg N-129782`, `117.56 MB` raw kitchen-sink baseline):
- **`EXIT=0`, `PASSED=True` (`12/12` checks green):** `unified_options` (0 errors, fixed `408`), `h264_aac`, `hevc_10bit_hdr10`, `hevc_10bit_hlg`, `av1_8bit`, `sub_ass_multilingual` (Arabic/Hebrew/Tamil/Japanese/karaoke), `sub_srt`, `ao_pcm_16k_mono` (`140,800 B` / `35,200` samples, quiet `0.0`, bursts `0.49967` RMS), `clearkey_single_with_key`, `clearkey_single_without_key_fails`, `clearkey_multi_demuxer_format`, and `dash_mpd_libxml2`.
- **Empirical FFmpeg 8 multi-key ClearKey finding:** FFmpeg `AV_OPT_TYPE_DICT` (`av_dict_parse_string(..., "=", ":", 0)`) requires **`kid1=key1:kid2=key2`** (`=` between KID and KEY, `:` between pairs; `,` fails with `unable to find KID`). `verify-media-matrix.py` was updated accordingly and passes `12/12`.
- *Still pending on CI runners:* full from-source trimmed GPLv3 `libmpv` builds (`windows-latest` `glslang` vs `shaderc`, `macos-14` `arm64`, `macos-15-intel` `x86_64`, `ubuntu-24.04` `verify-system` + `bundle`) to measure exact stripped raw/compressed MB deltas.
