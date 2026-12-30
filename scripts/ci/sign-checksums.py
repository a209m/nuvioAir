#!/usr/bin/env python3
"""Deterministic SHA256SUMS.txt generator, Ed25519 signer/verifier, and lazy
packs manifest tool for NuvioAir releases (P0-03).

Wire format matches crates/nuvio-os/src/updater.rs verbatim:
- SHA256SUMS.txt: "<64-lower-hex>  <plain-basename>\\n" (sorted by basename)
- SHA256SUMS.txt.sig: 128-lower-hex Ed25519 signature over raw manifest bytes
- Public key: 64-hex (32-byte raw Ed25519 verifying key)
- Private key: 64-hex seed (32-byte raw Ed25519 seed) via --key-env or --key-file

Hashing and manifest validation use Python 3 stdlib only. Ed25519 signing and
verification use the `cryptography` package.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import sys
import tempfile
from pathlib import Path


def validate_basename(name: str) -> str:
    if (
        not name
        or name in (".", "..")
        or ".." in name
        or "/" in name
        or "\\" in name
        or ":" in name
        or name != name.strip()
        or any(ord(c) < 0x20 or ord(c) == 0x7F for c in name)
    ):
        raise ValueError(f"Unsafe artifact basename: {name!r}")
    return name


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def parse_sha256sums(text: str) -> list[tuple[str, str]]:
    entries: list[tuple[str, str]] = []
    seen: set[str] = set()
    for line in text.splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        parts = stripped.split(None, 1)
        if len(parts) != 2:
            raise ValueError(f"Malformed SHA256SUMS line: {stripped!r}")
        digest = parts[0].lower()
        if len(digest) != 64 or not all(c in "0123456789abcdef" for c in digest):
            raise ValueError(f"Invalid SHA-256 digest: {digest!r}")
        fname = parts[1].lstrip()
        if fname.startswith("*"):
            fname = fname[1:]
        fname = validate_basename(fname)
        if fname in seen:
            raise ValueError(f"Duplicate artifact basename in SHA256SUMS: {fname}")
        seen.add(fname)
        entries.append((fname, digest))
    return entries


def generate_checksums(artifact_paths: list[Path], out_path: Path) -> None:
    rows: list[tuple[str, str]] = []
    seen: set[str] = set()
    for p in artifact_paths:
        if not p.is_file():
            raise FileNotFoundError(f"Artifact not found: {p}")
        name = validate_basename(p.name)
        if name in seen:
            raise ValueError(f"Duplicate artifact basename: {name}")
        seen.add(name)
        rows.append((name, sha256_file(p)))
    rows.sort(key=lambda item: item[0])
    content = "".join(f"{digest}  {name}\n" for name, digest in rows)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_bytes(content.encode("utf-8"))


def _load_ed25519():
    try:
        from cryptography.exceptions import InvalidSignature
        from cryptography.hazmat.primitives.asymmetric.ed25519 import (
            Ed25519PrivateKey,
            Ed25519PublicKey,
        )
        from cryptography.hazmat.primitives.serialization import (
            Encoding,
            NoEncryption,
            PrivateFormat,
            PublicFormat,
        )
    except ImportError as exc:
        raise RuntimeError(
            "The 'cryptography' package is required for Ed25519 sign/verify operations."
        ) from exc
    return (
        Ed25519PrivateKey,
        Ed25519PublicKey,
        Encoding,
        PrivateFormat,
        NoEncryption,
        PublicFormat,
        InvalidSignature,
    )


def _read_hex_key(raw: str, label: str) -> bytes:
    cleaned = raw.strip()
    if len(cleaned) != 64 or not all(c in "0123456789abcdefABCDEF" for c in cleaned):
        raise ValueError(f"{label} must be 64 hex chars (32 bytes)")
    return bytes.fromhex(cleaned)


def generate_keypair() -> tuple[str, str]:
    Ed25519PrivateKey, _Pub, Encoding, PrivateFormat, NoEncryption, PublicFormat, _Inv = _load_ed25519()
    priv = Ed25519PrivateKey.generate()
    seed_hex = priv.private_bytes(Encoding.Raw, PrivateFormat.Raw, NoEncryption()).hex()
    pub_hex = priv.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw).hex()
    return seed_hex, pub_hex


def sign_file(input_path: Path, sig_out: Path, private_key_hex: str) -> str:
    Ed25519PrivateKey, _Ed25519PublicKey, Encoding, _PrivFmt, _NoEnc, PublicFormat, _Invalid = _load_ed25519()
    seed = _read_hex_key(private_key_hex, "Ed25519 private key seed")
    priv = Ed25519PrivateKey.from_private_bytes(seed)
    payload = input_path.read_bytes()
    sig_hex = priv.sign(payload).hex()
    sig_out.parent.mkdir(parents=True, exist_ok=True)
    sig_out.write_text(sig_hex + "\n", encoding="utf-8")
    pub_hex = priv.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw).hex()
    return pub_hex


def verify_signature(input_path: Path, sig_path: Path, public_key_hex: str) -> None:
    _Priv, Ed25519PublicKey, _Enc, _PrivFmt, _NoEnc, _Fmt, InvalidSignature = _load_ed25519()
    raw_keys = [part.strip() for part in public_key_hex.split(",") if part.strip()]
    if not raw_keys:
        raise ValueError("Ed25519 public key list is empty")
    pub_keys = [
        Ed25519PublicKey.from_public_bytes(_read_hex_key(k, "Ed25519 public key"))
        for k in raw_keys
    ]
    sig_text = sig_path.read_text(encoding="utf-8").strip()
    if len(sig_text) != 128 or not all(c in "0123456789abcdefABCDEF" for c in sig_text):
        raise ValueError("Signature file must contain 128 hex chars (64 bytes)")
    sig_bytes = bytes.fromhex(sig_text)
    payload = input_path.read_bytes()
    for pub in pub_keys:
        try:
            pub.verify(sig_bytes, payload)
            return
        except InvalidSignature:
            continue
    raise ValueError(f"Ed25519 signature verification failed for {input_path}")


def verify_checksums_against_dir(manifest_path: Path, artifacts_dir: Path) -> int:
    entries = parse_sha256sums(manifest_path.read_text(encoding="utf-8"))
    if not entries:
        raise ValueError(f"Empty SHA256SUMS manifest: {manifest_path}")
    for name, expected in entries:
        target = artifacts_dir / name
        if not target.is_file():
            raise FileNotFoundError(f"Listed artifact missing from {artifacts_dir}: {name}")
        actual = sha256_file(target)
        if actual != expected:
            raise ValueError(f"SHA-256 mismatch for {name}: expected {expected}, got {actual}")
    return len(entries)


def build_packs_manifest(
    version: str,
    base_url: str,
    pack_specs: list[str],
    out_path: Path,
) -> dict:
    """Build deterministic packs-manifest.json from <pack_id>:<target>:<path> specs."""
    packs: list[dict] = []
    seen_ids: set[tuple[str, str]] = set()
    for spec in sorted(pack_specs):
        parts = spec.split(":", 2)
        if len(parts) != 3:
            raise ValueError(f"Invalid --pack spec '{spec}' (expected id:target:file)")
        pack_id, target, raw_file = parts
        file_path = Path(raw_file)
        if not file_path.is_file():
            raise FileNotFoundError(f"Pack artifact not found: {file_path}")
        filename = validate_basename(file_path.name)
        key = (pack_id, target)
        if key in seen_ids:
            raise ValueError(f"Duplicate pack entry: {pack_id}/{target}")
        seen_ids.add(key)
        packs.append({
            "id": pack_id,
            "target": target,
            "filename": filename,
            "url": f"{base_url.rstrip('/')}/{filename}",
            "size_bytes": file_path.stat().st_size,
            "sha256": sha256_file(file_path),
        })

    manifest = {
        "schema_version": 1,
        "release_version": version,
        "packs": packs,
    }
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return manifest


def run_self_test() -> int:
    _load_ed25519()
    passed = 0

    def expect(cond: bool, msg: str) -> None:
        nonlocal passed
        if not cond:
            print(f"FAIL: {msg}", file=sys.stderr)
            raise AssertionError(msg)
        passed += 1
        print(f"PASS: {msg}")

    with tempfile.TemporaryDirectory(prefix="nuvio-sign-selftest-") as td:
        base = Path(td)
        art_dir = base / "artifacts"
        art_dir.mkdir()
        a1 = art_dir / "NuvioAir-Windows-x64.msi"
        a2 = art_dir / "NuvioAir-Linux-x86_64.AppImage"
        a1.write_bytes(b"msi-payload-012345")
        a2.write_bytes(b"appimage-payload-abcdef")

        sums = base / "SHA256SUMS.txt"
        sig = base / "SHA256SUMS.txt.sig"
        generate_checksums([a1, a2], sums)
        expect(verify_checksums_against_dir(sums, art_dir) == 2, "generate + verify 2 artifacts")

        # Deterministic sorting check
        lines = sums.read_text(encoding="utf-8").splitlines()
        expect(lines[0].endswith("NuvioAir-Linux-x86_64.AppImage"), "SHA256SUMS sorted by basename")

        seed_hex, pub_hex = generate_keypair()
        expect(len(seed_hex) == 64 and len(pub_hex) == 64, "keygen emits 64-hex Ed25519 keypair")
        signed_pub = sign_file(sums, sig, seed_hex)
        expect(signed_pub == pub_hex, "keygen pubkey matches signed pubkey")
        verify_signature(sums, sig, pub_hex)
        expect(True, "Ed25519 sign + verify succeeds")

        # Wrong public key must fail; comma-separated rotation list must succeed.
        _wrong_seed, wrong_pub = generate_keypair()
        verify_signature(sums, sig, f"{wrong_pub}, {pub_hex}")
        expect(True, "comma-separated rotated Ed25519 pubkey list verified")
        failed_wrong_key = False
        try:
            verify_signature(sums, sig, wrong_pub)
        except ValueError:
            failed_wrong_key = True
        expect(failed_wrong_key, "wrong Ed25519 public key rejected")

        # 1-byte tamper must fail
        tampered = base / "SHA256SUMS.tampered.txt"
        data = bytearray(sums.read_bytes())
        data[0] ^= 0x01
        tampered.write_bytes(bytes(data))
        failed_tamper = False
        try:
            verify_signature(tampered, sig, pub_hex)
        except ValueError:
            failed_tamper = True
        expect(failed_tamper, "1-byte tampered manifest rejected")

        # Path traversal line must fail
        trav = base / "SHA256SUMS.trav.txt"
        trav.write_text(f"{'a' * 64}  ../evil.exe\n", encoding="utf-8")
        failed_trav = False
        try:
            parse_sha256sums(trav.read_text(encoding="utf-8"))
        except ValueError:
            failed_trav = True
        expect(failed_trav, "path traversal entry rejected")

        # Duplicate basenames in SHA256SUMS must fail
        dup_sums = f"{'a' * 64}  NuvioAir.AppImage\n{'b' * 64}  NuvioAir.AppImage\n"
        failed_dup = False
        try:
            parse_sha256sums(dup_sums)
        except ValueError:
            failed_dup = True
        expect(failed_dup, "duplicate basename entry rejected")

        # Packs manifest + signature round-trip
        packs_out = base / "packs-manifest.json"
        packs_sig = base / "packs-manifest.json.sig"
        manifest = build_packs_manifest(
            "0.1.0",
            "https://github.com/a209m/nuvioAir/releases/download/v0.1.0",
            [f"nuvio_engine:win-x64:{a1}"],
            packs_out,
        )
        sign_file(packs_out, packs_sig, seed_hex)
        verify_signature(packs_out, packs_sig, pub_hex)
        expect(len(manifest["packs"]) == 1 and manifest["packs"][0]["id"] == "nuvio_engine", "packs-manifest signed & verified")

    print(f"SELF-TEST OK: {passed} assertions passed.")
    return 0


def _load_key_hex(key_env: str | None, key_file: Path | None) -> str:
    if key_env:
        val = os.environ.get(key_env, "").strip()
        if not val:
            raise ValueError(f"Environment variable {key_env} is empty or unset")
        return val
    if key_file:
        return key_file.read_text(encoding="utf-8").strip()
    raise ValueError("Provide --key-env or --key-file")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="NuvioAir release checksum & Ed25519 manifest helper")
    parser.add_argument("--self-test", action="store_true", help="Run round-trip and tamper tests")
    sub = parser.add_subparsers(dest="cmd")

    sub.add_parser("keygen", help="Generate a new Ed25519 keypair (64-hex seed and 64-hex pubkey)")

    p_gen = sub.add_parser("generate", help="Generate deterministic SHA256SUMS.txt")
    p_gen.add_argument("--out", type=Path, required=True)
    p_gen.add_argument("files", nargs="+", type=Path)

    p_sign = sub.add_parser("sign", help="Create detached hex Ed25519 signature")
    p_sign.add_argument("--input", type=Path, required=True)
    p_sign.add_argument("--out", type=Path, required=True)
    p_sign.add_argument("--key-env")
    p_sign.add_argument("--key-file", type=Path)

    p_ver = sub.add_parser("verify", help="Verify detached Ed25519 signature (and optional file digests)")
    p_ver.add_argument("--input", type=Path, required=True)
    p_ver.add_argument("--sig", type=Path, required=True)
    p_ver.add_argument("--pubkey-env")
    p_ver.add_argument("--pubkey-hex")
    p_ver.add_argument("--artifacts-dir", type=Path)

    p_packs = sub.add_parser("packs-manifest", help="Generate packs-manifest.json for lazy packs")
    p_packs.add_argument("--version", required=True)
    p_packs.add_argument("--base-url", required=True)
    p_packs.add_argument("--pack", action="append", default=[], help="<id>:<target>:<path>")
    p_packs.add_argument("--out", type=Path, required=True)

    args = parser.parse_args(argv)
    if args.self_test:
        return run_self_test()
    if not args.cmd:
        parser.error("specify a subcommand or --self-test")

    if args.cmd == "keygen":
        seed_hex, pub_hex = generate_keypair()
        print(f"UPDATER_ED25519_PRIVATE_KEY_HEX={seed_hex}")
        print(f"UPDATER_ED25519_PUBLIC_KEY_HEX={pub_hex}")
    elif args.cmd == "generate":
        generate_checksums(args.files, args.out)
        print(f"OK: Wrote {args.out} ({len(args.files)} files)")
    elif args.cmd == "sign":
        key_hex = _load_key_hex(args.key_env, args.key_file)
        sign_file(args.input, args.out, key_hex)
        print(f"OK: Signed {args.input} -> {args.out}")
    elif args.cmd == "verify":
        pub_hex = args.pubkey_hex or (os.environ.get(args.pubkey_env, "").strip() if args.pubkey_env else "")
        if not pub_hex:
            raise ValueError("Provide --pubkey-hex or --pubkey-env")
        verify_signature(args.input, args.sig, pub_hex)
        if args.artifacts_dir:
            count = verify_checksums_against_dir(args.input, args.artifacts_dir)
            print(f"OK: Signature and {count} SHA-256 digests verified.")
        else:
            print(f"OK: Signature verified for {args.input}")
    elif args.cmd == "packs-manifest":
        build_packs_manifest(args.version, args.base_url, args.pack, args.out)
        print(f"OK: Wrote {args.out} ({len(args.pack)} packs)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
