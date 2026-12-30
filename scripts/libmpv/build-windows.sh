#!/usr/bin/env bash
# Reproducible Windows (MSYS2 clang64/mingw64/ucrt64) build script for NuvioAir's
# minimal GPLv3 FFmpeg + libplacebo + DirectWrite libass + libmpv-2.dll.
#
# Env knobs:
#   SHADER_COMPILER=glslang|shaderc   (default: shaderc; mpv D3D11 requires shaderc)
#   STRICT_SHA256=0|1                 (default: 1; pass STRICT_SHA256=0 only during bootstrap digest discovery)
#   BUILD_ROOT=<dir>                  (default: ./build/libmpv-windows)
#   OUT_DIR=<dir>                     (default: ./dist/libmpv/windows-<arch>-<shader>)
#   ENABLE_NVDEC=0|1                  (default: 0; d3d11va handles RTX VSR/True HDR)
#   ENABLE_VULKAN=0|1                 (default: 0; d3d11 is primary on Windows)
#   FFMPEG_LINK_MODE=static|shared    (default: static for single libmpv-2.dll)
#   JOBS=<n>                          (default: nproc)

set -euo pipefail

SHADER_COMPILER="${SHADER_COMPILER:-shaderc}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/libmpv/common-ffmpeg-flags.sh
source "${SCRIPT_DIR}/common-ffmpeg-flags.sh"

case "${SHADER_COMPILER}" in
  glslang|shaderc) ;;
  *)
    echo "ERROR: Invalid SHADER_COMPILER='${SHADER_COMPILER}' (expected glslang|shaderc)" >&2
    exit 1
    ;;
esac

if [[ -z "${MINGW_PREFIX:-}" ]]; then
  echo "ERROR: Run inside MSYS2 clang64/mingw64/ucrt64 shell (MINGW_PREFIX unset)." >&2
  exit 1
fi

ARCH="${ARCH:-$(uname -m)}"
ENABLE_NVDEC="${ENABLE_NVDEC:-0}"
ENABLE_VULKAN="${ENABLE_VULKAN:-0}"
FFMPEG_LINK_MODE="${FFMPEG_LINK_MODE:-static}"
JOBS="${JOBS:-$(nproc 2>/dev/null || echo 4)}"

BUILD_ROOT="${BUILD_ROOT:-${SCRIPT_DIR}/../../build/libmpv-windows-${ARCH}-${SHADER_COMPILER}}"
SRC_CACHE="${SRC_CACHE:-${BUILD_ROOT}/downloads}"
SRC_DIR="${BUILD_ROOT}/src"
PREFIX="${BUILD_ROOT}/prefix"
OUT_DIR="${OUT_DIR:-${SCRIPT_DIR}/../../dist/libmpv/windows-${ARCH}-${SHADER_COMPILER}}"

mkdir -p "${SRC_CACHE}" "${SRC_DIR}" "${PREFIX}" "${OUT_DIR}"

export PKG_CONFIG_PATH="${PREFIX}/lib/pkgconfig:${MINGW_PREFIX}/lib/pkgconfig"
export PATH="${PREFIX}/bin:${MINGW_PREFIX}/bin:${PATH}"

# Prefer clang in clang64, gcc in mingw64/ucrt64; keep flags clean for size.
CC="${CC:-$(command -v clang || command -v cc)}"
CXX="${CXX:-$(command -v clang++ || command -v c++)}"
export CC CXX
export CFLAGS="${CFLAGS:--O2 -ffunction-sections -fdata-sections}"
export CXXFLAGS="${CXXFLAGS:--O2 -ffunction-sections -fdata-sections}"
export LDFLAGS="${LDFLAGS:--Wl,--gc-sections}"

echo "==> Building Windows libmpv (MSYSTEM=${MSYSTEM:-unknown}, arch=${ARCH}, shader=${SHADER_COMPILER}, link=${FFMPEG_LINK_MODE})"

# 1. Fetch pinned upstream sources
FFMPEG_TAR="$(fetch_tarball ffmpeg "${FFMPEG_URL}" "${FFMPEG_SHA256}" "${SRC_CACHE}")"
MPV_TAR="$(fetch_tarball mpv "${MPV_URL}" "${MPV_SHA256}" "${SRC_CACHE}")"
PLACEBO_TAR="$(fetch_tarball libplacebo "${LIBPLACEBO_URL}" "${LIBPLACEBO_SHA256}" "${SRC_CACHE}")"
LIBASS_TAR="$(fetch_tarball libass "${LIBASS_URL}" "${LIBASS_SHA256}" "${SRC_CACHE}")"
DAV1D_TAR="$(fetch_tarball dav1d "${LIBDAV1D_URL}" "${LIBDAV1D_SHA256}" "${SRC_CACHE}")"
if [[ "${ENABLE_NVDEC}" == "1" ]]; then
  NVCODEC_TAR="$(fetch_tarball nv-codec-headers "${NV_CODEC_HEADERS_URL}" "${NV_CODEC_HEADERS_SHA256}" "${SRC_CACHE}")"
fi

extract_tarball "${DAV1D_TAR}" "${SRC_DIR}/dav1d"
extract_tarball "${LIBASS_TAR}" "${SRC_DIR}/libass"
extract_tarball "${PLACEBO_TAR}" "${SRC_DIR}/libplacebo"
extract_tarball "${FFMPEG_TAR}" "${SRC_DIR}/ffmpeg"
extract_tarball "${MPV_TAR}" "${SRC_DIR}/mpv"

if [[ "${ENABLE_NVDEC}" == "1" ]]; then
  extract_tarball "${NVCODEC_TAR}" "${SRC_DIR}/nv-codec-headers"
  make -C "${SRC_DIR}/nv-codec-headers" install PREFIX="${PREFIX}"
fi

# 2. Build libdav1d (static, playback-only AV1 SW decoder)
meson setup "${BUILD_ROOT}/dav1d" "${SRC_DIR}/dav1d" \
  --prefix="${PREFIX}" --libdir=lib --default-library=static --buildtype=release \
  -Denable_tools=false -Denable_tests=false -Denable_examples=false
ninja -C "${BUILD_ROOT}/dav1d" -j"${JOBS}" install

# 3. Build DirectWrite libass (no fontconfig, no GLib)
meson setup "${BUILD_ROOT}/libass" "${SRC_DIR}/libass" \
  --prefix="${PREFIX}" --libdir=lib --default-library=static --buildtype=release \
  -Dfontconfig=disabled -Ddirectwrite=enabled -Dcoretext=disabled \
  -Drequire-system-font-provider=true -Dtest=disabled -Dprofile=disabled -Dfuzz=disabled
ninja -C "${BUILD_ROOT}/libass" -j"${JOBS}" install

# 4. Build libplacebo with selectable shader compiler (shaderc vs glslang benchmark)
PLACEBO_SHADERC=disabled
PLACEBO_GLSLANG=disabled
if [[ "${SHADER_COMPILER}" == "shaderc" ]]; then
  PLACEBO_SHADERC=enabled
else
  PLACEBO_GLSLANG=enabled
fi

PLACEBO_VULKAN=disabled
if [[ "${ENABLE_VULKAN}" == "1" ]]; then
  PLACEBO_VULKAN=enabled
fi

populate_libplacebo_3rdparty "${SRC_DIR}/libplacebo" "${SRC_CACHE}"

meson setup "${BUILD_ROOT}/libplacebo" "${SRC_DIR}/libplacebo" \
  --prefix="${PREFIX}" --libdir=lib --default-library=static --buildtype=release \
  -Dd3d11=enabled -Dvulkan="${PLACEBO_VULKAN}" -Dopengl=enabled \
  -Dshaderc="${PLACEBO_SHADERC}" -Dglslang="${PLACEBO_GLSLANG}" \
  -Dlcms=disabled -Ddovi=enabled -Dlibdovi=disabled \
  -Ddemos=false -Dtests=false -Dbench=false -Dfuzz=false
ninja -C "${BUILD_ROOT}/libplacebo" -j"${JOBS}" install

# 5. Build minimal GPLv3 FFmpeg (SChannel TLS + D3D11VA/DXVA2; d3d11vpp RTX VSR/True HDR is mpv's own D3D11 filter)
FFMPEG_WIN_FLAGS=(
  "${FFMPEG_COMMON_FLAGS[@]}"
  --prefix="${PREFIX}"
  --cc="${CC}"
  --cxx="${CXX}"
  --enable-schannel
  --enable-d3d11va
  --enable-dxva2
  --enable-hwaccel=h264_d3d11va,h264_d3d11va2,hevc_d3d11va,hevc_d3d11va2,vp9_d3d11va,vp9_d3d11va2,av1_d3d11va,av1_d3d11va2,mpeg2_d3d11va,mpeg2_d3d11va2,vc1_d3d11va,vc1_d3d11va2,wmv3_d3d11va,wmv3_d3d11va2
  --enable-hwaccel=h264_dxva2,hevc_dxva2,vp9_dxva2,av1_dxva2,mpeg2_dxva2,vc1_dxva2,wmv3_dxva2
  --extra-cflags="${CFLAGS}"
  --extra-ldflags="${LDFLAGS}"
)
mapfile -t LINK_FLAGS < <(ffmpeg_link_flags)
FFMPEG_WIN_FLAGS+=("${LINK_FLAGS[@]}")

if [[ "${ENABLE_NVDEC}" == "1" ]]; then
  FFMPEG_WIN_FLAGS+=(--enable-ffnvcodec --enable-nvdec --enable-cuvid)
fi

assert_no_nonfree "${FFMPEG_WIN_FLAGS[@]}"

mkdir -p "${BUILD_ROOT}/ffmpeg"
(
  cd "${BUILD_ROOT}/ffmpeg"
  "${SRC_DIR}/ffmpeg/configure" "${FFMPEG_WIN_FLAGS[@]}"
  make -j"${JOBS}"
  make install
)

# 6. Build libmpv-2.dll (no cplayer, no Lua/JS, no GLib bloat)
# C driver links static C++ libplacebo.a; pass the matching C++ stdlib explicitly.
case "${MSYSTEM:-}" in
  CLANG64|CLANGARM64) MPV_CXX_STDLIB="-lc++" ;;
  *) MPV_CXX_STDLIB="-Wl,--push-state,--no-as-needed -lstdc++ -Wl,--pop-state" ;;
esac
MPV_FLAGS=(
  --prefix="${PREFIX}"
  --libdir=lib
  --buildtype=release
  -Dc_link_args="${LDFLAGS} ${MPV_CXX_STDLIB}"
  -Dlibmpv=true
  -Dcplayer=false
  -Dbuild-date=false
  -Dmanpage-build=disabled
  -Dhtml-build=disabled
  -Dpdf-build=disabled
  -Dlua=disabled
  -Djavascript=disabled
  -Dlibbluray=disabled
  -Ddvdnav=disabled
  -Dlibarchive=disabled
  -Dzimg=disabled
  -Drubberband=disabled
  -Duchardet=disabled
  -Dsixel=disabled
  -Dgl=enabled
  -Dd3d11=enabled
  -Ddirect3d=enabled
  -Dwasapi=enabled
  -Dvulkan="${PLACEBO_VULKAN}"
  # mpv/meson.build:1025 requires shaderc + spirv-cross for Windows d3d11 + hwdec_d3d11va
  # (libplacebo still honors PLACEBO_SHADERC / PLACEBO_GLSLANG independently).
  -Dshaderc=enabled
  -Dtests=false
)

for opt_pair in "libass:enabled" "libplacebo:enabled"; do
  opt_name="${opt_pair%%:*}"
  opt_val="${opt_pair#*:}"
  extra_opt="$(mpv_meson_opt_if_supported "${SRC_DIR}/mpv" "${opt_name}" "${opt_val}")"
  if [[ -n "${extra_opt}" ]]; then
    MPV_FLAGS+=("${extra_opt}")
  fi
done

meson setup "${BUILD_ROOT}/mpv" "${SRC_DIR}/mpv" "${MPV_FLAGS[@]}"
ninja -C "${BUILD_ROOT}/mpv" -j"${JOBS}" install

# 7. Stage runtime payload + transitive non-system MSYS2 DLL closure, then strip & audit CRT
rm -rf "${OUT_DIR:?}/"*
cp -f "${PREFIX}/bin/libmpv-2.dll" "${OUT_DIR}/libmpv-2.dll"
if [[ "${FFMPEG_LINK_MODE}" == "shared" ]]; then
  cp -f "${PREFIX}"/bin/av*.dll "${PREFIX}"/bin/sw*.dll "${OUT_DIR}/"
fi

OBJDUMP_BIN="$(command -v llvm-objdump || command -v objdump || true)"
if [[ -n "${OBJDUMP_BIN}" && -n "${MINGW_PREFIX:-}" ]]; then
  # Copy any transitive MSYS2/MinGW runtime DLLs (e.g. freetype/harfbuzz/libxml2/libc++/libwinpthread)
  # so libmpv-2.dll loads cleanly outside MSYS2 and size-report.json captures the true payload size.
  changed=1
  while [[ "${changed}" == "1" ]]; do
    changed=0
    for dll in "${OUT_DIR}"/*.dll; do
      while IFS= read -r imp; do
        [[ -z "${imp}" ]] && continue
        if [[ ! -f "${OUT_DIR}/${imp}" && -f "${MINGW_PREFIX}/bin/${imp}" ]]; then
          cp -f "${MINGW_PREFIX}/bin/${imp}" "${OUT_DIR}/${imp}"
          changed=1
        fi
      done < <("${OBJDUMP_BIN}" -p "${dll}" | awk '/DLL Name:/ {print $3}')
    done
  done
fi

STRIP_BIN="$(command -v llvm-strip || command -v strip)"
"${STRIP_BIN}" --strip-unneeded "${OUT_DIR}"/*.dll

# Verify CRT linkage (clang64/ucrt64 must link UCRT, not legacy msvcrt.dll) so Rust's setlocale(LC_NUMERIC, "C") matches.
if [[ -n "${OBJDUMP_BIN}" ]]; then
  "${OBJDUMP_BIN}" -p "${OUT_DIR}/libmpv-2.dll" | grep -i 'DLL Name:' > "${OUT_DIR}/dll-imports.txt" || true
  if [[ "${MSYSTEM:-}" == "CLANG64" || "${MSYSTEM:-}" == "UCRT64" ]]; then
    if grep -iq 'msvcrt\.dll' "${OUT_DIR}/dll-imports.txt"; then
      echo "ERROR: libmpv-2.dll unexpectedly links legacy msvcrt.dll under ${MSYSTEM}!" >&2
      exit 1
    fi
  fi
fi

# Capture FFmpeg build configuration for GPLv3 & nonfree audit
grep -E '^(FFMPEG_CONFIGURATION|configuration)' "${BUILD_ROOT}/ffmpeg/ffbuild/config.mak" > "${OUT_DIR}/ffmpeg-config.txt" || true

# 8. Emit size-report.json and ccs-manifest.json
emit_size_report "${OUT_DIR}/size-report.json" "windows" "${ARCH}" "${SHADER_COMPILER}" "${OUT_DIR}" "bundle"
emit_ccs_manifest "${OUT_DIR}/ccs-manifest.json" "windows" "${ARCH}" "${SRC_CACHE}" "0" "${SHADER_COMPILER}"

echo "==> Done: ${OUT_DIR}"
cat "${OUT_DIR}/size-report.json"
