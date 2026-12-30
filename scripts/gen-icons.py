#!/usr/bin/env python3
"""Generate NuvioAir desktop app icon colorways (PNG, multi-size ICO, big-endian ICNS).

Uses Python 3 stdlib + Pillow only. Reads the 7 transparent 256x256 RGBA master
drawables from NuvioDesktop 0.1.45-beta so every colorway matches 1:1 while fixing:
- missing desktop gold PNG and ICNS
- corrupt little-endian lengths inside all 6 colorway ICNS files
"""

from __future__ import annotations

import argparse
import hashlib
import shutil
import struct
import sys
from io import BytesIO
from pathlib import Path

from PIL import Image

COLORWAYS: tuple[str, ...] = (
    "original",
    "gold",
    "arctic_blue",
    "emerald",
    "rose_gold",
    "copper",
    "graphite",
)
PNG_SIZE = 256
ICO_SIZES: tuple[int, ...] = (16, 24, 32, 48, 64, 128, 256)
ICNS_CHUNKS: tuple[tuple[bytes, int], ...] = (
    (b"ic07", 128),
    (b"ic08", 256),
    (b"ic09", 512),
    (b"ic10", 1024),
)
PNG_MAGIC = b"\x89PNG\r\n\x1a\n"
DEFAULT_REF_DRAWABLES = Path(
    ".tmp/ref-0.1.45/NuvioDesktop-0.1.45-beta/"
    "composeApp/src/commonMain/composeResources/drawable"
)


def sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def encode_png(image: Image.Image) -> bytes:
    buf = BytesIO()
    image.save(buf, format="PNG", optimize=True)
    return buf.getvalue()


def resized_rgba(image: Image.Image, size: int) -> Image.Image:
    if image.size == (size, size):
        return image
    return image.resize((size, size), Image.Resampling.LANCZOS)


def build_ico(image: Image.Image) -> bytes:
    """Build multi-size ICO with PNG-encoded RGBA frames (Vista+ / Tauri standard)."""
    frames = [encode_png(resized_rgba(image, size)) for size in ICO_SIZES]
    header = struct.pack("<HHH", 0, 1, len(ICO_SIZES))
    offset = 6 + 16 * len(ICO_SIZES)
    entries = bytearray()
    for size, payload in zip(ICO_SIZES, frames):
        dim = 0 if size >= 256 else size
        entries.extend(struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(payload), offset))
        offset += len(payload)
    return header + bytes(entries) + b"".join(frames)


def build_icns(image: Image.Image) -> bytes:
    """Build valid big-endian Apple ICNS with ic07/ic08/ic09/ic10 PNG chunks."""
    body = bytearray()
    for ctype, size in ICNS_CHUNKS:
        payload = encode_png(resized_rgba(image, size))
        body.extend(ctype)
        body.extend(struct.pack(">I", 8 + len(payload)))
        body.extend(payload)
    total = 8 + len(body)
    return b"icns" + struct.pack(">I", total) + bytes(body)


def generate_icons(ref_drawables: Path, out_dir: Path, tauri_icons_dir: Path | None) -> None:
    if not ref_drawables.is_dir():
        raise FileNotFoundError(f"Reference drawables directory not found: {ref_drawables}")

    out_dir.mkdir(parents=True, exist_ok=True)
    for key in COLORWAYS:
        src_path = ref_drawables / f"app_icon_{key}_transparent.png"
        if not src_path.is_file():
            raise FileNotFoundError(f"Missing reference icon: {src_path}")

        with Image.open(src_path) as opened:
            master = opened.convert("RGBA")

        stem = f"app-icon-{key}-transparent"
        png_bytes = encode_png(resized_rgba(master, PNG_SIZE))
        (out_dir / f"{stem}.png").write_bytes(png_bytes)
        (out_dir / f"{stem}.ico").write_bytes(build_ico(master))
        (out_dir / f"{stem}.icns").write_bytes(build_icns(master))

    if tauri_icons_dir is not None:
        tauri_icons_dir.mkdir(parents=True, exist_ok=True)
        for ext in ("png", "ico", "icns"):
            shutil.copy2(
                out_dir / f"app-icon-arctic_blue-transparent.{ext}",
                tauri_icons_dir / f"icon.{ext}",
            )


def verify_png(path: Path, expected_size: tuple[int, int] = (PNG_SIZE, PNG_SIZE)) -> list[str]:
    if not path.is_file():
        return [f"Missing PNG: {path}"]
    with Image.open(path) as img:
        errors: list[str] = []
        if img.mode != "RGBA":
            errors.append(f"PNG {path}: expected RGBA, got {img.mode}")
        if img.size != expected_size:
            errors.append(f"PNG {path}: expected {expected_size}, got {img.size}")
        img.load()
        return errors


def verify_ico(path: Path) -> list[str]:
    if not path.is_file():
        return [f"Missing ICO: {path}"]
    data = path.read_bytes()
    if len(data) < 6:
        return [f"ICO {path}: truncated header ({len(data)} B)"]
    reserved, icon_type, count = struct.unpack("<HHH", data[:6])
    if reserved != 0 or icon_type != 1:
        return [f"ICO {path}: invalid header reserved={reserved} type={icon_type}"]
    if len(data) < 6 + 16 * count:
        return [f"ICO {path}: truncated directory for {count} entries"]

    found_sizes: list[int] = []
    errors: list[str] = []
    for idx in range(count):
        base = 6 + 16 * idx
        w, h, _cc, _res, _planes, _bpp, length, offset = struct.unpack(
            "<BBBBHHII", data[base : base + 16]
        )
        width = 256 if w == 0 else w
        height = 256 if h == 0 else h
        if offset + length > len(data):
            errors.append(f"ICO {path}: entry {idx} out of bounds")
            continue
        payload = data[offset : offset + length]
        if not payload.startswith(PNG_MAGIC):
            errors.append(f"ICO {path}: entry {idx} ({width}x{height}) is not PNG-encoded")
            continue
        with Image.open(BytesIO(payload)) as img:
            if img.mode != "RGBA" or img.size != (width, height):
                errors.append(
                    f"ICO {path}: entry {idx} mismatch mode={img.mode} size={img.size} vs ({width},{height})"
                )
            img.load()
        found_sizes.append(width)

    if tuple(sorted(found_sizes)) != ICO_SIZES:
        errors.append(f"ICO {path}: sizes {sorted(found_sizes)} != expected {list(ICO_SIZES)}")
    return errors


def verify_icns(path: Path) -> list[str]:
    if not path.is_file():
        return [f"Missing ICNS: {path}"]
    data = path.read_bytes()
    if len(data) < 8 or data[:4] != b"icns":
        return [f"ICNS {path}: invalid magic"]
    total_be = struct.unpack(">I", data[4:8])[0]
    if total_be != len(data):
        return [f"ICNS {path}: header BE length {total_be} != file size {len(data)}"]

    expected = dict(ICNS_CHUNKS)
    seen: list[bytes] = []
    errors: list[str] = []
    offset = 8
    while offset < len(data):
        if offset + 8 > len(data):
            errors.append(f"ICNS {path}: truncated chunk header at {offset}")
            break
        ctype = data[offset : offset + 4]
        clen_be = struct.unpack(">I", data[offset + 4 : offset + 8])[0]
        if clen_be < 8 or offset + clen_be > len(data):
            errors.append(f"ICNS {path}: invalid chunk length BE={clen_be} at {offset}")
            break
        payload = data[offset + 8 : offset + clen_be]
        if ctype not in expected:
            errors.append(f"ICNS {path}: unexpected chunk {ctype!r}")
        elif not payload.startswith(PNG_MAGIC):
            errors.append(f"ICNS {path}: chunk {ctype.decode('ascii')} is not PNG")
        else:
            dim = expected[ctype]
            with Image.open(BytesIO(payload)) as img:
                if img.mode != "RGBA" or img.size != (dim, dim):
                    errors.append(
                        f"ICNS {path}: chunk {ctype.decode('ascii')} mode={img.mode} size={img.size} != ({dim},{dim})"
                    )
                img.load()
        seen.append(ctype)
        offset += clen_be

    if set(seen) != set(expected) or len(seen) != len(expected):
        errors.append(f"ICNS {path}: chunks {seen} != expected {list(expected)}")
    return errors


def verify_outputs(out_dir: Path, tauri_icons_dir: Path | None) -> list[str]:
    errors: list[str] = []
    seen_hashes: dict[str, Path] = {}
    for key in COLORWAYS:
        stem = f"app-icon-{key}-transparent"
        png_path = out_dir / f"{stem}.png"
        ico_path = out_dir / f"{stem}.ico"
        icns_path = out_dir / f"{stem}.icns"
        errors.extend(verify_png(png_path))
        errors.extend(verify_ico(ico_path))
        errors.extend(verify_icns(icns_path))
        for p in (png_path, ico_path, icns_path):
            if p.is_file():
                digest = sha256_file(p)
                if digest in seen_hashes:
                    errors.append(f"Duplicate SHA-256 in {out_dir}: {seen_hashes[digest].name} == {p.name}")
                seen_hashes[digest] = p

    if tauri_icons_dir is not None:
        for ext, validator in (("png", verify_png), ("ico", verify_ico), ("icns", verify_icns)):
            dst = tauri_icons_dir / f"icon.{ext}"
            src = out_dir / f"app-icon-arctic_blue-transparent.{ext}"
            errors.extend(validator(dst))
            if dst.is_file() and src.is_file() and sha256_file(dst) != sha256_file(src):
                errors.append(f"Tauri icon mismatch: {dst} != {src}")
    return errors


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Generate and verify NuvioAir app icon assets")
    parser.add_argument("--ref-drawables", type=Path, default=DEFAULT_REF_DRAWABLES)
    parser.add_argument("--out-dir", type=Path, default=Path("assets/icons"))
    parser.add_argument("--tauri-icons-dir", type=Path, default=None)
    parser.add_argument("--verify", action="store_true")
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    if args.verify:
        errors = verify_outputs(args.out_dir, args.tauri_icons_dir)
        if errors:
            for err in errors:
                print(f"FAIL: {err}", file=sys.stderr)
            return 1
        print(
            f"OK: verified {len(COLORWAYS)} colorways "
            f"({len(COLORWAYS) * 3} files in {args.out_dir})."
        )
        return 0
    generate_icons(args.ref_drawables, args.out_dir, args.tauri_icons_dir)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
