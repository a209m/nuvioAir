#!/usr/bin/env bash
# Builds a Linux x86_64 AppImage with embedded zsync update info and generates
# the matching .AppImage.zsync file (P1-17).
#
# Security:
# - Requires a verified SHA-256 digest for appimagetool (fails closed if missing
#   or mismatched; never downloads and executes an unverified binary).
#
# Usage:
#   APPIMAGETOOL_SHA256=<64-hex> ./build-appimage-zsync.sh \
#     --appdir <path/to/AppDir> \
#     --out <dist/NuvioAir-Linux-x86_64-0.1.0.AppImage> \
#     [--repo <owner/repo>] \
#     [--channel <latest|tag>]

set -euo pipefail

APPIMAGETOOL_VERSION="${APPIMAGETOOL_VERSION:-1.9.1}"
APPIMAGETOOL_URL="${APPIMAGETOOL_URL:-https://github.com/AppImage/appimagetool/releases/download/${APPIMAGETOOL_VERSION}/appimagetool-x86_64.AppImage}"
APPIMAGETOOL_SHA256="${APPIMAGETOOL_SHA256:-}"
APPIMAGETOOL_CACHE="${APPIMAGETOOL_CACHE:-${TMPDIR:-/tmp}/appimagetool-${APPIMAGETOOL_VERSION}-x86_64.AppImage}"

APPDIR=""
OUT_APPIMAGE=""
REPO="${GITHUB_REPOSITORY:-a209m/nuvioAir}"
CHANNEL="latest"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --appdir) APPDIR="$2"; shift 2 ;;
    --out) OUT_APPIMAGE="$2"; shift 2 ;;
    --repo) REPO="$2"; shift 2 ;;
    --channel) CHANNEL="$2"; shift 2 ;;
    *)
      echo "ERROR: Unknown argument '$1'" >&2
      exit 2
      ;;
  esac
done

if [[ -z "${APPDIR}" || -z "${OUT_APPIMAGE}" ]]; then
  echo "Usage: $0 --appdir <dir> --out <path.AppImage> [--repo owner/repo] [--channel latest|tag]" >&2
  exit 2
fi
if [[ ! -d "${APPDIR}" ]]; then
  echo "ERROR: AppDir not found: ${APPDIR}" >&2
  exit 1
fi
if [[ -z "${APPIMAGETOOL_SHA256}" ]] || ! [[ "${APPIMAGETOOL_SHA256}" =~ ^[0-9a-fA-F]{64}$ ]]; then
  echo "ERROR: APPIMAGETOOL_SHA256 must be set to the pinned 64-hex SHA-256 of appimagetool-${APPIMAGETOOL_VERSION}-x86_64.AppImage." >&2
  exit 1
fi
if ! command -v zsyncmake >/dev/null 2>&1; then
  echo "ERROR: zsyncmake is required (install the 'zsync' package)." >&2
  exit 1
fi

sha256_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}

if [[ ! -f "${APPIMAGETOOL_CACHE}" ]]; then
  echo "==> Downloading appimagetool ${APPIMAGETOOL_VERSION}"
  curl -fL --retry 3 --retry-delay 2 -o "${APPIMAGETOOL_CACHE}.part" "${APPIMAGETOOL_URL}"
  mv "${APPIMAGETOOL_CACHE}.part" "${APPIMAGETOOL_CACHE}"
fi

ACTUAL_SHA="$(sha256_file "${APPIMAGETOOL_CACHE}")"
EXPECTED_SHA="$(printf '%s' "${APPIMAGETOOL_SHA256}" | tr '[:upper:]' '[:lower:]')"
ACTUAL_SHA="$(printf '%s' "${ACTUAL_SHA}" | tr '[:upper:]' '[:lower:]')"
if [[ "${ACTUAL_SHA}" != "${EXPECTED_SHA}" ]]; then
  rm -f "${APPIMAGETOOL_CACHE}"
  echo "ERROR: appimagetool SHA-256 mismatch! expected=${EXPECTED_SHA} actual=${ACTUAL_SHA}" >&2
  exit 1
fi
chmod +x "${APPIMAGETOOL_CACHE}"

mkdir -p "$(dirname "${OUT_APPIMAGE}")"
OUT_BASENAME="$(basename "${OUT_APPIMAGE}")"
OWNER="${REPO%%/*}"
REPO_NAME="${REPO#*/}"
if [[ -z "${OWNER}" || -z "${REPO_NAME}" || "${OWNER}" == "${REPO_NAME}" ]]; then
  echo "ERROR: --repo must be in owner/repo format (got '${REPO}')" >&2
  exit 2
fi

ZSYNC_PATTERN="$(printf '%s' "${OUT_BASENAME}" | sed -E 's/-[0-9]+\.[0-9]+\.[0-9]+(-[A-Za-z0-9.]+)?\.AppImage$/-*.AppImage/')"
UPDATE_INFO="gh-releases-zsync|${OWNER}|${REPO_NAME}|${CHANNEL}|${ZSYNC_PATTERN}.zsync"
echo "==> Building AppImage with update info: ${UPDATE_INFO}"

ARCH=x86_64 "${APPIMAGETOOL_CACHE}" --appimage-extract-and-run \
  -u "${UPDATE_INFO}" \
  "${APPDIR}" \
  "${OUT_APPIMAGE}"

chmod +x "${OUT_APPIMAGE}"
echo "==> Generating zsync metadata: ${OUT_APPIMAGE}.zsync"
zsyncmake -o "${OUT_APPIMAGE}.zsync" -u "${OUT_BASENAME}" "${OUT_APPIMAGE}"

test -s "${OUT_APPIMAGE}"
test -s "${OUT_APPIMAGE}.zsync"
echo "OK: Built ${OUT_APPIMAGE} and ${OUT_APPIMAGE}.zsync"
