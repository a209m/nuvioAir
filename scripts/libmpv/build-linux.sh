#!/usr/bin/env bash
# Linux libmpv build/verification script for NuvioAir.
#
# Modes:
#   --mode=verify-system  Verify distro libmpv.so.2 (DEB/RPM packaging; 0 B bundled).
#   --mode=bundle         Build trimmed GPLv3 libmpv.so.2 (AppImage/Flatpak) with
#                         hidden-visibility OpenSSL 3.5.7, VA-API, NVDEC, Vulkan,
#                         Wayland, X11, and libplacebo.
#
# Env knobs:
#   SHADER_COMPILER=glslang|shaderc  (default: glslang)
#   STRICT_SHA256=0|1                (default: 1; pass STRICT_SHA256=0 only during bootstrap digest discovery)

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/libmpv/common-ffmpeg-flags.sh
source "${SCRIPT_DIR}/common-ffmpeg-flags.sh"

MODE=""
for arg in "$@"; do
  case "${arg}" in
    --mode=verify-system) MODE="verify-system" ;;
    --mode=bundle) MODE="bundle" ;;
    *)
      echo "ERROR: Unknown argument '${arg}' (expected --mode=verify-system|--mode=bundle)" >&2
      exit 1
      ;;
  esac
done

if [[ -z "${MODE}" ]]; then
  echo "Usage: $0 --mode=verify-system | --mode=bundle" >&2
  exit 1
fi

ARCH="${ARCH:-$(uname -m)}"
SHADER_COMPILER="${SHADER_COMPILER:-glslang}"
OUT_DIR="${OUT_DIR:-${SCRIPT_DIR}/../../dist/libmpv/linux-${ARCH}-${MODE}}"
mkdir -p "${OUT_DIR}"

verify_system_libmpv() {
  echo "==> Verifying system libmpv2 via pkg-config, ldd, and exported symbols"
  if ! pkg-config --exists mpv; then
    echo "ERROR: pkg-config could not find 'mpv' (install libmpv-dev / mpv-devel)." >&2
    exit 1
  fi

  local mpv_ver libdir libmpv_path
  mpv_ver="$(pkg-config --modversion mpv)"
  libdir="$(pkg-config --variable=libdir mpv)"
  libmpv_path="$(find "${libdir}" -maxdepth 2 -name 'libmpv.so.2*' -print -quit 2>/dev/null || true)"
  if [[ -z "${libmpv_path}" ]]; then
    libmpv_path="$(ldconfig -p 2>/dev/null | awk '/libmpv\.so\.2/{print $4; exit}' || true)"
  fi
  if [[ -z "${libmpv_path}" || ! -e "${libmpv_path}" ]]; then
    echo "ERROR: libmpv.so.2 not found on system." >&2
    exit 1
  fi

  local resolved
  resolved="$(readlink -f "${libmpv_path}")"
  echo "    Found: ${resolved} (pkg-config mpv ${mpv_ver})"

  # Check unresolved shared library dependencies
  local missing
  missing="$(ldd "${resolved}" | grep 'not found' || true)"
  if [[ -n "${missing}" ]]; then
    echo "ERROR: Missing shared libraries for ${resolved}:" >&2
    echo "${missing}" >&2
    exit 1
  fi

  # Verify required C ABI symbols exist
  local required_syms=(
    mpv_client_api_version
    mpv_create
    mpv_initialize
    mpv_terminate_destroy
    mpv_set_option_string
    mpv_set_property_string
    mpv_get_property
    mpv_get_property_string
    mpv_command
    mpv_wait_event
    mpv_wakeup
    mpv_error_string
    mpv_free
    mpv_request_log_messages
    mpv_render_context_create
    mpv_render_context_render
    mpv_render_context_free
  )
  local sym_dump sym missing_syms=()
  if command -v nm >/dev/null 2>&1; then
    sym_dump="$(nm -D --defined-only "${resolved}")"
  else
    sym_dump="$(objdump -T "${resolved}")"
  fi
  for sym in "${required_syms[@]}"; do
    if ! grep -qw "${sym}" <<< "${sym_dump}"; then
      missing_syms+=("${sym}")
    fi
  done
  if (( ${#missing_syms[@]} > 0 )); then
    echo "ERROR: Missing required libmpv symbols: ${missing_syms[*]}" >&2
    exit 1
  fi

  # Emit DEB/RPM reports (0 bundled bytes)
  local py
  py="$(find_python)"
  "${py}" - "${OUT_DIR}/size-report.json" "${ARCH}" "${mpv_ver}" "${resolved}" <<'PY'
import json, pathlib, sys
out_json, arch, mpv_ver, resolved = sys.argv[1:5]
report = {
    "schema_version": 1,
    "platform": "linux",
    "arch": arch,
    "mode": "verify-system",
    "shader_compiler": "system",
    "system_libmpv_version": mpv_ver,
    "system_libmpv_path": resolved,
    "raw_bytes": 0,
    "raw_mib": 0.0,
    "lzma_xz_bytes": 0,
    "lzma_xz_mb": 0.0,
    "lzma_xz_mib": 0.0,
    "file_count": 0,
    "files": [],
}
pathlib.Path(out_json).write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
PY
  echo "${resolved}" > "${OUT_DIR}/system-libmpv-path.txt"
  echo "==> System libmpv OK (${mpv_ver}): ${resolved}"
}

build_bundled_libmpv() {
  case "${SHADER_COMPILER}" in
    glslang|shaderc) ;;
    *)
      echo "ERROR: Invalid SHADER_COMPILER='${SHADER_COMPILER}' (expected glslang|shaderc)" >&2
      exit 1
      ;;
  esac

  local JOBS="${JOBS:-$(nproc 2>/dev/null || echo 4)}"
  local FFMPEG_LINK_MODE="${FFMPEG_LINK_MODE:-static}"
  local BUILD_ROOT="${BUILD_ROOT:-${SCRIPT_DIR}/../../build/libmpv-linux-${ARCH}-${SHADER_COMPILER}}"
  local SRC_CACHE="${SRC_CACHE:-${BUILD_ROOT}/downloads}"
  local SRC_DIR="${BUILD_ROOT}/src"
  local PREFIX="${BUILD_ROOT}/prefix"

  mkdir -p "${SRC_CACHE}" "${SRC_DIR}" "${PREFIX}"

  export PKG_CONFIG_PATH="${PREFIX}/lib/pkgconfig"
  export PATH="${PREFIX}/bin:${PATH}"
  export CFLAGS="${CFLAGS:--O2 -fPIC -fvisibility=hidden -ffunction-sections -fdata-sections}"
  export CXXFLAGS="${CXXFLAGS:--O2 -fPIC -fvisibility=hidden -ffunction-sections -fdata-sections}"
  export LDFLAGS="${LDFLAGS:--Wl,--gc-sections -Wl,--exclude-libs,ALL}"

  echo "==> Building bundled Linux libmpv (arch=${ARCH}, shader=${SHADER_COMPILER}, OpenSSL=${OPENSSL_VERSION} hidden)"

  local OPENSSL_TAR DAV1D_TAR LIBASS_TAR PLACEBO_TAR FFMPEG_TAR MPV_TAR NVCODEC_TAR
  OPENSSL_TAR="$(fetch_tarball openssl "${OPENSSL_URL}" "${OPENSSL_SHA256}" "${SRC_CACHE}")"
  DAV1D_TAR="$(fetch_tarball dav1d "${LIBDAV1D_URL}" "${LIBDAV1D_SHA256}" "${SRC_CACHE}")"
  LIBASS_TAR="$(fetch_tarball libass "${LIBASS_URL}" "${LIBASS_SHA256}" "${SRC_CACHE}")"
  PLACEBO_TAR="$(fetch_tarball libplacebo "${LIBPLACEBO_URL}" "${LIBPLACEBO_SHA256}" "${SRC_CACHE}")"
  FFMPEG_TAR="$(fetch_tarball ffmpeg "${FFMPEG_URL}" "${FFMPEG_SHA256}" "${SRC_CACHE}")"
  MPV_TAR="$(fetch_tarball mpv "${MPV_URL}" "${MPV_SHA256}" "${SRC_CACHE}")"
  NVCODEC_TAR="$(fetch_tarball nv-codec-headers "${NV_CODEC_HEADERS_URL}" "${NV_CODEC_HEADERS_SHA256}" "${SRC_CACHE}")"

  extract_tarball "${OPENSSL_TAR}" "${SRC_DIR}/openssl"
  extract_tarball "${DAV1D_TAR}" "${SRC_DIR}/dav1d"
  extract_tarball "${LIBASS_TAR}" "${SRC_DIR}/libass"
  extract_tarball "${PLACEBO_TAR}" "${SRC_DIR}/libplacebo"
  extract_tarball "${FFMPEG_TAR}" "${SRC_DIR}/ffmpeg"
  extract_tarball "${MPV_TAR}" "${SRC_DIR}/mpv"
  extract_tarball "${NVCODEC_TAR}" "${SRC_DIR}/nv-codec-headers"

  make -C "${SRC_DIR}/nv-codec-headers" install PREFIX="${PREFIX}"

  # 1. Static hidden-visibility OpenSSL 3.5.7
  mkdir -p "${BUILD_ROOT}/openssl"
  local OPENSSL_TARGET="linux-x86_64"
  [[ "${ARCH}" == "aarch64" || "${ARCH}" == "arm64" ]] && OPENSSL_TARGET="linux-aarch64"
  (
    cd "${BUILD_ROOT}/openssl"
    "${SRC_DIR}/openssl/Configure" "${OPENSSL_TARGET}" \
      --prefix="${PREFIX}" --libdir=lib \
      no-shared no-tests no-apps no-docs no-dso no-engine no-comp \
      CFLAGS="${CFLAGS}"
    make -j"${JOBS}"
    make install_sw
  )

  # 2. Static libdav1d
  meson setup "${BUILD_ROOT}/dav1d" "${SRC_DIR}/dav1d" \
    --prefix="${PREFIX}" --libdir=lib --default-library=static --buildtype=release \
    -Dc_args="${CFLAGS}" -Denable_tools=false -Denable_tests=false -Denable_examples=false
  ninja -C "${BUILD_ROOT}/dav1d" -j"${JOBS}" install

  # 2b. Static libass (ensures pinned version matches ccs-manifest.json)
  meson setup "${BUILD_ROOT}/libass" "${SRC_DIR}/libass" \
    --prefix="${PREFIX}" --libdir=lib --default-library=static --buildtype=release \
    -Dc_args="${CFLAGS}" -Dfontconfig=enabled -Dtest=disabled -Dprofile=disabled -Dfuzz=disabled
  ninja -C "${BUILD_ROOT}/libass" -j"${JOBS}" install

  # 3. Static libplacebo (Vulkan + OpenGL + selectable shader compiler)
  local PLACEBO_SHADERC=disabled PLACEBO_GLSLANG=disabled
  if [[ "${SHADER_COMPILER}" == "shaderc" ]]; then
    PLACEBO_SHADERC=enabled
  else
    PLACEBO_GLSLANG=enabled
  fi
  populate_libplacebo_3rdparty "${SRC_DIR}/libplacebo" "${SRC_CACHE}"

  meson setup "${BUILD_ROOT}/libplacebo" "${SRC_DIR}/libplacebo" \
    --prefix="${PREFIX}" --libdir=lib --default-library=static --buildtype=release \
    -Dc_args="${CFLAGS}" -Dcpp_args="${CXXFLAGS}" \
    -Dvulkan=enabled -Dopengl=enabled -Dd3d11=disabled \
    -Dshaderc="${PLACEBO_SHADERC}" -Dglslang="${PLACEBO_GLSLANG}" \
    -Dlcms=disabled -Ddovi=enabled -Dlibdovi=disabled \
    -Ddemos=false -Dtests=false -Dbench=false -Dfuzz=false
  ninja -C "${BUILD_ROOT}/libplacebo" -j"${JOBS}" install

  # 4. Minimal GPLv3 FFmpeg (OpenSSL 3.5.7 hidden + VA-API + NVDEC)
  local FFMPEG_LIN_FLAGS=(
    "${FFMPEG_COMMON_FLAGS[@]}"
    --prefix="${PREFIX}"
    --enable-openssl
    --enable-vaapi
    --enable-ffnvcodec
    --enable-nvdec
    --enable-cuvid
    --enable-hwaccel=h264_vaapi,hevc_vaapi,vp9_vaapi,av1_vaapi,mpeg2_vaapi,h264_nvdec,hevc_nvdec,vp9_nvdec,av1_nvdec,mpeg2_nvdec,vc1_nvdec
    --enable-pic
    --extra-cflags="${CFLAGS} -I${PREFIX}/include"
    --extra-ldflags="${LDFLAGS} -L${PREFIX}/lib"
  )
  local LINK_FLAGS=()
  mapfile -t LINK_FLAGS < <(ffmpeg_link_flags)
  FFMPEG_LIN_FLAGS+=("${LINK_FLAGS[@]}")

  assert_no_nonfree "${FFMPEG_LIN_FLAGS[@]}"

  mkdir -p "${BUILD_ROOT}/ffmpeg"
  (
    cd "${BUILD_ROOT}/ffmpeg"
    "${SRC_DIR}/ffmpeg/configure" "${FFMPEG_LIN_FLAGS[@]}"
    make -j"${JOBS}"
    make install
  )

  # 5. Build libmpv.so.2 (VA-API, NVDEC, Vulkan, Wayland, X11, libplacebo)
  local MPV_FLAGS=(
    --prefix="${PREFIX}"
    --libdir=lib
    --buildtype=release
    -Dc_args="${CFLAGS}"
    -Dc_link_args="${LDFLAGS} -Wl,-rpath,\$ORIGIN -Wl,--push-state,--no-as-needed -lstdc++ -Wl,--pop-state"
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
    -Dsixel=disabled
    -Dgl=enabled
    -Degl=enabled
    -Dwayland=enabled
    -Dx11=enabled
    -Dvulkan=enabled
    -Dvaapi=enabled
    -Dcuda-hwaccel=enabled
    -Dtests=false
  )

  local opt_pair opt_name opt_val extra_opt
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

  rm -rf "${OUT_DIR:?}/"*
  cp -a "${PREFIX}"/lib/libmpv.so* "${OUT_DIR}/"
  local f
  for f in "${OUT_DIR}"/libmpv.so.*; do
    [[ -L "${f}" || ! -f "${f}" ]] && continue
    strip --strip-unneeded "${f}"
  done

  # Verify OpenSSL symbols are NOT leaked into dynamic symbol table
  if nm -D --defined-only "${OUT_DIR}"/libmpv.so.2.* 2>/dev/null | grep -E ' (SSL_|EVP_|CRYPTO_|OPENSSL_)' >/dev/null; then
    echo "ERROR: OpenSSL symbols leaked in dynamic symbol table of libmpv.so.2!" >&2
    exit 1
  fi

  grep -E '^(FFMPEG_CONFIGURATION|configuration)' "${BUILD_ROOT}/ffmpeg/ffbuild/config.mak" > "${OUT_DIR}/ffmpeg-config.txt" || true

  emit_size_report "${OUT_DIR}/size-report.json" "linux" "${ARCH}" "${SHADER_COMPILER}" "${OUT_DIR}" "bundle"
  emit_ccs_manifest "${OUT_DIR}/ccs-manifest.json" "linux" "${ARCH}" "${SRC_CACHE}" "1" "${SHADER_COMPILER}"

  echo "==> Done: ${OUT_DIR}"
  cat "${OUT_DIR}/size-report.json"
}

if [[ "${MODE}" == "verify-system" ]]; then
  verify_system_libmpv
else
  build_bundled_libmpv
fi
