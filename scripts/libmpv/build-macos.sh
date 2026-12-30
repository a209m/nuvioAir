#!/usr/bin/env bash
# Reproducible macOS single-arch (arm64|x86_64) Apple clang/libc++ build for
# NuvioAir's minimal GPLv3 libmpv.2.dylib.
#
# Reconciled PLAN.md TLS rule:
# - Uses bundled static OpenSSL 3.5.7 compiled with -fvisibility=hidden
#   (NOT deprecated SecureTransport).
# - Uses MoltenVK + libplacebo (-Dvulkan=enabled) for vo=gpu-next HDR/EDR.
# - CoreText libass (no GLib/fontconfig/X11/GnuTLS/libstdc++).
#
# Env knobs:
#   ARCH=arm64|x86_64                (default: uname -m)
#   SHADER_COMPILER=glslang|shaderc  (default: glslang)
#   STRICT_SHA256=0|1                (default: 1; set 0 for local dev only until pinned *_SHA256 digests are populated)
#   MACOSX_DEPLOYMENT_TARGET=12.0    (pinned floor)
#   BUILD_ROOT=<dir>
#   OUT_DIR=<dir>
#   JOBS=<n>

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/libmpv/common-ffmpeg-flags.sh
source "${SCRIPT_DIR}/common-ffmpeg-flags.sh"

ARCH="${ARCH:-$(uname -m)}"
case "${ARCH}" in
  arm64|x86_64) ;;
  *)
    echo "ERROR: Invalid ARCH='${ARCH}' (expected arm64|x86_64)" >&2
    exit 1
    ;;
esac

SHADER_COMPILER="${SHADER_COMPILER:-glslang}"
case "${SHADER_COMPILER}" in
  glslang|shaderc) ;;
  *)
    echo "ERROR: Invalid SHADER_COMPILER='${SHADER_COMPILER}' (expected glslang|shaderc)" >&2
    exit 1
    ;;
esac

export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-12.0}"
JOBS="${JOBS:-$(sysctl -n hw.ncpu 2>/dev/null || echo 4)}"
FFMPEG_LINK_MODE="${FFMPEG_LINK_MODE:-static}"

BUILD_ROOT="${BUILD_ROOT:-${SCRIPT_DIR}/../../build/libmpv-macos-${ARCH}-${SHADER_COMPILER}}"
SRC_CACHE="${SRC_CACHE:-${BUILD_ROOT}/downloads}"
SRC_DIR="${BUILD_ROOT}/src"
PREFIX="${BUILD_ROOT}/prefix"
OUT_DIR="${OUT_DIR:-${SCRIPT_DIR}/../../dist/libmpv/macos-${ARCH}-${SHADER_COMPILER}}"

mkdir -p "${SRC_CACHE}" "${SRC_DIR}" "${PREFIX}" "${OUT_DIR}"

CC="$(xcrun -f clang)"
CXX="$(xcrun -f clang++)"
SDKROOT="$(xcrun --sdk macosx --show-sdk-path)"
ARCH_FLAGS="-arch ${ARCH} -mmacosx-version-min=${MACOSX_DEPLOYMENT_TARGET} -isysroot ${SDKROOT}"
COMMON_CFLAGS="-O2 ${ARCH_FLAGS} -fvisibility=hidden"
COMMON_CXXFLAGS="-O2 ${ARCH_FLAGS} -stdlib=libc++ -fvisibility=hidden"
COMMON_LDFLAGS="${ARCH_FLAGS} -stdlib=libc++ -Wl,-dead_strip"

export CC CXX SDKROOT
BREW_PREFIX="$(brew --prefix 2>/dev/null || true)"
BREW_PC_PATHS=""
if [[ -n "${BREW_PREFIX}" ]]; then
  BREW_PC_PATHS="${BREW_PREFIX}/lib/pkgconfig:${BREW_PREFIX}/share/pkgconfig:${BREW_PREFIX}/opt/libxml2/lib/pkgconfig"
  COMMON_CFLAGS="${COMMON_CFLAGS} -I${BREW_PREFIX}/include"
  COMMON_CXXFLAGS="${COMMON_CXXFLAGS} -I${BREW_PREFIX}/include"
  COMMON_LDFLAGS="${COMMON_LDFLAGS} -L${BREW_PREFIX}/lib"
fi
export PKG_CONFIG_PATH="${PREFIX}/lib/pkgconfig${BREW_PC_PATHS:+:${BREW_PC_PATHS}}${PKG_CONFIG_PATH:+:${PKG_CONFIG_PATH}}"
export PATH="${PREFIX}/bin:${PATH}"

if [[ "${ARCH}" == "arm64" ]]; then
  OPENSSL_TARGET="darwin64-arm64-cc"
  FFMPEG_ARCH="aarch64"
  MESON_CROSS_ARGS=()
else
  OPENSSL_TARGET="darwin64-x86_64-cc"
  FFMPEG_ARCH="x86_64"
  MESON_CROSS_ARGS=()
fi

HOST_ARCH="$(uname -m)"
if [[ "${HOST_ARCH}" != "${ARCH}" ]]; then
  CROSS_FILE="${BUILD_ROOT}/meson-cross-${ARCH}.ini"
  cat > "${CROSS_FILE}" <<EOF
[binaries]
c = ['${CC}', '-arch', '${ARCH}']
cpp = ['${CXX}', '-arch', '${ARCH}']
ar = '$(xcrun -f ar)'
strip = '$(xcrun -f strip)'
pkg-config = 'pkg-config'

[host_machine]
system = 'darwin'
cpu_family = '${FFMPEG_ARCH}'
cpu = '${ARCH}'
endian = 'little'
EOF
  MESON_CROSS_ARGS=(--cross-file "${CROSS_FILE}")
fi

echo "==> Building macOS libmpv (arch=${ARCH}, min=${MACOSX_DEPLOYMENT_TARGET}, shader=${SHADER_COMPILER}, OpenSSL=${OPENSSL_VERSION} hidden)"

# 1. Fetch pinned upstream release tag tarballs (all 7 below + glad/fast_float in step 6 flow through fetch_tarball).
#    No commit SHAs are fabricated here; *_SHA256 digests in common-ffmpeg-flags.sh must be populated from verified CI fetches.
#    Pinned versions: openssl=${OPENSSL_VERSION}, dav1d=${LIBDAV1D_VERSION}, libass=${LIBASS_VERSION},
#    MoltenVK=v${MOLTENVK_VERSION}, libplacebo=v${LIBPLACEBO_VERSION}, ffmpeg=${FFMPEG_VERSION}, mpv=v${MPV_VERSION},
#    glad=v${GLAD_VERSION}, fast_float=v${FAST_FLOAT_VERSION}.
OPENSSL_TAR="$(fetch_tarball openssl "${OPENSSL_URL}" "${OPENSSL_SHA256}" "${SRC_CACHE}")"
DAV1D_TAR="$(fetch_tarball dav1d "${LIBDAV1D_URL}" "${LIBDAV1D_SHA256}" "${SRC_CACHE}")"
LIBASS_TAR="$(fetch_tarball libass "${LIBASS_URL}" "${LIBASS_SHA256}" "${SRC_CACHE}")"
MOLTENVK_TAR="$(fetch_tarball MoltenVK "${MOLTENVK_URL}" "${MOLTENVK_SHA256}" "${SRC_CACHE}")"
PLACEBO_TAR="$(fetch_tarball libplacebo "${LIBPLACEBO_URL}" "${LIBPLACEBO_SHA256}" "${SRC_CACHE}")"
FFMPEG_TAR="$(fetch_tarball ffmpeg "${FFMPEG_URL}" "${FFMPEG_SHA256}" "${SRC_CACHE}")"
MPV_TAR="$(fetch_tarball mpv "${MPV_URL}" "${MPV_SHA256}" "${SRC_CACHE}")"

extract_tarball "${OPENSSL_TAR}" "${SRC_DIR}/openssl"
extract_tarball "${DAV1D_TAR}" "${SRC_DIR}/dav1d"
extract_tarball "${LIBASS_TAR}" "${SRC_DIR}/libass"
extract_tarball "${MOLTENVK_TAR}" "${SRC_DIR}/MoltenVK"
extract_tarball "${PLACEBO_TAR}" "${SRC_DIR}/libplacebo"
extract_tarball "${FFMPEG_TAR}" "${SRC_DIR}/ffmpeg"
extract_tarball "${MPV_TAR}" "${SRC_DIR}/mpv"

# 2. Build static hidden-visibility OpenSSL 3.5.7 (prevents symbol clashes w/ P2P/system OpenSSL)
mkdir -p "${BUILD_ROOT}/openssl"
(
  cd "${BUILD_ROOT}/openssl"
  "${SRC_DIR}/openssl/Configure" "${OPENSSL_TARGET}" \
    --prefix="${PREFIX}" --libdir=lib \
    no-shared no-tests no-apps no-docs no-dso no-engine no-comp \
    CFLAGS="${COMMON_CFLAGS}" LDFLAGS="${ARCH_FLAGS}"
  make -j"${JOBS}"
  make install_sw
)

# 3. Build libdav1d (static)
meson setup "${BUILD_ROOT}/dav1d" "${SRC_DIR}/dav1d" ${MESON_CROSS_ARGS[@]+"${MESON_CROSS_ARGS[@]}"} \
  --prefix="${PREFIX}" --libdir=lib --default-library=static --buildtype=release \
  -Dc_args="${COMMON_CFLAGS}" -Dc_link_args="${COMMON_LDFLAGS}" \
  -Denable_tools=false -Denable_tests=false -Denable_examples=false
ninja -C "${BUILD_ROOT}/dav1d" -j"${JOBS}" install

# 4. Build CoreText libass (drops GLib/fontconfig/pcre2)
meson setup "${BUILD_ROOT}/libass" "${SRC_DIR}/libass" ${MESON_CROSS_ARGS[@]+"${MESON_CROSS_ARGS[@]}"} \
  --prefix="${PREFIX}" --libdir=lib --default-library=static --buildtype=release \
  -Dc_args="${COMMON_CFLAGS}" -Dc_link_args="${COMMON_LDFLAGS}" \
  -Dfontconfig=disabled -Ddirectwrite=disabled -Dcoretext=enabled \
  -Drequire-system-font-provider=true -Dtest=disabled -Dprofile=disabled -Dfuzz=disabled
ninja -C "${BUILD_ROOT}/libass" -j"${JOBS}" install

# 5. Build MoltenVK (single-arch dylib shipped alongside libmpv.2.dylib via @rpath)
#    Supply-chain note: ./fetchDependencies clones external repos pinned by MoltenVK v${MOLTENVK_VERSION}'s
#    ExternalRevisions/*_repo_revision files without local fetch_tarball SHA-256 verification.
(
  cd "${SRC_DIR}/MoltenVK"
  ./fetchDependencies --macos
  make macos
)
MVK_DYLIB="${SRC_DIR}/MoltenVK/Package/Release/MoltenVK/dynamic/dylib/macOS/libMoltenVK.dylib"
if [[ -f "${MVK_DYLIB}" ]]; then
  lipo "${MVK_DYLIB}" -thin "${ARCH}" -output "${PREFIX}/lib/libMoltenVK.dylib" 2>/dev/null \
    || cp -f "${MVK_DYLIB}" "${PREFIX}/lib/libMoltenVK.dylib"
  install_name_tool -id "@rpath/libMoltenVK.dylib" "${PREFIX}/lib/libMoltenVK.dylib"
else
  echo "ERROR: MoltenVK dylib not found at ${MVK_DYLIB}" >&2
  exit 1
fi

# 6. Build libplacebo with Vulkan (MoltenVK) + configurable shader compiler
PLACEBO_SHADERC=disabled
PLACEBO_GLSLANG=disabled
if [[ "${SHADER_COMPILER}" == "shaderc" ]]; then
  PLACEBO_SHADERC=enabled
else
  PLACEBO_GLSLANG=enabled
fi

populate_libplacebo_3rdparty "${SRC_DIR}/libplacebo" "${SRC_CACHE}"

meson setup "${BUILD_ROOT}/libplacebo" "${SRC_DIR}/libplacebo" ${MESON_CROSS_ARGS[@]+"${MESON_CROSS_ARGS[@]}"} \
  --prefix="${PREFIX}" --libdir=lib --default-library=static --buildtype=release \
  -Dc_args="${COMMON_CFLAGS}" -Dcpp_args="${COMMON_CXXFLAGS}" -Dc_link_args="${COMMON_LDFLAGS}" \
  -Dvulkan=enabled -Dopengl=enabled -Dd3d11=disabled \
  -Dshaderc="${PLACEBO_SHADERC}" -Dglslang="${PLACEBO_GLSLANG}" \
  -Dlcms=disabled -Ddovi=enabled -Dlibdovi=disabled \
  -Ddemos=false -Dtests=false -Dbench=false -Dfuzz=false
ninja -C "${BUILD_ROOT}/libplacebo" -j"${JOBS}" install

# 7. Build minimal GPLv3 FFmpeg (OpenSSL 3.5.7 hidden + VideoToolbox + AudioToolbox)
FFMPEG_MAC_FLAGS=(
  "${FFMPEG_COMMON_FLAGS[@]}"
  --prefix="${PREFIX}"
  --cc="${CC}"
  --cxx="${CXX}"
  --arch="${FFMPEG_ARCH}"
  --target-os=darwin
  --enable-openssl
  --enable-videotoolbox
  --enable-audiotoolbox
  --enable-hwaccel=h264_videotoolbox,hevc_videotoolbox,vp9_videotoolbox,av1_videotoolbox,mpeg2_videotoolbox,mpeg4_videotoolbox,prores_videotoolbox
  --extra-cflags="${COMMON_CFLAGS} -I${PREFIX}/include"
  --extra-ldflags="${COMMON_LDFLAGS} -L${PREFIX}/lib"
)
LINK_FLAGS=()
while IFS= read -r flag; do
  [[ -n "${flag}" ]] && LINK_FLAGS+=("${flag}")
done < <(ffmpeg_link_flags)
FFMPEG_MAC_FLAGS+=("${LINK_FLAGS[@]}")
if [[ "${HOST_ARCH}" != "${ARCH}" ]]; then
  FFMPEG_MAC_FLAGS+=(--enable-cross-compile)
fi

assert_no_nonfree "${FFMPEG_MAC_FLAGS[@]}"

mkdir -p "${BUILD_ROOT}/ffmpeg"
(
  cd "${BUILD_ROOT}/ffmpeg"
  "${SRC_DIR}/ffmpeg/configure" "${FFMPEG_MAC_FLAGS[@]}"
  make -j"${JOBS}"
  make install
)

# 8. Build libmpv.2.dylib (Cocoa + AVFoundation + CoreAudio + VideoToolbox PL/GL; zero X11/Lua/JS)
MPV_FLAGS=(
  ${MESON_CROSS_ARGS[@]+"${MESON_CROSS_ARGS[@]}"}
  --prefix="${PREFIX}"
  --libdir=lib
  --buildtype=release
  -Dc_args="${COMMON_CFLAGS}"
  -Dcpp_args="${COMMON_CXXFLAGS}"
  -Dc_link_args="${COMMON_LDFLAGS} -Wl,-rpath,@loader_path"
  -Dlibmpv=true
  -Dcplayer=false
  -Dbuild-date=false
  -Dmanpage-build=disabled
  -Dhtml-build=disabled
  -Dpdf-build=disabled
  -Dlua=disabled
  -Djavascript=disabled
  -Dx11=disabled
  -Dlibbluray=disabled
  -Ddvdnav=disabled
  -Dlibarchive=disabled
  -Dzimg=disabled
  -Drubberband=disabled
  -Duchardet=disabled
  -Dsixel=disabled
  -Dgl=enabled
  -Dcocoa=enabled
  -Davfoundation=enabled
  -Dcoreaudio=enabled
  -Dvideotoolbox-pl=enabled
  -Dvideotoolbox-gl=enabled
  -Dvulkan=enabled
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

# 9. Stage, bundle any non-system dylib deps, fix @rpath install names, strip, and enforce single-arch + hidden OpenSSL
rm -rf "${OUT_DIR:?}/"*
cp -f "${PREFIX}/lib/libmpv.2.dylib" "${OUT_DIR}/libmpv.2.dylib"
cp -f "${PREFIX}/lib/libMoltenVK.dylib" "${OUT_DIR}/libMoltenVK.dylib"
ln -sf libmpv.2.dylib "${OUT_DIR}/libmpv.dylib"

# Transitive closure copy for any non-system dylibs (e.g. Homebrew vulkan-loader/freetype/harfbuzz)
changed=1
while [[ "${changed}" == "1" ]]; do
  changed=0
  for dylib in "${OUT_DIR}"/*.dylib; do
    [[ -L "${dylib}" ]] && continue
    while IFS= read -r dep; do
      case "${dep}" in
        "${PREFIX}"/*|/opt/homebrew/*|/usr/local/*)
          dep_base="$(basename "${dep}")"
          if [[ ! -f "${OUT_DIR}/${dep_base}" ]]; then
            cp -fL "${dep}" "${OUT_DIR}/${dep_base}"
            chmod u+w "${OUT_DIR}/${dep_base}"
            changed=1
          fi
          ;;
      esac
    done < <(otool -L "${dylib}" | awk 'NR>1 {print $1}')
  done
done

for dylib in "${OUT_DIR}"/*.dylib; do
  [[ -L "${dylib}" ]] && continue
  base="$(basename "${dylib}")"
  install_name_tool -id "@rpath/${base}" "${dylib}"
  while IFS= read -r dep; do
    case "${dep}" in
      "${PREFIX}"/*|/opt/homebrew/*|/usr/local/*)
        dep_base="$(basename "${dep}")"
        install_name_tool -change "${dep}" "@rpath/${dep_base}" "${dylib}"
        ;;
    esac
  done < <(otool -L "${dylib}" | awk 'NR>1 {print $1}')
  # Hard gate: zero unrewritten Homebrew or build-prefix paths may remain
  if otool -L "${dylib}" | awk 'NR>1 {print $1}' | grep -E "^(${PREFIX}|/opt/homebrew|/usr/local)/" >/dev/null; then
    echo "ERROR: ${base} still links non-portable host paths!" >&2
    otool -L "${dylib}" >&2
    exit 1
  fi
  strip -x "${dylib}"
  # Re-apply ad-hoc code signature after install_name_tool + strip (required on Apple Silicon arm64 or dlopen SIGKILLs)
  codesign --force --sign - "${dylib}"
  # Hard single-arch gate (no universal fat Mach-O)
  got_archs="$(lipo -archs "${dylib}")"
  if [[ "${got_archs}" != "${ARCH}" ]]; then
    echo "ERROR: ${base} expected single arch '${ARCH}', got '${got_archs}'" >&2
    exit 1
  fi
done

# Verify OpenSSL symbols are NOT globally exported from libmpv.2.dylib
if nm -gU "${OUT_DIR}/libmpv.2.dylib" | grep -E ' _?(SSL_|EVP_|CRYPTO_|OPENSSL_)' >/dev/null; then
  echo "ERROR: OpenSSL symbols leaked in global export table of libmpv.2.dylib!" >&2
  exit 1
fi

grep -E '^(FFMPEG_CONFIGURATION|configuration)' "${BUILD_ROOT}/ffmpeg/ffbuild/config.mak" > "${OUT_DIR}/ffmpeg-config.txt" || true

emit_size_report "${OUT_DIR}/size-report.json" "macos" "${ARCH}" "${SHADER_COMPILER}" "${OUT_DIR}" "bundle"
emit_ccs_manifest "${OUT_DIR}/ccs-manifest.json" "macos" "${ARCH}" "${SRC_CACHE}" "1" "${SHADER_COMPILER}"

echo "==> Done: ${OUT_DIR}"
cat "${OUT_DIR}/size-report.json"
