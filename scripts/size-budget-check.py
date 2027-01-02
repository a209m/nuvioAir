#!/usr/bin/env python3
"""NuvioAir Phase 0 / CI size-budget, asset-hygiene, ICNS, Mach-O & license gate.

Uses Python 3 standard library only (zero third-party dependencies).
Budgets use decimal MB (1,000,000 bytes) matching PLAN.md / GitHub Releases.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import struct
import sys
import tempfile
from pathlib import Path

MB_BYTES = 1_000_000
MIB_BYTES = 1_048_576

# Reconciled PLAN.md trimmed GPLv3 libmpv artifact budgets (decimal MB compressed / MiB raw).
LIBMPV_BUDGETS: dict[str, dict[str, tuple[float, float]]] = {
    # platform -> mode -> (max_raw_mib, max_lzma_mb)
    "windows": {"bundle": (45.0, 24.0)},
    "macos": {"bundle": (38.0, 22.0)},
    "linux": {"verify-system": (0.0, 0.0), "bundle": (55.0, 35.0)},
}

# Ratified PLAN.md budgets (lazy P2P default) + prompt bundled budgets.
# Linux bundled values (+10 MB delta over lazy) are derived because PLAN.md ratifies lazy P2P.
INSTALLER_BUDGETS_MB: dict[str, dict[str, int]] = {
    "lazy": {
        "win-x64": 34,
        "mac-arm64": 32,
        "mac-x64": 32,
        "linux-deb": 20,
        "linux-rpm": 20,
        # Ubuntu 24.04 AppImage bundles libwebkit2gtk-4.1, libjavascriptcoregtk-4.1, libicu74, and libmpv.so.2 (~106 MB baseline).
        "linux-appimage": 115,
        "linux-flatpak": 55,
    },
    "bundled": {
        "win-x64": 44,
        "mac-arm64": 40,
        "mac-x64": 40,
        "linux-deb": 30,
        "linux-rpm": 30,
        "linux-appimage": 125,
        "linux-flatpak": 65,
    },
}

FORBIDDEN_ASSETS = {
    "compose-multiplatform.xml",
    "trailer_play_button.svg",
    "app_logo_wordmark.png",
    "sidebar_home.xml",
    "sidebar_settings.xml",
    "values-iw",
    "values-in",
}

FAT_MAGICS = {
    0xCAFEBABE: ("big", "FAT_MAGIC"),
    0xBEBAFECA: ("little", "FAT_CIGAM"),
    0xCAFEBABF: ("big", "FAT_MAGIC_64"),
    0xBFBAFECA: ("little", "FAT_CIGAM_64"),
}


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def check_installer(path: Path, platform: str, p2p: str) -> list[str]:
    if not path.is_file():
        return [f"Installer not found: {path}"]
    budget_mb = INSTALLER_BUDGETS_MB[p2p][platform]
    budget_bytes = budget_mb * MB_BYTES
    actual_bytes = path.stat().st_size
    if actual_bytes > budget_bytes:
        return [
            f"Installer budget exceeded ({platform}, p2p={p2p}): "
            f"{actual_bytes:,} B ({actual_bytes / MB_BYTES:.2f} MB) > "
            f"{budget_bytes:,} B ({budget_mb} MB)"
        ]
    return []


def check_assets_dir(assets_dir: Path) -> list[str]:
    if not assets_dir.is_dir():
        return [f"Assets directory not found: {assets_dir}"]

    errors: list[str] = []
    seen_hashes: dict[str, Path] = {}

    for root, dirs, files in os.walk(assets_dir):
        dirs.sort()
        files.sort()
        root_path = Path(root)
        for d in dirs:
            if d in FORBIDDEN_ASSETS:
                errors.append(f"Forbidden asset directory: {root_path / d}")
        for fname in files:
            fpath = root_path / fname
            rel = fpath.relative_to(assets_dir)
            if fname in FORBIDDEN_ASSETS:
                errors.append(f"Forbidden dead/drifted asset: {rel}")
            digest = sha256_file(fpath)
            if digest in seen_hashes:
                prev = seen_hashes[digest].relative_to(assets_dir)
                errors.append(f"Duplicate SHA-256 ({digest[:12]}...): {prev} == {rel}")
            else:
                seen_hashes[digest] = fpath

    return errors


def validate_icns_file(path: Path) -> list[str]:
    data = path.read_bytes()
    size = len(data)
    if size < 8:
        return [f"Invalid ICNS ({path}): file too small ({size} B < 8 B)"]
    if data[:4] != b"icns":
        return [f"Invalid ICNS ({path}): bad magic {data[:4]!r} (expected b'icns')"]

    total_be = struct.unpack(">I", data[4:8])[0]
    total_le = struct.unpack("<I", data[4:8])[0]
    if total_be != size:
        hint = " (likely corrupt little-endian length!)" if total_le == size else ""
        return [
            f"Invalid ICNS ({path}): header total length BE={total_be} != file size {size}{hint}"
        ]

    offset = 8
    chunks = 0
    while offset < size:
        if offset + 8 > size:
            return [f"Invalid ICNS ({path}): truncated chunk header at offset {offset}"]
        ctype = data[offset : offset + 4]
        if not all(0x20 <= b <= 0x7E for b in ctype):
            return [f"Invalid ICNS ({path}): non-ASCII chunk type {ctype!r} at offset {offset}"]
        clen_be = struct.unpack(">I", data[offset + 4 : offset + 8])[0]
        clen_le = struct.unpack("<I", data[offset + 4 : offset + 8])[0]
        if clen_be < 8 or offset + clen_be > size:
            hint = (
                " (likely corrupt little-endian chunk length!)"
                if 8 <= clen_le <= size - offset
                else ""
            )
            return [
                f"Invalid ICNS ({path}): bad chunk {ctype.decode('ascii')} "
                f"length BE={clen_be} at offset {offset} (file size {size}){hint}"
            ]
        offset += clen_be
        chunks += 1

    if chunks == 0:
        return [f"Invalid ICNS ({path}): contains zero chunks"]
    return []


def check_icns(target: Path) -> list[str]:
    if not target.exists():
        return [f"ICNS path not found: {target}"]
    if target.is_file():
        return validate_icns_file(target)
    icns_files = sorted(target.rglob("*.icns"))
    if not icns_files:
        return [f"No .icns files found under: {target}"]
    errors: list[str] = []
    for f in icns_files:
        errors.extend(validate_icns_file(f))
    return errors


def check_macho(target: Path) -> list[str]:
    if not target.exists():
        return [f"Mach-O scan path not found: {target}"]

    files = [target] if target.is_file() else sorted(p for p in target.rglob("*") if p.is_file())
    errors: list[str] = []

    for fpath in files:
        try:
            with fpath.open("rb") as f:
                header = f.read(8)
        except OSError as exc:
            errors.append(f"Failed to read {fpath}: {exc}")
            continue
        if len(header) < 8:
            continue
        magic_be = struct.unpack(">I", header[:4])[0]
        info = FAT_MAGICS.get(magic_be)
        if info is None:
            continue
        endian, label = info
        nfat_arch = struct.unpack(">I" if endian == "big" else "<I", header[4:8])[0]
        # Heuristic: Java .class files share 0xCAFEBABE with major version >= 45 in bytes 6..8.
        if 1 <= nfat_arch <= 20:
            errors.append(
                f"Universal fat Mach-O rejected ({label}, 0x{magic_be:08X}, "
                f"nfat_arch={nfat_arch}): {fpath}"
            )
    return errors


def check_licenses(licenses_dir: Path) -> list[str]:
    if not licenses_dir.is_dir():
        return [f"Licenses directory not found: {licenses_dir}"]

    entries: list[tuple[str, str]] = []
    for fpath in sorted(p for p in licenses_dir.rglob("*") if p.is_file() and p.stat().st_size > 0):
        name = fpath.name.lower()
        try:
            text = fpath.read_text(encoding="utf-8", errors="ignore").lower()
        except OSError:
            text = ""
        entries.append((name, text))

    if not entries:
        return [f"Licenses directory is empty: {licenses_dir}"]

    requirements = [
        (
            "GPL-3.0 license text",
            lambda name, text: "gnu general public license" in text and "version 3" in text,
        ),
        (
            "Third-party notices (NOTICE / THIRD_PARTY_NOTICES)",
            lambda name, _text: "notice" in name or "third_party" in name or "third-party" in name,
        ),
        (
            "libmpv / FFmpeg notice",
            lambda name, text: (
                "libmpv" in name or "ffmpeg" in name or ("libmpv" in text and "ffmpeg" in text)
            ),
        ),
        (
            "OpenSSL (Apache-2.0) notice",
            lambda name, text: "openssl" in name or "openssl" in text,
        ),
        (
            "libtorrent (BSD-3-Clause) notice",
            lambda name, text: "libtorrent" in name or "libtorrent" in text,
        ),
        (
            "Boost (BSL-1.0) notice",
            lambda name, text: "boost" in name or "boost software license" in text,
        ),
    ]

    errors: list[str] = []
    for label, matcher in requirements:
        if not any(matcher(name, text) for name, text in entries):
            errors.append(f"Missing required license notice: {label} (in {licenses_dir})")
    return errors


def normalize_libmpv_platform(platform: str | None) -> str | None:
    if platform is None:
        return None
    if platform in ("windows", "win-x64"):
        return "windows"
    if platform in ("macos", "mac-arm64", "mac-x64"):
        return "macos"
    if platform in ("linux", "linux-deb", "linux-rpm", "linux-appimage", "linux-flatpak"):
        return "linux"
    return platform


def check_size_report(report_path: Path, platform: str | None = None, arch: str | None = None) -> list[str]:
    if not report_path.is_file():
        return [f"Size report not found: {report_path}"]
    try:
        data = json.loads(report_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        return [f"Invalid size report JSON ({report_path}): {exc}"]

    plat = normalize_libmpv_platform(platform or data.get("platform"))
    mode = data.get("mode", "bundle")
    if plat not in LIBMPV_BUDGETS or mode not in LIBMPV_BUDGETS[plat]:
        return [f"Unsupported libmpv size-report platform/mode: {plat}/{mode}"]

    errors: list[str] = []
    if arch and data.get("arch") and data["arch"] != arch:
        errors.append(f"Size report arch mismatch: expected {arch}, got {data['arch']}")

    max_raw_mib, max_xz_mb = LIBMPV_BUDGETS[plat][mode]
    raw_bytes = int(data.get("raw_bytes", 0))
    xz_bytes = int(data.get("lzma_xz_bytes", 0))
    if mode == "bundle":
        if raw_bytes <= 0:
            errors.append(f"libmpv bundle raw_bytes must be > 0 (got {raw_bytes})")
        if xz_bytes <= 0:
            errors.append(f"libmpv bundle lzma_xz_bytes must be > 0 (got {xz_bytes})")
    if raw_bytes > int(max_raw_mib * MIB_BYTES):
        errors.append(
            f"libmpv raw budget exceeded ({plat}/{mode}): "
            f"{raw_bytes / MIB_BYTES:.2f} MiB > {max_raw_mib:.2f} MiB"
        )
    if xz_bytes > int(max_xz_mb * MB_BYTES):
        errors.append(
            f"libmpv compressed budget exceeded ({plat}/{mode}): "
            f"{xz_bytes / MB_BYTES:.2f} MB > {max_xz_mb:.2f} MB"
        )
    return errors


def check_ccs_manifest(manifest_path: Path) -> list[str]:
    if not manifest_path.is_file():
        return [f"CCS manifest not found: {manifest_path}"]
    try:
        data = json.loads(manifest_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        return [f"Invalid CCS manifest JSON ({manifest_path}): {exc}"]

    errors: list[str] = []
    if data.get("effective_license") != "GPL-3.0-or-later":
        errors.append(f"CCS manifest must declare GPL-3.0-or-later (got {data.get('effective_license')!r})")
    if data.get("nonfree_enabled") is not False:
        errors.append("CCS manifest must have nonfree_enabled=false")
    flags = set(data.get("ffmpeg_flags_required") or [])
    for req in ("--enable-gpl", "--enable-version3"):
        if req not in flags:
            errors.append(f"CCS manifest missing required flag {req}")
    sources = data.get("sources") or []
    by_comp = {s.get("component"): s for s in sources if isinstance(s, dict)}
    for req_comp in ("ffmpeg", "mpv", "libplacebo", "libass", "dav1d"):
        entry = by_comp.get(req_comp)
        if entry is None:
            errors.append(f"CCS manifest missing required source component: {req_comp}")
        else:
            if entry.get("present") is not True:
                errors.append(f"CCS manifest component '{req_comp}' tarball not present/materialized")
            sha = entry.get("sha256")
            if not (isinstance(sha, str) and len(sha) == 64 and all(c in "0123456789abcdefABCDEF" for c in sha)):
                errors.append(f"CCS manifest component '{req_comp}' missing valid 64-hex sha256")
    return errors


def _build_icns(chunks: list[tuple[bytes, bytes]], *, le_total: bool = False, le_chunk: bool = False) -> bytes:
    body = bytearray()
    for ctype, payload in chunks:
        clen = 8 + len(payload)
        fmt = "<I" if le_chunk else ">I"
        body.extend(ctype)
        body.extend(struct.pack(fmt, clen))
        body.extend(payload)
    total = 8 + len(body)
    return b"icns" + struct.pack("<I" if le_total else ">I", total) + bytes(body)


def run_self_test() -> int:
    passed = 0

    def expect(ok: bool, msg: str) -> None:
        nonlocal passed
        if not ok:
            print(f"FAIL: {msg}")
            raise AssertionError(msg)
        passed += 1
        print(f"PASS: {msg}")

    with tempfile.TemporaryDirectory(prefix="nuvio-budget-selftest-") as td:
        base = Path(td)

        # 1. Installer budget checks (positive & negative)
        for p2p, cases in INSTALLER_BUDGETS_MB.items():
            for plat, mb in cases.items():
                exact = base / f"{plat}-{p2p}-ok.bin"
                over = base / f"{plat}-{p2p}-over.bin"
                with exact.open("wb") as f:
                    f.truncate(mb * MB_BYTES)
                with over.open("wb") as f:
                    f.truncate(mb * MB_BYTES + 1)
                expect(not check_installer(exact, plat, p2p), f"installer exact {plat}/{p2p} <= {mb} MB")
                expect(bool(check_installer(over, plat, p2p)), f"installer over {plat}/{p2p} > {mb} MB rejected")

        # 2. Assets dir checks (clean, dup SHA-256, each forbidden item)
        clean_assets = base / "assets_clean"
        clean_assets.mkdir()
        (clean_assets / "a.png").write_bytes(b"unique-a")
        (clean_assets / "b.png").write_bytes(b"unique-b")
        expect(not check_assets_dir(clean_assets), "assets clean dir passes")

        dup_assets = base / "assets_dup"
        dup_assets.mkdir()
        (dup_assets / "one.png").write_bytes(b"same-bytes")
        (dup_assets / "two.png").write_bytes(b"same-bytes")
        expect(any("Duplicate SHA-256" in e for e in check_assets_dir(dup_assets)), "assets duplicate SHA-256 rejected")

        for bad in sorted(FORBIDDEN_ASSETS):
            fdir = base / f"assets_bad_{bad}"
            fdir.mkdir()
            if bad.startswith("values-"):
                (fdir / bad).mkdir()
                (fdir / bad / "strings.xml").write_text("<resources/>", encoding="utf-8")
            else:
                (fdir / bad).write_bytes(b"dead")
            expect(bool(check_assets_dir(fdir)), f"assets forbidden '{bad}' rejected")

        # 3. ICNS checks (valid BE, LE total, LE chunk, bad magic, truncated, non-ASCII type)
        icns_ok = base / "good.icns"
        icns_ok.write_bytes(_build_icns([(b"ic07", b"\x89PNGdata"), (b"ic08", b"\x89PNGmore")]))
        expect(not check_icns(icns_ok), "icns valid BE passes")

        icns_le_total = base / "le_total.icns"
        icns_le_total.write_bytes(_build_icns([(b"ic07", b"1234")], le_total=True))
        expect(any("little-endian" in e for e in check_icns(icns_le_total)), "icns LE total length rejected")

        icns_le_chunk = base / "le_chunk.icns"
        icns_le_chunk.write_bytes(_build_icns([(b"ic07", b"1234")], le_chunk=True))
        expect(any("little-endian" in e for e in check_icns(icns_le_chunk)), "icns LE chunk length rejected")

        icns_magic = base / "bad_magic.icns"
        icns_magic.write_bytes(b"NOPE" + struct.pack(">I", 16) + b"ic07" + struct.pack(">I", 8))
        expect(any("bad magic" in e for e in check_icns(icns_magic)), "icns bad magic rejected")

        icns_trunc = base / "trunc.icns"
        icns_trunc.write_bytes(b"icns" + struct.pack(">I", 20) + b"ic07" + struct.pack(">I", 16) + b"xxxx")
        expect(bool(check_icns(icns_trunc)), "icns truncated chunk rejected")

        icns_non_ascii = base / "non_ascii.icns"
        icns_non_ascii.write_bytes(_build_icns([(b"\xff\x00ab", b"data")]))
        expect(any("non-ASCII" in e for e in check_icns(icns_non_ascii)), "icns non-ASCII chunk type rejected")

        # 4. Mach-O fat binary scan (thin ok, Java .class ok, all 4 fat magics rejected)
        macho_ok = base / "macho_ok"
        macho_ok.mkdir()
        (macho_ok / "thin_arm64.dylib").write_bytes(struct.pack("<I", 0xFEEDFACF) + b"\x00" * 16)
        # Java 21 .class: 0xCAFEBABE, minor=0, major=65 -> BE u32 = 65 > 20
        (macho_ok / "App.class").write_bytes(struct.pack(">IHH", 0xCAFEBABE, 0, 65) + b"\x00" * 8)
        expect(not check_macho(macho_ok), "macho thin + Java .class passes")

        for magic, (endian, label) in FAT_MAGICS.items():
            mdir = base / f"macho_{label}"
            (mdir / "nested").mkdir(parents=True)
            fmt = ">I" if endian == "big" else "<I"
            (mdir / "nested" / "fat.dylib").write_bytes(struct.pack(">I", magic) + struct.pack(fmt, 2) + b"\x00" * 64)
            expect(any(label in e for e in check_macho(mdir)), f"macho {label} (0x{magic:08X}) rejected")

        # 5. Licenses check (complete ok, empty fail, GPLv2-only fail, missing component fail)
        lic_ok = base / "lic_ok"
        lic_ok.mkdir()
        (lic_ok / "LICENSE").write_text("GNU GENERAL PUBLIC LICENSE\nVersion 3, 29 June 2007\n", encoding="utf-8")
        (lic_ok / "THIRD_PARTY_NOTICES.md").write_text("Includes libmpv and FFmpeg (GPLv3).\n", encoding="utf-8")
        (lic_ok / "OPENSSL-LICENSE.txt").write_text("Apache License 2.0 for OpenSSL\n", encoding="utf-8")
        (lic_ok / "LIBTORRENT-LICENSE.txt").write_text("BSD-3-Clause libtorrent\n", encoding="utf-8")
        (lic_ok / "BOOST-LICENSE_1_0.txt").write_text("Boost Software License - Version 1.0\n", encoding="utf-8")
        expect(not check_licenses(lic_ok), "licenses complete dir passes")

        lic_empty = base / "lic_empty"
        lic_empty.mkdir()
        expect(bool(check_licenses(lic_empty)), "licenses empty dir rejected")

        lic_gpl2 = base / "lic_gpl2"
        lic_gpl2.mkdir()
        for f in lic_ok.iterdir():
            (lic_gpl2 / f.name).write_text(f.read_text(encoding="utf-8"), encoding="utf-8")
        (lic_gpl2 / "LICENSE").write_text("GNU GENERAL PUBLIC LICENSE\nVersion 2, June 1991\n", encoding="utf-8")
        expect(any("GPL-3.0" in e for e in check_licenses(lic_gpl2)), "licenses GPLv2-only rejected")

        lic_no_openssl = base / "lic_no_openssl"
        lic_no_openssl.mkdir()
        for f in lic_ok.iterdir():
            if "OPENSSL" not in f.name:
                (lic_no_openssl / f.name).write_text(f.read_text(encoding="utf-8"), encoding="utf-8")
        expect(any("OpenSSL" in e for e in check_licenses(lic_no_openssl)), "licenses missing OpenSSL rejected")

        # 6. libmpv size-report & CCS manifest checks (used by .github/workflows/libmpv-build.yml)
        sr_ok = base / "size-report-ok.json"
        sr_ok.write_text(
            json.dumps({"platform": "windows", "arch": "x86_64", "mode": "bundle", "raw_bytes": 30 * MIB_BYTES, "lzma_xz_bytes": 18 * MB_BYTES}),
            encoding="utf-8",
        )
        expect(not check_size_report(sr_ok, "windows", "x86_64"), "size-report win bundle passes")

        sr_over = base / "size-report-over.json"
        sr_over.write_text(
            json.dumps({"platform": "windows", "arch": "x86_64", "mode": "bundle", "raw_bytes": 50 * MIB_BYTES, "lzma_xz_bytes": 25 * MB_BYTES}),
            encoding="utf-8",
        )
        expect(len(check_size_report(sr_over, "windows", "x86_64")) == 2, "size-report win over budget rejected")

        sr_sys = base / "size-report-linux-sys.json"
        sr_sys.write_text(
            json.dumps({"platform": "linux", "arch": "x86_64", "mode": "verify-system", "raw_bytes": 0, "lzma_xz_bytes": 0}),
            encoding="utf-8",
        )
        expect(not check_size_report(sr_sys, "linux", "x86_64"), "size-report linux verify-system 0 B passes")

        sr_zero = base / "size-report-zero.json"
        sr_zero.write_text(
            json.dumps({"platform": "windows", "arch": "x86_64", "mode": "bundle", "raw_bytes": 0, "lzma_xz_bytes": 0}),
            encoding="utf-8",
        )
        expect(len(check_size_report(sr_zero, "windows", "x86_64")) == 2, "size-report empty bundle rejected")

        ccs_ok = base / "ccs-ok.json"
        fake_sha = "a" * 64
        ccs_ok.write_text(
            json.dumps({
                "effective_license": "GPL-3.0-or-later",
                "nonfree_enabled": False,
                "ffmpeg_flags_required": ["--enable-gpl", "--enable-version3"],
                "sources": [
                    {"component": c, "present": True, "sha256": fake_sha}
                    for c in ("ffmpeg", "mpv", "libplacebo", "libass", "dav1d")
                ],
            }),
            encoding="utf-8",
        )
        expect(not check_ccs_manifest(ccs_ok), "ccs-manifest valid passes")

        ccs_unmat = base / "ccs-unmat.json"
        ccs_unmat.write_text(
            json.dumps({
                "effective_license": "GPL-3.0-or-later",
                "nonfree_enabled": False,
                "ffmpeg_flags_required": ["--enable-gpl", "--enable-version3"],
                "sources": [
                    {"component": c, "present": c != "libass", "sha256": fake_sha if c != "libass" else None}
                    for c in ("ffmpeg", "mpv", "libplacebo", "libass", "dav1d")
                ],
            }),
            encoding="utf-8",
        )
        expect(len(check_ccs_manifest(ccs_unmat)) == 2, "ccs-manifest unmaterialized component rejected")

        ccs_bad = base / "ccs-bad.json"
        ccs_bad.write_text(
            json.dumps({"effective_license": "GPL-2.0-only", "nonfree_enabled": True, "ffmpeg_flags_required": ["--enable-gpl"], "sources": []}),
            encoding="utf-8",
        )
        expect(len(check_ccs_manifest(ccs_bad)) >= 4, "ccs-manifest nonfree/GPLv2/missing sources rejected")

    print(f"SELF-TEST OK: {passed} assertions passed.")
    return 0


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    p = argparse.ArgumentParser(description="NuvioAir size-budget & bundle hygiene checker")
    p.add_argument("--installer", type=Path, help="Path to installer artifact")
    p.add_argument(
        "--platform",
        choices=sorted(list(INSTALLER_BUDGETS_MB["lazy"].keys()) + ["windows", "macos", "linux"]),
        help="Target platform (required with --installer; optional with --size-report)",
    )
    p.add_argument("--arch", help="Optional target architecture (e.g. x86_64, arm64) verified against --size-report")
    p.add_argument(
        "--p2p",
        choices=("lazy", "bundled"),
        default="lazy",
        help="P2P packaging mode (default: lazy)",
    )
    p.add_argument("--size-report", type=Path, help="Path to libmpv build size-report.json")
    p.add_argument("--ccs-manifest", type=Path, help="Path to GPLv3 ccs-manifest.json")
    p.add_argument("--assets-dir", type=Path, help="Directory to scan for duplicate SHA-256 and forbidden assets")
    p.add_argument("--check-icns", type=Path, help="ICNS file or directory to validate big-endian structure")
    p.add_argument("--check-macho", type=Path, help="File or directory to reject universal fat Mach-O binaries")
    p.add_argument("--check-licenses", type=Path, help="Directory to verify GPL-3.0 and third-party notices")
    p.add_argument("--self-test", action="store_true", help="Run synthetic positive/negative self-tests")
    return p.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    if args.self_test:
        return run_self_test()

    ran = False
    errors: list[str] = []

    if args.installer is not None:
        if not args.platform or args.platform not in INSTALLER_BUDGETS_MB[args.p2p]:
            print("ERROR: --platform (win-x64|mac-arm64|mac-x64|linux-*) is required with --installer", file=sys.stderr)
            return 2
        ran = True
        errors.extend(check_installer(args.installer, args.platform, args.p2p))

    if args.size_report is not None:
        ran = True
        errors.extend(check_size_report(args.size_report, args.platform, args.arch))

    if args.ccs_manifest is not None:
        ran = True
        errors.extend(check_ccs_manifest(args.ccs_manifest))

    if args.assets_dir is not None:
        ran = True
        errors.extend(check_assets_dir(args.assets_dir))

    if args.check_icns is not None:
        ran = True
        errors.extend(check_icns(args.check_icns))

    if args.check_macho is not None:
        ran = True
        errors.extend(check_macho(args.check_macho))

    if args.check_licenses is not None:
        ran = True
        errors.extend(check_licenses(args.check_licenses))

    if not ran:
        print("ERROR: no checks specified (pass --self-test or at least one check flag)", file=sys.stderr)
        return 2

    if errors:
        for e in errors:
            print(f"FAIL: {e}", file=sys.stderr)
        return 1

    print("OK: all requested checks passed.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
