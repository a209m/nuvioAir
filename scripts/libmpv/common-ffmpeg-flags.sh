#!/usr/bin/env bash
# Shared pinned upstream versions, GPLv3 playback-only FFmpeg configure flags,
# and CCS/size-report helpers for NuvioAir custom libmpv builds.
#
# License contract (PLAN.md §3, b2 §1.3–1.4):
# - FFmpeg + libmpv MUST be built with --enable-gpl --enable-version3 (GPLv3).
# - NEVER pass --enable-nonfree.
# - Windows TLS: SChannel (--enable-schannel).
# - macOS TLS:   Bundled OpenSSL 3.5.7 compiled with -fvisibility=hidden.
# - Linux DEB/RPM: System libmpv2; AppImage/Flatpak bundle: OpenSSL 3.5.7 (-fvisibility=hidden).

# shellcheck shell=bash

# --- Pinned upstream versions ---
export FFMPEG_VERSION="${FFMPEG_VERSION:-8.0.4}"
export MPV_VERSION="${MPV_VERSION:-0.41.0}"
export LIBPLACEBO_VERSION="${LIBPLACEBO_VERSION:-7.360.1}"
export LIBASS_VERSION="${LIBASS_VERSION:-0.17.5}"
export LIBDAV1D_VERSION="${LIBDAV1D_VERSION:-1.5.5}"
export OPENSSL_VERSION="${OPENSSL_VERSION:-3.5.7}"

# Supporting playback/shader/text deps (used by bundle scripts when building from source)
export SHADERC_VERSION="${SHADERC_VERSION:-2025.1}"
export GLSLANG_VERSION="${GLSLANG_VERSION:-15.2.0}"
export SPIRV_CROSS_VERSION="${SPIRV_CROSS_VERSION:-vulkan-sdk-1.4.304.0}"
export MOLTENVK_VERSION="${MOLTENVK_VERSION:-1.3.0}"
export LIBXML2_VERSION="${LIBXML2_VERSION:-2.13.6}"
export FREETYPE_VERSION="${FREETYPE_VERSION:-2.13.3}"
export FRIBIDI_VERSION="${FRIBIDI_VERSION:-1.0.16}"
export HARFBUZZ_VERSION="${HARFBUZZ_VERSION:-10.4.0}"
export LIBUNIBREAK_VERSION="${LIBUNIBREAK_VERSION:-6.1}"
export ZLIB_VERSION="${ZLIB_VERSION:-1.3.1}"
export BZIP2_VERSION="${BZIP2_VERSION:-1.0.8}"
export LIBICONV_VERSION="${LIBICONV_VERSION:-1.18}"
export NV_CODEC_HEADERS_VERSION="${NV_CODEC_HEADERS_VERSION:-12.2.72.0}"
export GLAD_VERSION="${GLAD_VERSION:-2.0.8}"
export FAST_FLOAT_VERSION="${FAST_FLOAT_VERSION:-6.1.6}"
export VULKAN_HEADERS_VERSION="${VULKAN_HEADERS_VERSION:-1.4.337}"
export NASM_VERSION="${NASM_VERSION:-2.16.03}"

# --- Source tarball URLs (Complete Corresponding Source tracking) ---
# shellcheck disable=SC2034
FFMPEG_URL="https://ffmpeg.org/releases/ffmpeg-${FFMPEG_VERSION}.tar.xz"
MPV_URL="https://github.com/mpv-player/mpv/archive/refs/tags/v${MPV_VERSION}.tar.gz"
LIBPLACEBO_URL="https://code.videolan.org/videolan/libplacebo/-/archive/v${LIBPLACEBO_VERSION}/libplacebo-v${LIBPLACEBO_VERSION}.tar.gz"
LIBASS_URL="https://github.com/libass/libass/releases/download/${LIBASS_VERSION}/libass-${LIBASS_VERSION}.tar.xz"
LIBDAV1D_URL="https://code.videolan.org/videolan/dav1d/-/archive/${LIBDAV1D_VERSION}/dav1d-${LIBDAV1D_VERSION}.tar.gz"
OPENSSL_URL="https://github.com/openssl/openssl/releases/download/openssl-${OPENSSL_VERSION}/openssl-${OPENSSL_VERSION}.tar.gz"
MOLTENVK_URL="https://github.com/KhronosGroup/MoltenVK/archive/refs/tags/v${MOLTENVK_VERSION}.tar.gz"
SHADERC_URL="https://github.com/google/shaderc/archive/refs/tags/v${SHADERC_VERSION}.tar.gz"
GLSLANG_URL="https://github.com/KhronosGroup/glslang/archive/refs/tags/${GLSLANG_VERSION}.tar.gz"
SPIRV_CROSS_URL="https://github.com/KhronosGroup/SPIRV-Cross/archive/refs/tags/${SPIRV_CROSS_VERSION}.tar.gz"
NV_CODEC_HEADERS_URL="https://github.com/FFmpeg/nv-codec-headers/archive/refs/tags/n${NV_CODEC_HEADERS_VERSION}.tar.gz"
GLAD_URL="https://github.com/Dav1dde/glad/archive/refs/tags/v${GLAD_VERSION}.tar.gz"
FAST_FLOAT_URL="https://github.com/fastfloat/fast_float/archive/refs/tags/v${FAST_FLOAT_VERSION}.tar.gz"
VULKAN_HEADERS_URL="https://github.com/KhronosGroup/Vulkan-Headers/archive/refs/tags/v${VULKAN_HEADERS_VERSION}.tar.gz"
FREETYPE_TAG="VER-${FREETYPE_VERSION//./-}"
FREETYPE_URL="https://gitlab.freedesktop.org/freetype/freetype/-/archive/${FREETYPE_TAG}/freetype-${FREETYPE_TAG}.tar.gz"
FRIBIDI_URL="https://github.com/fribidi/fribidi/releases/download/v${FRIBIDI_VERSION}/fribidi-${FRIBIDI_VERSION}.tar.xz"
HARFBUZZ_URL="https://github.com/harfbuzz/harfbuzz/releases/download/${HARFBUZZ_VERSION}/harfbuzz-${HARFBUZZ_VERSION}.tar.xz"
LIBUNIBREAK_URL="https://github.com/adah1972/libunibreak/releases/download/libunibreak_${LIBUNIBREAK_VERSION//./_}/libunibreak-${LIBUNIBREAK_VERSION}.tar.gz"
NASM_URL="https://www.nasm.us/pub/nasm/releasebuilds/${NASM_VERSION}/nasm-${NASM_VERSION}.tar.xz"

# Default shader compiler for libplacebo across all platforms (glslang trims bundle size
# vs shaderc; CI may override with SHADER_COMPILER=shaderc to benchmark both).
: "${SHADER_COMPILER:=glslang}"
export SHADER_COMPILER

# SHA-256 verification is enforced by default (STRICT_SHA256=1). All 19 pinned
# upstream tarball digests below were computed directly from the tagged archives.
: "${STRICT_SHA256:=1}"
: "${FFMPEG_SHA256:=4ac09a40b68b0d5328c195b264ed92021d821bfc26dfba80c3be25c47aec2e3a}"
: "${MPV_SHA256:=ee21092a5ee427353392360929dc64645c54479aefdb5babc5cfbb5fad626209}"
: "${LIBPLACEBO_SHA256:=14c0a99f4b01557ec9826ce6b1d52f6de21be274ba03fd5aab7307f18766dc39}"
: "${LIBASS_SHA256:=2dca25c0e0c837ddf00b52011b3f82cac1e4ddd3ad018227806b0c2288864acc}"
: "${LIBDAV1D_SHA256:=76ad07ab121d68407b64a6f50f540c90ca0b066d178bdc9adbea14acf4ce25a9}"
: "${OPENSSL_SHA256:=a8c0d28a529ca480f9f36cf5792e2cd21984552a3c8e4aa11a24aa31aeac98e8}"
: "${MOLTENVK_SHA256:=9476033d49ef02776ebab288fffae3e28fd627a3e29b7ae5975a1e1c785bf912}"
: "${SHADERC_SHA256:=358f9fa87b503bc7a3efe1575fbf581fca7f16dbc6d502ea2b02628d2d0d4014}"
: "${GLSLANG_SHA256:=45e3920d264d5c2cc3bfaec0e5dbb66cffd549255e0aaaf38cd283918e35c8ba}"
: "${SPIRV_CROSS_SHA256:=635b9b9ed2318df5ac65a0e1db1f92deb1e9c29e9dac30cd4b14eb3d72be5cf3}"
: "${NV_CODEC_HEADERS_SHA256:=dbeaec433d93b850714760282f1d0992b1254fc3b5a6cb7d76fc1340a1e47563}"
: "${GLAD_SHA256:=44f06f9195427c7017f5028d0894f57eb216b0a8f7c4eda7ce883732aeb2d0fc}"
: "${FAST_FLOAT_SHA256:=4458aae4b0eb55717968edda42987cabf5f7fc737aee8fede87a70035dba9ab0}"
: "${VULKAN_HEADERS_SHA256:=13845b9dc873758cdc1f2be6219f7fc99afea0a2c80586043b5bb435b99e590b}"
: "${FREETYPE_SHA256:=bc5c898e4756d373e0d991bab053036c5eb2aa7c0d5c67e8662ddc6da40c4103}"
: "${FRIBIDI_SHA256:=1b1cde5b235d40479e91be2f0e88a309e3214c8ab470ec8a2744d82a5a9ea05c}"
: "${HARFBUZZ_SHA256:=480b6d25014169300669aa1fc39fb356c142d5028324ea52b3a27648b9beaad8}"
: "${LIBUNIBREAK_SHA256:=cc4de0099cf7ff05005ceabff4afed4c582a736abc38033e70fdac86335ce93f}"
: "${NASM_SHA256:=1412a1c760bbd05db026b6c0d1657affd6631cd0a63cddb6f73cc6d4aa616148}"
export FFMPEG_SHA256 MPV_SHA256 LIBPLACEBO_SHA256 LIBASS_SHA256 LIBDAV1D_SHA256 \
  OPENSSL_SHA256 MOLTENVK_SHA256 SHADERC_SHA256 GLSLANG_SHA256 SPIRV_CROSS_SHA256 \
  NV_CODEC_HEADERS_SHA256 GLAD_SHA256 FAST_FLOAT_SHA256 VULKAN_HEADERS_SHA256 \
  FREETYPE_SHA256 FRIBIDI_SHA256 HARFBUZZ_SHA256 LIBUNIBREAK_SHA256 NASM_SHA256

# --- Pinned MoltenVK v1.3.0 External dependency revisions, URLs, and SHA-256 digests ---
export MOLTENVK_CEREAL_REV="${MOLTENVK_CEREAL_REV:-51cbda5f30e56c801c07fe3d3aba5d7fb9e6cca4}"
export MOLTENVK_VULKAN_HEADERS_REV="${MOLTENVK_VULKAN_HEADERS_REV:-e2e53a724677f6eba8ff0ce1ccb64ee321785cbd}"
export MOLTENVK_SPIRV_CROSS_REV="${MOLTENVK_SPIRV_CROSS_REV:-7918775748c5e2f5c40d9918ce68825035b5a1e1}"
export MOLTENVK_SPIRV_TOOLS_REV="${MOLTENVK_SPIRV_TOOLS_REV:-783d7033613cedaa7147d0700b517abc5c32312d}"
export MOLTENVK_SPIRV_HEADERS_REV="${MOLTENVK_SPIRV_HEADERS_REV:-bab63ff679c41eb75fc67dac76e1dc44426101e1}"
export MOLTENVK_VULKAN_TOOLS_REV="${MOLTENVK_VULKAN_TOOLS_REV:-682e42f7ae70a8fadf374199c02de737daa5c70d}"
export MOLTENVK_VOLK_REV="${MOLTENVK_VOLK_REV:-43c29e655cb8117fd9cfb65ad9cefe2d40965102}"

export MOLTENVK_CEREAL_URL="https://github.com/USCiLab/cereal/archive/${MOLTENVK_CEREAL_REV}.tar.gz"
export MOLTENVK_VULKAN_HEADERS_URL="https://github.com/KhronosGroup/Vulkan-Headers/archive/${MOLTENVK_VULKAN_HEADERS_REV}.tar.gz"
export MOLTENVK_SPIRV_CROSS_URL="https://github.com/KhronosGroup/SPIRV-Cross/archive/${MOLTENVK_SPIRV_CROSS_REV}.tar.gz"
export MOLTENVK_SPIRV_TOOLS_URL="https://github.com/KhronosGroup/SPIRV-Tools/archive/${MOLTENVK_SPIRV_TOOLS_REV}.tar.gz"
export MOLTENVK_SPIRV_HEADERS_URL="https://github.com/KhronosGroup/SPIRV-Headers/archive/${MOLTENVK_SPIRV_HEADERS_REV}.tar.gz"
export MOLTENVK_VULKAN_TOOLS_URL="https://github.com/KhronosGroup/Vulkan-Tools/archive/${MOLTENVK_VULKAN_TOOLS_REV}.tar.gz"
export MOLTENVK_VOLK_URL="https://github.com/zeux/volk/archive/${MOLTENVK_VOLK_REV}.tar.gz"

: "${MOLTENVK_CEREAL_SHA256:=26361b539fe50eee308b564faa2742166d2922a7ab0bd4870ac55708581228c8}"
: "${MOLTENVK_VULKAN_HEADERS_SHA256:=f444cab085066a0d0c4a56a6e942f3b5cce66bde190397d9a34bd16d74365ff9}"
: "${MOLTENVK_SPIRV_CROSS_SHA256:=6f18c0ec3e6b8b6ebbf98ed0f210fdb6d19f364c5dbd8556f48071ff4a081955}"
: "${MOLTENVK_SPIRV_TOOLS_SHA256:=e5d933754fdbf3b85e9022a9f3593ade1770fe7d273d0fe81157092c248aa095}"
: "${MOLTENVK_SPIRV_HEADERS_SHA256:=dc7294017073c50be0f880d637add583bfffe5b9f9ee1f5de6e04eae8509da1e}"
: "${MOLTENVK_VULKAN_TOOLS_SHA256:=9fbae6672c9a5c01ee0ea52b9b3102520e01777782da7797ba7d0c4ec6a32381}"
: "${MOLTENVK_VOLK_SHA256:=ab1664d17dbad0d68c07cffe0dd973fd48cfbcfa63b5b004f7b70c335dad9051}"
export MOLTENVK_CEREAL_SHA256 MOLTENVK_VULKAN_HEADERS_SHA256 MOLTENVK_SPIRV_CROSS_SHA256 \
  MOLTENVK_SPIRV_TOOLS_SHA256 MOLTENVK_SPIRV_HEADERS_SHA256 MOLTENVK_VULKAN_TOOLS_SHA256 \
  MOLTENVK_VOLK_SHA256

# --- Non-negotiable playback-only FFmpeg feature floor (GPLv3) ---
FFMPEG_DECODERS="h264,hevc,vp8,vp9,av1,libdav1d,mpeg1video,mpeg2video,mpeg4,vc1,wmv3,msmpeg4v3,mjpeg,png,webp,flv"
FFMPEG_DECODERS+=",aac,aac_latm,ac3,eac3,truehd,mlp,dca,opus,vorbis,flac,alac,mp3,mp2,wmav2,wmapro"
FFMPEG_DECODERS+=",pcm_s16le,pcm_s16be,pcm_s24le,pcm_s24be,pcm_s32le,pcm_f32le,pcm_f32be,pcm_u8,pcm_alaw,pcm_mulaw"
FFMPEG_DECODERS+=",srt,subrip,ass,ssa,webvtt,mov_text,dvdsub,hdmv_pgs_subtitle,dvbsub,microdvd,subviewer,subviewer1,text,realtext,stl,mpl2,jacosub,vplayer,sami"

FFMPEG_PARSERS="h264,hevc,vp8,vp9,av1,mpegvideo,mpeg4video,vc1,aac,aac_latm,ac3,dca,opus,vorbis,flac,mpegaudio"

FFMPEG_DEMUXERS="matroska,mov,mpegts,mpegps,hls,dash,flv,avi,ogg,wav,flac,aac,ac3,eac3,dts,mp3,asf,concat"
FFMPEG_DEMUXERS+=",srt,ass,webvtt,sup,microdvd,subviewer,subviewer1,realtext,stl,mpl2,jacosub,vplayer,sami,vobsub,image2"

FFMPEG_BSFS="h264_mp4toannexb,hevc_mp4toannexb,extract_extradata,av1_frame_split,av1_metadata,vp9_superframe,aac_adtstoasc,dovi_rpu,dca_core"

FFMPEG_PROTOCOLS="file,http,https,httpproxy,tcp,udp,crypto,data,pipe,subfile,tls"

# Native FFmpeg screenshot encoders (WebP encoding requires external libwebp, kept disabled for bundle size).
FFMPEG_ENCODERS="mjpeg,png"

FFMPEG_FILTERS="format,aformat,scale,crop,pad,null,anull,volume,aresample,pan,atempo,dynaudnorm,loudnorm,hwupload,hwdownload,hwmap,bwdif,yadif"

# Base flags shared across Windows, macOS, and Linux bundled builds.
# Note: ao=pcm in libmpv uses mpv's internal PCM writer, so FFmpeg muxers stay disabled.
FFMPEG_COMMON_FLAGS=(
  --enable-gpl
  --enable-version3
  --disable-programs
  --disable-doc
  --disable-debug
  --enable-stripping
  --disable-everything
  --disable-avdevice
  --enable-encoder="${FFMPEG_ENCODERS}"
  --disable-muxers
  --disable-bsfs
  --disable-indevs
  --disable-outdevs
  --disable-gnutls
  --disable-vapoursynth
  --disable-libtesseract
  --disable-libjxl
  --disable-libwebp
  --disable-libzmq
  --disable-libbluray
  --disable-librubberband
  --disable-libzimg
  --enable-avcodec
  --enable-avformat
  --enable-avfilter
  --enable-avutil
  --enable-swresample
  --enable-swscale
  --enable-network
  --enable-decoder="${FFMPEG_DECODERS}"
  --enable-parser="${FFMPEG_PARSERS}"
  --enable-demuxer="${FFMPEG_DEMUXERS}"
  --enable-bsf="${FFMPEG_BSFS}"
  --enable-protocol="${FFMPEG_PROTOCOLS}"
  --enable-filter="${FFMPEG_FILTERS}"
  --enable-libdav1d
  --enable-libxml2
  --enable-zlib
  --enable-bzlib
  --enable-iconv
)

ffmpeg_link_flags() {
  local mode="${FFMPEG_LINK_MODE:-static}"
  case "${mode}" in
    static)
      printf '%s\n' --enable-static --disable-shared
      ;;
    shared)
      printf '%s\n' --enable-shared --disable-static
      ;;
    *)
      echo "ERROR: Invalid FFMPEG_LINK_MODE='${mode}' (expected static|shared)" >&2
      return 1
      ;;
  esac
}

assert_no_nonfree() {
  local flag
  for flag in "$@"; do
    case "${flag}" in
      --enable-nonfree|--enable-libfdk-aac|--enable-openssl-nonfree)
        echo "ERROR: Forbidden nonfree flag detected: ${flag}" >&2
        return 1
        ;;
    esac
  done
}

# Print -D<opt>=<val> only when <opt> exists in mpv's meson.options / meson_options.txt
# (e.g. mpv 0.41 resolves libass & libplacebo directly rather than via feature toggles).
mpv_meson_opt_if_supported() {
  local src_dir="$1" opt="$2" val="$3"
  local opt_file=""
  if [[ -f "${src_dir}/meson.options" ]]; then
    opt_file="${src_dir}/meson.options"
  elif [[ -f "${src_dir}/meson_options.txt" ]]; then
    opt_file="${src_dir}/meson_options.txt"
  fi
  if [[ -n "${opt_file}" ]] && grep -qE "option\\('${opt}'" "${opt_file}"; then
    printf '%s\n' "-D${opt}=${val}"
  fi
}

find_python() {
  local cand
  for cand in python3 python; do
    if command -v "${cand}" >/dev/null 2>&1 && "${cand}" -c "import sys" >/dev/null 2>&1; then
      printf '%s\n' "${cand}"
      return 0
    fi
  done
  echo "ERROR: working python3/python not found" >&2
  return 1
}

sha256_file() {
  local file="$1"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "${file}" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "${file}" | awk '{print $1}'
  else
    local py
    py="$(find_python)"
    "${py}" -c 'import hashlib,sys;print(hashlib.sha256(open(sys.argv[1],"rb").read()).hexdigest())' "${file}"
  fi
}

fetch_tarball() {
  local name="$1" url="$2" expected_sha="$3" dest_dir="$4"
  mkdir -p "${dest_dir}"
  local archive="${dest_dir}/$(basename "${url}")"
  if [[ ! -f "${archive}" ]]; then
    if ! curl -fL --retry 3 --retry-delay 2 -o "${archive}.part" "${url}"; then
      rm -f "${archive}.part"
      return 1
    fi
    mv "${archive}.part" "${archive}"
  fi
  local actual_sha expected_sha_lc
  actual_sha="$(sha256_file "${archive}" | tr '[:upper:]' '[:lower:]')"
  expected_sha_lc="$(printf '%s' "${expected_sha}" | tr '[:upper:]' '[:lower:]')"
  if [[ -n "${expected_sha_lc}" ]]; then
    if [[ "${actual_sha}" != "${expected_sha_lc}" ]]; then
      rm -f "${archive}"
      echo "ERROR: SHA-256 mismatch for ${name}: expected ${expected_sha_lc}, got ${actual_sha}" >&2
      return 1
    fi
  elif [[ "${STRICT_SHA256}" == "1" ]]; then
    rm -f "${archive}"
    echo "ERROR: STRICT_SHA256=1 requires pinned SHA-256 for ${name} (computed ${actual_sha})" >&2
    return 1
  fi
  printf '%s\n' "${archive}"
}

extract_tarball() {
  local archive="$1" out_dir="$2"
  rm -rf "${out_dir}"
  mkdir -p "${out_dir}"
  tar -xf "${archive}" -C "${out_dir}" --strip-components=1
}

# GitLab archive tarballs of libplacebo omit git submodules (`3rdparty/glad`, `3rdparty/fast_float`,
# and `3rdparty/Vulkan-Headers`), required for `-Dopengl=enabled`, macOS 12.0 libc++ `std::from_chars(double)`,
# Windows `vulkan/stubs.c`, and Linux builds where distro Vulkan headers predate `VK_VERSION_1_4`.
populate_libplacebo_3rdparty() {
  local placebo_dir="$1" cache_dir="$2"
  local glad_tar fast_float_tar vulkan_headers_tar
  glad_tar="$(fetch_tarball glad "${GLAD_URL}" "${GLAD_SHA256}" "${cache_dir}")"
  fast_float_tar="$(fetch_tarball fast_float "${FAST_FLOAT_URL}" "${FAST_FLOAT_SHA256}" "${cache_dir}")"
  vulkan_headers_tar="$(fetch_tarball Vulkan-Headers "${VULKAN_HEADERS_URL}" "${VULKAN_HEADERS_SHA256}" "${cache_dir}")"
  extract_tarball "${glad_tar}" "${placebo_dir}/3rdparty/glad"
  extract_tarball "${fast_float_tar}" "${placebo_dir}/3rdparty/fast_float"
  extract_tarball "${vulkan_headers_tar}" "${placebo_dir}/3rdparty/Vulkan-Headers"
}

# Emit GPLv3 Complete Corresponding Source (CCS) manifest JSON.
# Args: <output_json> <platform> <arch> <tarball_cache_dir> <include_openssl:0|1> <shader_compiler>
emit_ccs_manifest() {
  local out_json="$1" platform="$2" arch="$3" cache_dir="$4" include_openssl="${5:-0}" shader_compiler="${6:-none}"
  local py
  py="$(find_python)"
  mkdir -p "$(dirname "${out_json}")"
  "${py}" - "${out_json}" "${platform}" "${arch}" "${cache_dir}" "${include_openssl}" "${shader_compiler}" <<'PY'
import datetime, hashlib, json, os, pathlib, sys

out_json, platform, arch, cache_dir, include_openssl, shader_compiler = sys.argv[1:7]
cache = pathlib.Path(cache_dir)

def entry(name, version, url, license_id, pinned_sha="", extra=None):
    filename = url.rsplit("/", 1)[-1]
    path = cache / filename
    present = path.is_file()
    sha = None
    size_bytes = None
    if present:
        h = hashlib.sha256()
        with path.open("rb") as f:
            for chunk in iter(lambda: f.read(1 << 20), b""):
                h.update(chunk)
        sha = h.hexdigest()
        size_bytes = path.stat().st_size
    item = {
        "component": name,
        "version": version,
        "license": license_id,
        "source_url": url,
        "archive": filename,
        "present": present,
        "size_bytes": size_bytes,
        "sha256": sha,
        "pinned_sha256": pinned_sha or None,
        "sha256_verified": bool(present and pinned_sha and sha == pinned_sha),
    }
    if extra:
        item.update(extra)
    return item

sources = [
    entry("ffmpeg", os.environ["FFMPEG_VERSION"], f"https://ffmpeg.org/releases/ffmpeg-{os.environ['FFMPEG_VERSION']}.tar.xz", "GPL-3.0-or-later", os.environ.get("FFMPEG_SHA256", "")),
    entry("mpv", os.environ["MPV_VERSION"], f"https://github.com/mpv-player/mpv/archive/refs/tags/v{os.environ['MPV_VERSION']}.tar.gz", "GPL-2.0-or-later", os.environ.get("MPV_SHA256", "")),
    entry("libplacebo", os.environ["LIBPLACEBO_VERSION"], f"https://code.videolan.org/videolan/libplacebo/-/archive/v{os.environ['LIBPLACEBO_VERSION']}/libplacebo-v{os.environ['LIBPLACEBO_VERSION']}.tar.gz", "LGPL-2.1-or-later", os.environ.get("LIBPLACEBO_SHA256", "")),
    entry("libass", os.environ["LIBASS_VERSION"], f"https://github.com/libass/libass/releases/download/{os.environ['LIBASS_VERSION']}/libass-{os.environ['LIBASS_VERSION']}.tar.xz", "ISC", os.environ.get("LIBASS_SHA256", "")),
    entry("dav1d", os.environ["LIBDAV1D_VERSION"], f"https://code.videolan.org/videolan/dav1d/-/archive/{os.environ['LIBDAV1D_VERSION']}/dav1d-{os.environ['LIBDAV1D_VERSION']}.tar.gz", "BSD-2-Clause", os.environ.get("LIBDAV1D_SHA256", "")),
    entry("glad", os.environ["GLAD_VERSION"], f"https://github.com/Dav1dde/glad/archive/refs/tags/v{os.environ['GLAD_VERSION']}.tar.gz", "MIT", os.environ.get("GLAD_SHA256", "")),
    entry("fast_float", os.environ["FAST_FLOAT_VERSION"], f"https://github.com/fastfloat/fast_float/archive/refs/tags/v{os.environ['FAST_FLOAT_VERSION']}.tar.gz", "Apache-2.0 OR MIT", os.environ.get("FAST_FLOAT_SHA256", "")),
    entry("Vulkan-Headers", os.environ["VULKAN_HEADERS_VERSION"], f"https://github.com/KhronosGroup/Vulkan-Headers/archive/refs/tags/v{os.environ['VULKAN_HEADERS_VERSION']}.tar.gz", "Apache-2.0 OR MIT", os.environ.get("VULKAN_HEADERS_SHA256", "")),
]

if os.environ.get("ENABLE_NVDEC") == "1" or (cache / f"n{os.environ['NV_CODEC_HEADERS_VERSION']}.tar.gz").is_file():
    sources.append(entry(
        "nv-codec-headers",
        os.environ["NV_CODEC_HEADERS_VERSION"],
        f"https://github.com/FFmpeg/nv-codec-headers/archive/refs/tags/n{os.environ['NV_CODEC_HEADERS_VERSION']}.tar.gz",
        "MIT",
        os.environ.get("NV_CODEC_HEADERS_SHA256", ""),
    ))

if include_openssl == "1":
    sources.append(entry(
        "openssl",
        os.environ["OPENSSL_VERSION"],
        f"https://github.com/openssl/openssl/releases/download/openssl-{os.environ['OPENSSL_VERSION']}/openssl-{os.environ['OPENSSL_VERSION']}.tar.gz",
        "Apache-2.0",
        os.environ.get("OPENSSL_SHA256", ""),
        {"notes": "Built static with -fvisibility=hidden; GPLv3 (--enable-version3) required for Apache-2.0 compatibility."},
    ))

if shader_compiler == "shaderc" or platform == "windows":
    sources.append(entry("shaderc", os.environ["SHADERC_VERSION"], f"https://github.com/google/shaderc/archive/refs/tags/v{os.environ['SHADERC_VERSION']}.tar.gz", "Apache-2.0", os.environ.get("SHADERC_SHA256", "")))
if shader_compiler == "glslang":
    sources.append(entry("glslang", os.environ["GLSLANG_VERSION"], f"https://github.com/KhronosGroup/glslang/archive/refs/tags/{os.environ['GLSLANG_VERSION']}.tar.gz", "BSD-3-Clause AND Apache-2.0", os.environ.get("GLSLANG_SHA256", "")))

if (cache / f"{os.environ['SPIRV_CROSS_VERSION']}.tar.gz").is_file():
    sources.append(entry(
        "SPIRV-Cross",
        os.environ["SPIRV_CROSS_VERSION"],
        f"https://github.com/KhronosGroup/SPIRV-Cross/archive/refs/tags/{os.environ['SPIRV_CROSS_VERSION']}.tar.gz",
        "Apache-2.0",
        os.environ.get("SPIRV_CROSS_SHA256", ""),
    ))

freetype_tag = f"VER-{os.environ['FREETYPE_VERSION'].replace('.', '-')}"
for comp, env_ver, url, lic, env_sha in (
    ("freetype", "FREETYPE_VERSION", f"https://gitlab.freedesktop.org/freetype/freetype/-/archive/{freetype_tag}/freetype-{freetype_tag}.tar.gz", "FTL OR GPL-2.0-or-later", "FREETYPE_SHA256"),
    ("fribidi", "FRIBIDI_VERSION", f"https://github.com/fribidi/fribidi/releases/download/v{os.environ['FRIBIDI_VERSION']}/fribidi-{os.environ['FRIBIDI_VERSION']}.tar.xz", "LGPL-2.1-or-later", "FRIBIDI_SHA256"),
    ("harfbuzz", "HARFBUZZ_VERSION", f"https://github.com/harfbuzz/harfbuzz/releases/download/{os.environ['HARFBUZZ_VERSION']}/harfbuzz-{os.environ['HARFBUZZ_VERSION']}.tar.xz", "MIT", "HARFBUZZ_SHA256"),
    ("libunibreak", "LIBUNIBREAK_VERSION", f"https://github.com/adah1972/libunibreak/releases/download/libunibreak_{os.environ['LIBUNIBREAK_VERSION'].replace('.', '_')}/libunibreak-{os.environ['LIBUNIBREAK_VERSION']}.tar.gz", "Zlib", "LIBUNIBREAK_SHA256"),
):
    if (cache / url.rsplit("/", 1)[-1]).is_file():
        sources.append(entry(comp, os.environ[env_ver], url, lic, os.environ.get(env_sha, "")))

if platform == "macos":
    sources.append(entry("MoltenVK", os.environ["MOLTENVK_VERSION"], f"https://github.com/KhronosGroup/MoltenVK/archive/refs/tags/v{os.environ['MOLTENVK_VERSION']}.tar.gz", "Apache-2.0", os.environ.get("MOLTENVK_SHA256", "")))

manifest = {
    "schema_version": 1,
    "effective_license": "GPL-3.0-or-later",
    "ffmpeg_flags_required": ["--enable-gpl", "--enable-version3"],
    "nonfree_enabled": False,
    "platform": platform,
    "arch": arch,
    "shader_compiler": shader_compiler,
    "generated_at": datetime.datetime.now(datetime.timezone.utc).isoformat(),
    "build_scripts": [
        "scripts/libmpv/common-ffmpeg-flags.sh",
        f"scripts/libmpv/build-{platform}.sh",
    ],
    "sources": sources,
}

pathlib.Path(out_json).write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
PY
}

# Emit size-report.json with exact raw bytes and LZMA/xz compressed estimate.
# Args: <output_json> <platform> <arch> <shader_compiler> <target_path> [mode]
emit_size_report() {
  local out_json="$1" platform="$2" arch="$3" shader_compiler="$4" target_path="$5" mode="${6:-bundle}"
  local py
  py="$(find_python)"
  mkdir -p "$(dirname "${out_json}")"
  "${py}" - "${out_json}" "${platform}" "${arch}" "${shader_compiler}" "${target_path}" "${mode}" <<'PY'
import json, lzma, pathlib, sys

out_json, platform, arch, shader_compiler, target_str, mode = sys.argv[1:7]
target = pathlib.Path(target_str)

files = []
if target.is_file():
    candidates = [target]
    base = target.parent
elif target.is_dir():
    candidates = sorted(p for p in target.rglob("*") if p.is_file() and not p.is_symlink())
    base = target
else:
    candidates = []
    base = target

raw_total = 0
lzma_total = 0
for p in candidates:
    data = p.read_bytes()
    raw = len(data)
    comp = len(lzma.compress(data, format=lzma.FORMAT_XZ, preset=6)) if raw > 0 else 0
    raw_total += raw
    lzma_total += comp
    files.append({
        "path": str(p.relative_to(base)).replace("\\", "/"),
        "raw_bytes": raw,
        "xz_bytes": comp,
    })

report = {
    "schema_version": 1,
    "platform": platform,
    "arch": arch,
    "mode": mode,
    "shader_compiler": shader_compiler,
    "raw_bytes": raw_total,
    "raw_mib": round(raw_total / (1024 * 1024), 3),
    "lzma_xz_bytes": lzma_total,
    "lzma_xz_mb": round(lzma_total / (1000 * 1000), 3),
    "lzma_xz_mib": round(lzma_total / (1024 * 1024), 3),
    "file_count": len(files),
    "files": files,
}
pathlib.Path(out_json).write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
PY
}
