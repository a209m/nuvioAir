#!/usr/bin/env bash
# Strictly verifies a single-arch macOS .app bundle or .dmg (P0-08, P1-02, P1-15).
#
# Checks:
# 1. Every Mach-O binary/dylib inside the bundle:
#    - Zero universal fat binaries (0xCAFEBABE / 0xBEBAFECA / 0xCAFEBABF / 0xBFBAFECA)
#    - Single thin architecture matching --arch (arm64 or x86_64) via magic+cputype AND lipo
# 2. Every .icns inside Contents/Resources (plus all 7 colorways if --icons-dir is passed)
#    passes big-endian header + sequential chunk length verification (P1-02)
# 3. Code signature integrity (`codesign --verify --deep --strict`)
# 4. Gatekeeper assessment (`spctl --assess`) and optional stapler ticket check
#
# Usage:
#   verify-single-arch-dmg.sh --dmg <path.dmg> --arch <arm64|x86_64> [--icons-dir <dir>] [--require-stapled]
#   verify-single-arch-dmg.sh --app <path.app> --arch <arm64|x86_64> [--icons-dir <dir>] [--skip-gatekeeper]

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"

DMG_PATH=""
APP_PATH=""
EXPECTED_ARCH=""
ICONS_DIR=""
REQUIRE_STAPLED=0
SKIP_GATEKEEPER=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --dmg) DMG_PATH="$2"; shift 2 ;;
    --app) APP_PATH="$2"; shift 2 ;;
    --arch) EXPECTED_ARCH="$2"; shift 2 ;;
    --icons-dir) ICONS_DIR="$2"; shift 2 ;;
    --require-stapled) REQUIRE_STAPLED=1; shift ;;
    --skip-gatekeeper) SKIP_GATEKEEPER=1; shift ;;
    *)
      echo "ERROR: Unknown argument '$1'" >&2
      exit 2
      ;;
  esac
done

case "${EXPECTED_ARCH}" in
  arm64|x86_64) ;;
  *)
    echo "ERROR: --arch must be 'arm64' or 'x86_64' (got '${EXPECTED_ARCH}')" >&2
    exit 2
    ;;
esac

if [[ -n "${DMG_PATH}" && -n "${APP_PATH}" ]] || [[ -z "${DMG_PATH}" && -z "${APP_PATH}" ]]; then
  echo "ERROR: Specify exactly one of --dmg or --app" >&2
  exit 2
fi

MOUNT_POINT=""
cleanup() {
  if [[ -n "${MOUNT_POINT}" && -d "${MOUNT_POINT}" ]]; then
    hdiutil detach "${MOUNT_POINT}" -quiet || hdiutil detach "${MOUNT_POINT}" -force -quiet || true
    rmdir "${MOUNT_POINT}" 2>/dev/null || true
  fi
}
trap cleanup EXIT

TARGET_APP="${APP_PATH}"
if [[ -n "${DMG_PATH}" ]]; then
  if [[ ! -f "${DMG_PATH}" ]]; then
    echo "ERROR: DMG not found: ${DMG_PATH}" >&2
    exit 1
  fi
  if ! command -v hdiutil >/dev/null 2>&1; then
    echo "ERROR: hdiutil is required to mount DMG files (run on macOS)." >&2
    exit 2
  fi
  MOUNT_POINT="$(mktemp -d "${TMPDIR:-/tmp}/nuvioair-dmg-verify.XXXXXX")"
  hdiutil attach "${DMG_PATH}" -nobrowse -readonly -mountpoint "${MOUNT_POINT}" -quiet
  TARGET_APP="$(find "${MOUNT_POINT}" -maxdepth 2 -name '*.app' -type d | head -n 1)"
  if [[ -z "${TARGET_APP}" ]]; then
    echo "ERROR: No .app bundle found inside ${DMG_PATH}" >&2
    exit 1
  fi
fi

if [[ ! -d "${TARGET_APP}" ]]; then
  echo "ERROR: App bundle not found: ${TARGET_APP}" >&2
  exit 1
fi

echo "==> Scanning Mach-O magic bytes and architecture inside ${TARGET_APP} (expected=${EXPECTED_ARCH})"
python3 - "${TARGET_APP}" "${EXPECTED_ARCH}" <<'PY'
import pathlib, struct, sys

app_dir = pathlib.Path(sys.argv[1])
expected_arch = sys.argv[2]

FAT_MAGICS = {
    0xCAFEBABE: ("big", "FAT_MAGIC"),
    0xBEBAFECA: ("little", "FAT_CIGAM"),
    0xCAFEBABF: ("big", "FAT_MAGIC_64"),
    0xBFBAFECA: ("little", "FAT_CIGAM_64"),
}
THIN_64_LE = 0xCFFAEDFE  # 0xFEEDFACF read as big-endian
THIN_64_BE = 0xFEEDFACF
THIN_32_LE = 0xCEFAEDFE
THIN_32_BE = 0xFEEDFACE

EXPECTED_CPUTYPE = {
    "arm64": 0x0100000C,   # CPU_TYPE_ARM64
    "x86_64": 0x01000007,  # CPU_TYPE_X86_64
}
CPUTYPE_NAMES = {
    0x0100000C: "arm64",
    0x01000007: "x86_64",
    0x00000007: "i386",
    0x0000000C: "arm",
}

errors = []
macho_count = 0

for path in sorted(p for p in app_dir.rglob("*") if p.is_file() and not p.is_symlink()):
    try:
        with path.open("rb") as f:
            hdr = f.read(16)
    except OSError as exc:
        errors.append(f"Read failed for {path}: {exc}")
        continue
    if len(hdr) < 8:
        continue

    magic_be = struct.unpack(">I", hdr[:4])[0]
    if magic_be in FAT_MAGICS:
        endian, label = FAT_MAGICS[magic_be]
        nfat = struct.unpack(">I" if endian == "big" else "<I", hdr[4:8])[0]
        if 1 <= nfat <= 20:
            errors.append(f"Universal fat Mach-O rejected ({label}, nfat_arch={nfat}): {path}")
        continue

    if magic_be in (THIN_64_LE, THIN_64_BE, THIN_32_LE, THIN_32_BE):
        macho_count += 1
        fmt = "<I" if magic_be in (THIN_64_LE, THIN_32_LE) else ">I"
        cputype = struct.unpack(fmt, hdr[4:8])[0]
        actual = CPUTYPE_NAMES.get(cputype, f"0x{cputype:08X}")
        if cputype != EXPECTED_CPUTYPE[expected_arch]:
            errors.append(f"Wrong Mach-O arch ({actual} != {expected_arch}): {path}")

if macho_count == 0:
    errors.append(f"No thin Mach-O binaries found inside {app_dir}")

if errors:
    for err in errors:
        print(f"FAIL: {err}", file=sys.stderr)
    sys.exit(1)

print(f"OK: Verified {macho_count} thin Mach-O binaries, all {expected_arch}, zero fat binaries.")
PY

if command -v lipo >/dev/null 2>&1; then
  echo "==> Cross-checking Mach-O slices with lipo"
  while IFS= read -r -d '' bin; do
    if file "${bin}" | grep -q "Mach-O"; then
      archs="$(lipo -archs "${bin}" 2>/dev/null || true)"
      if [[ "${archs}" != "${EXPECTED_ARCH}" ]]; then
        echo "FAIL: lipo -archs '${archs}' != '${EXPECTED_ARCH}' for ${bin}" >&2
        exit 1
      fi
    fi
  done < <(find "${TARGET_APP}" -type f ! -lname '*' -print0)
  echo "OK: lipo -archs passed on every Mach-O."
fi

echo "==> Validating big-endian .icns files (P1-02)"
python3 "${REPO_ROOT}/scripts/size-budget-check.py" --check-icns "${TARGET_APP}/Contents/Resources"
if [[ -n "${ICONS_DIR}" ]]; then
  python3 "${REPO_ROOT}/scripts/size-budget-check.py" --check-icns "${ICONS_DIR}"
  for colorway in original gold arctic_blue emerald rose_gold copper graphite; do
    icns_file="${ICONS_DIR}/app-icon-${colorway}-transparent.icns"
    if [[ ! -f "${icns_file}" ]]; then
      echo "FAIL: Missing colorway .icns: ${icns_file}" >&2
      exit 1
    fi
  done
  echo "OK: All 7 colorway .icns verified."
fi

echo "==> Verifying code signature (codesign --verify --deep --strict)"
codesign --verify --deep --strict --verbose=2 "${TARGET_APP}"

if [[ "${SKIP_GATEKEEPER}" != "1" ]]; then
  echo "==> Assessing Gatekeeper acceptance (spctl)"
  spctl --assess --type execute --verbose=4 "${TARGET_APP}"
  if [[ -n "${DMG_PATH}" ]]; then
    spctl --assess --type open --context context:primary-signature --verbose=4 "${DMG_PATH}"
  fi
fi

if [[ "${REQUIRE_STAPLED}" == "1" ]]; then
  echo "==> Validating stapled notarization ticket"
  if [[ -n "${DMG_PATH}" ]]; then
    xcrun stapler validate "${DMG_PATH}"
  else
    xcrun stapler validate "${TARGET_APP}"
  fi
fi

echo "ALL MACOS SINGLE-ARCH, ICNS & SIGNING CHECKS PASSED."
