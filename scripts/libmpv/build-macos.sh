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
COMMON_LDFLAGS="${ARCH_FLAGS} -Wl,-dead_strip"
COMMON_CXX_LDFLAGS="${ARCH_FLAGS} -stdlib=libc++ -Wl,-dead_strip"

export CC CXX SDKROOT
export PKG_CONFIG_LIBDIR="${PREFIX}/lib/pkgconfig"
export PKG_CONFIG_PATH="${PREFIX}/lib/pkgconfig"
export PATH="${PREFIX}/bin:${PATH}"
export LIBRARY_PATH="${PREFIX}/lib${LIBRARY_PATH:+:${LIBRARY_PATH}}"
export CPATH="${PREFIX}/include${CPATH:+:${CPATH}}"

mkdir -p "${PREFIX}/lib/pkgconfig" "${PREFIX}/include"
cat > "${PREFIX}/lib/pkgconfig/libxml-2.0.pc" <<EOF
prefix=/usr
exec_prefix=\${prefix}
libdir=${SDKROOT}/usr/lib
includedir=${SDKROOT}/usr/include/libxml2

Name: libXML
Version: 2.9.13
Description: macOS SDK libxml2
Libs: -lxml2
Cflags: -I${SDKROOT}/usr/include/libxml2
EOF

cat > "${PREFIX}/lib/pkgconfig/zlib.pc" <<EOF
prefix=/usr
exec_prefix=\${prefix}
libdir=${SDKROOT}/usr/lib
includedir=${SDKROOT}/usr/include

Name: zlib
Description: macOS SDK zlib
Version: 1.2.12
Libs: -lz
Cflags:
EOF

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

# 1. Fetch pinned upstream release tag tarballs hermetically (zero Homebrew deps).
if [[ "${ARCH}" == "x86_64" ]] && [[ ! -x "${PREFIX}/bin/nasm" ]]; then
  NASM_TAR="$(fetch_tarball nasm "${NASM_URL}" "${NASM_SHA256}" "${SRC_CACHE}")"
  extract_tarball "${NASM_TAR}" "${SRC_DIR}/nasm"
  (
    cd "${SRC_DIR}/nasm"
    ./configure --prefix="${PREFIX}"
    make -j"${JOBS}"
    make install
  )
fi

OPENSSL_TAR="$(fetch_tarball openssl "${OPENSSL_URL}" "${OPENSSL_SHA256}" "${SRC_CACHE}")"
DAV1D_TAR="$(fetch_tarball dav1d "${LIBDAV1D_URL}" "${LIBDAV1D_SHA256}" "${SRC_CACHE}")"
LIBASS_TAR="$(fetch_tarball libass "${LIBASS_URL}" "${LIBASS_SHA256}" "${SRC_CACHE}")"
FREETYPE_TAR="$(fetch_tarball freetype "${FREETYPE_URL}" "${FREETYPE_SHA256}" "${SRC_CACHE}")"
FRIBIDI_TAR="$(fetch_tarball fribidi "${FRIBIDI_URL}" "${FRIBIDI_SHA256}" "${SRC_CACHE}")"
HARFBUZZ_TAR="$(fetch_tarball harfbuzz "${HARFBUZZ_URL}" "${HARFBUZZ_SHA256}" "${SRC_CACHE}")"
LIBUNIBREAK_TAR="$(fetch_tarball libunibreak "${LIBUNIBREAK_URL}" "${LIBUNIBREAK_SHA256}" "${SRC_CACHE}")"
MOLTENVK_TAR="$(fetch_tarball MoltenVK "${MOLTENVK_URL}" "${MOLTENVK_SHA256}" "${SRC_CACHE}")"
PLACEBO_TAR="$(fetch_tarball libplacebo "${LIBPLACEBO_URL}" "${LIBPLACEBO_SHA256}" "${SRC_CACHE}")"
FFMPEG_TAR="$(fetch_tarball ffmpeg "${FFMPEG_URL}" "${FFMPEG_SHA256}" "${SRC_CACHE}")"
MPV_TAR="$(fetch_tarball mpv "${MPV_URL}" "${MPV_SHA256}" "${SRC_CACHE}")"
if [[ "${SHADER_COMPILER}" == "glslang" ]]; then
  GLSLANG_TAR="$(fetch_tarball glslang "${GLSLANG_URL}" "${GLSLANG_SHA256}" "${SRC_CACHE}")"
fi

extract_tarball "${OPENSSL_TAR}" "${SRC_DIR}/openssl"
extract_tarball "${DAV1D_TAR}" "${SRC_DIR}/dav1d"
extract_tarball "${LIBASS_TAR}" "${SRC_DIR}/libass"
extract_tarball "${FREETYPE_TAR}" "${SRC_DIR}/freetype"
extract_tarball "${FRIBIDI_TAR}" "${SRC_DIR}/fribidi"
extract_tarball "${HARFBUZZ_TAR}" "${SRC_DIR}/harfbuzz"
extract_tarball "${LIBUNIBREAK_TAR}" "${SRC_DIR}/libunibreak"
extract_tarball "${MOLTENVK_TAR}" "${SRC_DIR}/MoltenVK"
extract_tarball "${PLACEBO_TAR}" "${SRC_DIR}/libplacebo"
extract_tarball "${FFMPEG_TAR}" "${SRC_DIR}/ffmpeg"
extract_tarball "${MPV_TAR}" "${SRC_DIR}/mpv"
if [[ "${SHADER_COMPILER}" == "glslang" ]]; then
  extract_tarball "${GLSLANG_TAR}" "${SRC_DIR}/glslang"
fi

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

# 3b. Build static text stack (freetype, fribidi, harfbuzz w/o glib/cairo/icu, libunibreak)
meson setup "${BUILD_ROOT}/freetype" "${SRC_DIR}/freetype" ${MESON_CROSS_ARGS[@]+"${MESON_CROSS_ARGS[@]}"} \
  --prefix="${PREFIX}" --libdir=lib --default-library=static --buildtype=release \
  -Dc_args="${COMMON_CFLAGS}" -Dc_link_args="${COMMON_LDFLAGS}" \
  -Dzlib=system -Dbzip2=disabled -Dpng=disabled -Dharfbuzz=disabled -Dbrotli=disabled -Dtests=disabled
ninja -C "${BUILD_ROOT}/freetype" -j"${JOBS}" install

meson setup "${BUILD_ROOT}/fribidi" "${SRC_DIR}/fribidi" ${MESON_CROSS_ARGS[@]+"${MESON_CROSS_ARGS[@]}"} \
  --prefix="${PREFIX}" --libdir=lib --default-library=static --buildtype=release \
  -Dc_args="${COMMON_CFLAGS}" -Dc_link_args="${COMMON_LDFLAGS}" \
  -Ddocs=false -Dtests=false -Dbin=false
ninja -C "${BUILD_ROOT}/fribidi" -j"${JOBS}" install

meson setup "${BUILD_ROOT}/harfbuzz" "${SRC_DIR}/harfbuzz" ${MESON_CROSS_ARGS[@]+"${MESON_CROSS_ARGS[@]}"} \
  --prefix="${PREFIX}" --libdir=lib --default-library=static --buildtype=release \
  -Dc_args="${COMMON_CFLAGS}" -Dcpp_args="${COMMON_CXXFLAGS}" \
  -Dc_link_args="${COMMON_LDFLAGS}" -Dcpp_link_args="${COMMON_CXX_LDFLAGS}" \
  -Dglib=disabled -Dgobject=disabled -Dcairo=disabled -Dchafa=disabled \
  -Dicu=disabled -Dgraphite=disabled -Dgraphite2=disabled \
  -Dcoretext=enabled -Dfreetype=enabled \
  -Dtests=disabled -Ddocs=disabled -Dutilities=disabled -Dintrospection=disabled
ninja -C "${BUILD_ROOT}/harfbuzz" -j"${JOBS}" install

LIBUNIBREAK_HOST_ARGS=()
if [[ "${HOST_ARCH}" != "${ARCH}" ]]; then
  LIBUNIBREAK_HOST_ARGS=(--host="${ARCH}-apple-darwin")
fi
mkdir -p "${BUILD_ROOT}/libunibreak"
(
  cd "${BUILD_ROOT}/libunibreak"
  "${SRC_DIR}/libunibreak/configure" ${LIBUNIBREAK_HOST_ARGS[@]+"${LIBUNIBREAK_HOST_ARGS[@]}"} \
    --prefix="${PREFIX}" --libdir="${PREFIX}/lib" --enable-static --disable-shared \
    CFLAGS="${COMMON_CFLAGS}" LDFLAGS="${COMMON_LDFLAGS}"
  make -j"${JOBS}"
  make install
)

# 4. Build CoreText libass (drops GLib/fontconfig/pcre2)
meson setup "${BUILD_ROOT}/libass" "${SRC_DIR}/libass" ${MESON_CROSS_ARGS[@]+"${MESON_CROSS_ARGS[@]}"} \
  --prefix="${PREFIX}" --libdir=lib --default-library=static --buildtype=release \
  -Dc_args="${COMMON_CFLAGS} -I${PREFIX}/include" -Dc_link_args="${COMMON_LDFLAGS} -L${PREFIX}/lib" \
  -Dfontconfig=disabled -Ddirectwrite=disabled -Dcoretext=enabled \
  -Drequire-system-font-provider=true -Dtest=disabled -Dprofile=disabled -Dfuzz=disabled
ninja -C "${BUILD_ROOT}/libass" -j"${JOBS}" install

# 5. Build MoltenVK (single-arch dylib shipped alongside libmpv.2.dylib via @rpath)
#    All External dependencies are verified against ExternalRevisions/*_repo_revision and
#    downloaded via fetch_tarball with pinned SHA-256 digests instead of running ./fetchDependencies.
verify_moltenvk_revision() {
  local mvk_dir="$1" name="$2" expected_rev="$3"
  local rev_file="${mvk_dir}/ExternalRevisions/${name}_repo_revision"
  if [[ ! -f "${rev_file}" ]]; then
    echo "ERROR: MoltenVK revision file missing: ${rev_file}" >&2
    return 1
  fi
  local actual_rev
  actual_rev="$(tr -d '[:space:]' < "${rev_file}")"
  if [[ "${actual_rev}" != "${expected_rev}" ]]; then
    echo "ERROR: MoltenVK ${name} revision mismatch: ExternalRevisions has ${actual_rev}, pinned ${expected_rev}; refresh MOLTENVK_* pins." >&2
    return 1
  fi
}

stage_moltenvk_dep() {
  local mvk_dir="$1" cache_dir="$2" name="$3" url="$4" sha256="$5" dest_rel="$6"
  local archive
  archive="$(fetch_tarball "MoltenVK-${name}" "${url}" "${sha256}" "${cache_dir}")"
  extract_tarball "${archive}" "${mvk_dir}/${dest_rel}"
}

populate_moltenvk_external_deps() {
  local mvk_dir="$1" cache_dir="$2"
  verify_moltenvk_revision "${mvk_dir}" "cereal" "${MOLTENVK_CEREAL_REV}"
  verify_moltenvk_revision "${mvk_dir}" "Vulkan-Headers" "${MOLTENVK_VULKAN_HEADERS_REV}"
  verify_moltenvk_revision "${mvk_dir}" "SPIRV-Cross" "${MOLTENVK_SPIRV_CROSS_REV}"
  verify_moltenvk_revision "${mvk_dir}" "SPIRV-Tools" "${MOLTENVK_SPIRV_TOOLS_REV}"
  verify_moltenvk_revision "${mvk_dir}" "SPIRV-Headers" "${MOLTENVK_SPIRV_HEADERS_REV}"
  verify_moltenvk_revision "${mvk_dir}" "Vulkan-Tools" "${MOLTENVK_VULKAN_TOOLS_REV}"
  verify_moltenvk_revision "${mvk_dir}" "Volk" "${MOLTENVK_VOLK_REV}"

  rm -rf "${mvk_dir}/External"
  mkdir -p "${mvk_dir}/External"

  # Extract SPIRV-Tools before SPIRV-Headers because extract_tarball wipes its destination directory.
  stage_moltenvk_dep "${mvk_dir}" "${cache_dir}" "cereal" "${MOLTENVK_CEREAL_URL}" "${MOLTENVK_CEREAL_SHA256}" "External/cereal"
  stage_moltenvk_dep "${mvk_dir}" "${cache_dir}" "Vulkan-Headers" "${MOLTENVK_VULKAN_HEADERS_URL}" "${MOLTENVK_VULKAN_HEADERS_SHA256}" "External/Vulkan-Headers"
  stage_moltenvk_dep "${mvk_dir}" "${cache_dir}" "SPIRV-Cross" "${MOLTENVK_SPIRV_CROSS_URL}" "${MOLTENVK_SPIRV_CROSS_SHA256}" "External/SPIRV-Cross"
  stage_moltenvk_dep "${mvk_dir}" "${cache_dir}" "SPIRV-Tools" "${MOLTENVK_SPIRV_TOOLS_URL}" "${MOLTENVK_SPIRV_TOOLS_SHA256}" "External/SPIRV-Tools"
  stage_moltenvk_dep "${mvk_dir}" "${cache_dir}" "SPIRV-Headers" "${MOLTENVK_SPIRV_HEADERS_URL}" "${MOLTENVK_SPIRV_HEADERS_SHA256}" "External/SPIRV-Tools/external/spirv-headers"
  stage_moltenvk_dep "${mvk_dir}" "${cache_dir}" "Vulkan-Tools" "${MOLTENVK_VULKAN_TOOLS_URL}" "${MOLTENVK_VULKAN_TOOLS_SHA256}" "External/Vulkan-Tools"
  stage_moltenvk_dep "${mvk_dir}" "${cache_dir}" "Volk" "${MOLTENVK_VOLK_URL}" "${MOLTENVK_VOLK_SHA256}" "External/Volk"

  unzip -q -o "${mvk_dir}/Templates/spirv-tools/build.zip" -d "${mvk_dir}/External/SPIRV-Tools"
  rm -rf "${mvk_dir}/External/SPIRV-Tools/__MACOSX"

  (
    cd "${mvk_dir}"
    xcodebuild -project ExternalDependencies.xcodeproj \
      -scheme ExternalDependencies-macOS \
      -destination "generic/platform=macOS" \
      -configuration Release \
      -derivedDataPath "${mvk_dir}/External/build" \
      SKIP_PACKAGING=Y \
      build
    export PROJECT_DIR="." CONFIGURATION="Release" SKIP_PACKAGING="" KEEP_CACHE=""
    set +u
    . "./Scripts/create_ext_lib_xcframeworks.sh"
    . "./Scripts/package_ext_libs_finish.sh"
    set -u
  )
}

(
  cd "${SRC_DIR}/MoltenVK"
  populate_moltenvk_external_deps "${SRC_DIR}/MoltenVK" "${SRC_CACHE}"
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

# 6. Build static glslang (when selected) + libplacebo with MoltenVK & bundled Vulkan headers
if [[ "${SHADER_COMPILER}" == "glslang" ]]; then
  cmake -S "${SRC_DIR}/glslang" -B "${BUILD_ROOT}/glslang" -G Ninja \
    -DCMAKE_INSTALL_PREFIX="${PREFIX}" \
    -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_OSX_ARCHITECTURES="${ARCH}" \
    -DCMAKE_OSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET}" \
    -DCMAKE_C_FLAGS="${COMMON_CFLAGS}" \
    -DCMAKE_CXX_FLAGS="${COMMON_CXXFLAGS}" \
    -DBUILD_SHARED_LIBS=OFF \
    -DBUILD_EXTERNAL=OFF \
    -DENABLE_OPT=OFF \
    -DENABLE_GLSLANG_BINARIES=OFF \
    -DGLSLANG_TESTS=OFF \
    -DALLOW_EXTERNAL_SPIRV_TOOLS=OFF
  ninja -C "${BUILD_ROOT}/glslang" -j"${JOBS}" install
fi

PLACEBO_SHADERC=disabled
PLACEBO_GLSLANG=disabled
if [[ "${SHADER_COMPILER}" == "shaderc" ]]; then
  PLACEBO_SHADERC=enabled
else
  PLACEBO_GLSLANG=enabled
fi

populate_libplacebo_3rdparty "${SRC_DIR}/libplacebo" "${SRC_CACHE}"

# Expose pinned Vulkan headers and link directly to bundled libMoltenVK (no Homebrew vulkan-loader/ICD lookup).
cp -Rf "${SRC_DIR}/libplacebo/3rdparty/Vulkan-Headers/include/vulkan" "${PREFIX}/include/"
cp -Rf "${SRC_DIR}/libplacebo/3rdparty/Vulkan-Headers/include/vk_video" "${PREFIX}/include/"
cat > "${PREFIX}/lib/pkgconfig/vulkan.pc" <<EOF
prefix=${PREFIX}
exec_prefix=\${prefix}
libdir=\${prefix}/lib
includedir=\${prefix}/include

Name: Vulkan
Description: Bundled Vulkan headers linked directly to MoltenVK
Version: ${VULKAN_HEADERS_VERSION}
Libs: -L\${libdir} -lMoltenVK
Cflags: -I\${includedir}
EOF

# libplacebo v7.360.1 omits `dirs: vulkan_lib_dirs` for glslang and glslang-default-resource-limits,
# causing `__Z19GetDefaultResourcesv` to be missing at dlopen time on macOS.
if [[ "${SHADER_COMPILER}" == "glslang" ]]; then
  "$(find_python)" - "${SRC_DIR}/libplacebo/src/glsl/meson.build" <<'PY'
import pathlib, sys
p = pathlib.Path(sys.argv[1])
text = p.read_text(encoding="utf-8")
old_init = (
    "  glslang_deps = [\n"
    "    cxx.find_library('glslang-default-resource-limits', required: false)\n"
    "  ]"
)
new_init = "  glslang_deps = []"
old_find = "    glslang_deps += cxx.find_library('glslang', required: required, static: static)"
new_find = (
    "    glslang_deps += cxx.find_library('glslang', required: required, static: static, dirs: vulkan_lib_dirs)\n"
    "    glslang_deps += cxx.find_library('glslang-default-resource-limits', required: required, static: static, dirs: vulkan_lib_dirs)"
)
if new_find not in text:
    if text.count(old_init) != 1 or text.count(old_find) != 1:
        raise SystemExit(f"ERROR: expected glslang find_library snippets not unique/found in {p}")
    text = text.replace(old_init, new_init, 1).replace(old_find, new_find, 1)
    p.write_text(text, encoding="utf-8")
PY
fi

meson setup "${BUILD_ROOT}/libplacebo" "${SRC_DIR}/libplacebo" ${MESON_CROSS_ARGS[@]+"${MESON_CROSS_ARGS[@]}"} \
  --prefix="${PREFIX}" --libdir=lib --default-library=static --buildtype=release \
  -Dvulkan-sdk="${PREFIX}" -Dprefer_static=true \
  -Dc_args="${COMMON_CFLAGS} -I${PREFIX}/include" -Dcpp_args="${COMMON_CXXFLAGS} -I${PREFIX}/include" \
  -Dc_link_args="${COMMON_LDFLAGS} -L${PREFIX}/lib" -Dcpp_link_args="${COMMON_CXX_LDFLAGS} -L${PREFIX}/lib" \
  -Dvulkan=enabled -Dopengl=enabled -Dd3d11=disabled \
  -Dshaderc="${PLACEBO_SHADERC}" -Dglslang="${PLACEBO_GLSLANG}" \
  -Dlcms=disabled -Ddovi=enabled -Dlibdovi=disabled \
  -Ddemos=false -Dtests=false -Dbench=false -Dfuzz=false
ninja -C "${BUILD_ROOT}/libplacebo" -j"${JOBS}" install

if [[ "${SHADER_COMPILER}" == "glslang" ]]; then
  PLACEBO_PC="${PREFIX}/lib/pkgconfig/libplacebo.pc"
  if ! grep -qE '(libglslang\.a|-lglslang([[:space:]]|$))' "${PLACEBO_PC}" \
    || ! grep -qE '(libglslang-default-resource-limits\.a|-lglslang-default-resource-limits([[:space:]]|$))' "${PLACEBO_PC}"; then
    echo "ERROR: libplacebo.pc missing glslang or glslang-default-resource-limits linkage!" >&2
    cat "${PLACEBO_PC}" >&2
    exit 1
  fi
fi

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
  -Dc_args="${COMMON_CFLAGS} -I${PREFIX}/include"
  -Dcpp_args="${COMMON_CXXFLAGS} -I${PREFIX}/include"
  -Dc_link_args="${COMMON_LDFLAGS} -L${PREFIX}/lib -Wl,-rpath,@loader_path -lc++"
  -Dcpp_link_args="${COMMON_CXX_LDFLAGS} -L${PREFIX}/lib -Wl,-rpath,@loader_path"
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

# Export only public mpv_* API symbols (hides OpenSSL .S asm symbols that ignore -fvisibility=hidden).
MPV_EXPORTS_FILE="${BUILD_ROOT}/libmpv.exports"
printf '_mpv_*\n' > "${MPV_EXPORTS_FILE}"
"$(find_python)" - "${SRC_DIR}/mpv/meson.build" "${MPV_EXPORTS_FILE}" <<'PY'
import pathlib, sys
meson_path = pathlib.Path(sys.argv[1])
exports_file = str(pathlib.Path(sys.argv[2]).resolve())
if "," in exports_file or "'" in exports_file:
    raise SystemExit(f"ERROR: unsupported character (comma/quote) in exports path: {exports_file!r}")
text = meson_path.read_text(encoding="utf-8")
marker = "libmpv = library('mpv',"
old = "link_args: cc.get_supported_link_arguments(['-Wl,-Bsymbolic']),"
new = f"link_args: cc.get_supported_link_arguments(['-Wl,-Bsymbolic']) + ['-Wl,-exported_symbols_list,{exports_file}'],"
start = text.find(marker)
if start == -1:
    raise SystemExit(f"ERROR: '{marker}' block not found in {meson_path}")
end = text.find("build_by_default:", start)
if end == -1:
    raise SystemExit(f"ERROR: 'build_by_default:' terminator not found for libmpv in {meson_path}")
block = text[start:end]
if new not in block:
    if block.count(old) != 1 or text.count(old) != 1:
        raise SystemExit(f"ERROR: expected exactly one libmpv link_args line in {meson_path}")
    updated = block.replace(old, new, 1)
    meson_path.write_text(text[:start] + updated + text[end:], encoding="utf-8")
PY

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
  # Ensure @loader_path is in LC_RPATH (meson install strips build-time -Wl,-rpath flags)
  if ! otool -l "${dylib}" | grep -qE '^[[:space:]]+path @loader_path '; then
    install_name_tool -add_rpath "@loader_path" "${dylib}"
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
