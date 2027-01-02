#!/usr/bin/env python3
"""NuvioAir Release Hygiene, Asset, Dependency, License & Binary Gate.

Pure Python 3 standard library only (imports shared ICNS/Mach-O/size helpers
from scripts/size-budget-check.py). Runnable directly on Windows, macOS, and Linux.

Checks enforced:
  1. Zero `tauri::` code paths/imports anywhere in `crates/**/*.rs` (comment/string stripped)
  2. Strictly <= 4 runtime dependencies in `apps/desktop-tauri/ui/package.json`
  3. Zero `innerHTML` / `dangerouslySetInnerHTML` in `apps/desktop-tauri/ui/src/` code
  4. Zero duplicate asset SHA-256 hashes across icon/asset roots (ignoring intentional mirror)
  5. All 7 colorway `.icns` files (+ `icon.icns`) pass strict big-endian ICNS validation (P1-02)
  6. Zero `WixRemoveFoldersEx` / `WixRemoveFolderEx` / legacy `RM_RF` marker in `packaging/windows/**` (P0-07)
  7. Zero banned Rust dependencies in `Cargo.lock` (transitive tauri-codegen/tauri-utils `brotli`
     warns unless --strict-banned is passed; any other edge fails immediately)
  8. Optional `--binary <path>`: rejects fat Mach-O (`CAFEBABE` etc.), inspects Windows PE imports
     via objdump/llvm-objdump when available, and checks LZMA compressed core size (<= 12 MB) or
     installer size (e.g. <= 34 MB Windows lazy installer via --installer-platform)
  9. `THIRD_PARTY_LICENSES.md` and `NOTICE` exist and cover required GPLv3/MIT/Apache notices (P0-12)
 10. `apps/desktop-tauri/tauri.conf.json` `additionalBrowserArgs` does not disable SmartScreen or crash reporter
 11. `--self-test` verifies every gate catches injected violations
"""

from __future__ import annotations

import argparse
import hashlib
import importlib.util
import json
import lzma
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
SIZE_BUDGET_PATH = REPO_ROOT / "scripts" / "size-budget-check.py"

MB_BYTES = 1_000_000
MAX_CORE_LZMA_MB = 12

ALLOWED_UI_DEPS = frozenset({
    "solid-js",
    "@tauri-apps/api",
    "@tanstack/solid-virtual",
    "lottie-web",
})
ICON_COLORWAYS = (
    "original",
    "gold",
    "arctic_blue",
    "emerald",
    "rose_gold",
    "copper",
    "graphite",
)
BANNED_CRATES = (
    "aws-lc-rs",
    "aws-lc-sys",
    "native-tls",
    "openssl-sys",
    "hickory-resolver",
    "souvlaki",
    "brotli",
)
# Build-time/framework transitive edge present inside upstream Tauri v2 crates.
ALLOWED_BROTLI_TRANSITIVE_PARENTS = frozenset({"tauri-codegen", "tauri-utils"})

FORBIDDEN_WIX_PATTERNS = (
    "WixRemoveFoldersEx",
    "WixRemoveFolderEx",
    "RM_RF48431AECBD69377EA800D62616352F20",
)
FORBIDDEN_BROWSER_ARGS = (
    "msSmartScreenProtection",
    "--disable-crash-reporter",
)
BANNED_PE_IMPORT_SUBSTRINGS = (
    "msvcrt.dll",
    "libfdk-aac",
    "libzmq",
    "libjxl",
    "postproc",
    "avdevice",
)
REQUIRED_LICENSE_TOKENS = (
    "libmpv",
    "ffmpeg",
    "nuvio_engine",
    "silero_vad_v5",
    "sherpa-onnx",
    "rquickjs",
    "solidjs",
    "tauri",
    "lottie-web",
    "gpl-3.0",
    "mit",
    "apache-2.0",
    "nuviodesktop",
)

IGNORED_DIRS = {"node_modules", ".git", "target", "dist", ".tmp"}


def _load_size_budget():
    spec = importlib.util.spec_from_file_location("nuvio_size_budget", SIZE_BUDGET_PATH)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"Failed to load {SIZE_BUDGET_PATH}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


SIZE_BUDGET = _load_size_budget()


def _strip_rust_comments_and_strings(src: str) -> str:
    """Replace Rust comments and string literals with spaces while preserving line structure."""
    out: list[str] = []
    i = 0
    n = len(src)
    while i < n:
        ch = src[i]
        nxt = src[i + 1] if i + 1 < n else ""
        # Line comment
        if ch == "/" and nxt == "/":
            i += 2
            while i < n and src[i] != "\n":
                i += 1
            continue
        # Nested block comment
        if ch == "/" and nxt == "*":
            depth = 1
            i += 2
            while i < n and depth > 0:
                if src[i] == "/" and i + 1 < n and src[i + 1] == "*":
                    depth += 1
                    i += 2
                elif src[i] == "*" and i + 1 < n and src[i + 1] == "/":
                    depth -= 1
                    i += 2
                else:
                    if src[i] == "\n":
                        out.append("\n")
                    i += 1
            out.append(" ")
            continue
        # Raw string r#"..."# / br#"..."#
        if ch == "r" or (ch == "b" and nxt == "r"):
            start = i + (2 if ch == "b" else 1)
            j = start
            while j < n and src[j] == "#":
                j += 1
            if j < n and src[j] == '"':
                hashes = "#" * (j - start)
                closing = '"' + hashes
                end = src.find(closing, j + 1)
                if end == -1:
                    break
                out.append("\n" * src[i : end + len(closing)].count("\n"))
                out.append(" ")
                i = end + len(closing)
                continue
        # Regular string "..."
        if ch == '"':
            i += 1
            while i < n:
                if src[i] == "\\":
                    i += 2
                    continue
                if src[i] == '"':
                    i += 1
                    break
                if src[i] == "\n":
                    out.append("\n")
                i += 1
            out.append(" ")
            continue
        # Char literal (avoid confusing lifetimes like 'a)
        if ch == "'" and i + 2 < n:
            if src[i + 1] == "\\":
                end_q = src.find("'", i + 2)
                if end_q != -1 and end_q - i <= 10:
                    out.append(" ")
                    i = end_q + 1
                    continue
            elif src[i + 2] == "'":
                out.append(" ")
                i += 3
                continue
        out.append(ch)
        i += 1
    return "".join(out)


def _strip_ui_comments(src: str, suffix: str) -> str:
    """Strip comments from JS/TS/CSS/HTML files so comment text doesn't trigger code checks."""
    if suffix == ".html":
        return re.sub(r"<!--.*?-->", "", src, flags=re.S)
    allow_line = suffix in (".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs")
    out: list[str] = []
    i = 0
    n = len(src)
    while i < n:
        ch = src[i]
        nxt = src[i + 1] if i + 1 < n else ""
        if ch in ("'", '"', "`"):
            quote = ch
            out.append(ch)
            i += 1
            while i < n:
                out.append(src[i])
                if src[i] == "\\" and i + 1 < n:
                    out.append(src[i + 1])
                    i += 2
                    continue
                if src[i] == quote:
                    i += 1
                    break
                i += 1
            continue
        if allow_line and ch == "/" and nxt == "/":
            i += 2
            while i < n and src[i] != "\n":
                i += 1
            continue
        if ch == "/" and nxt == "*":
            i += 2
            while i < n and not (src[i] == "*" and i + 1 < n and src[i + 1] == "/"):
                if src[i] == "\n":
                    out.append("\n")
                i += 1
            i += 2
            out.append(" ")
            continue
        out.append(ch)
        i += 1
    return "".join(out)


def check_no_tauri_in_crates(crates_dir: Path) -> list[str]:
    if not crates_dir.is_dir():
        return [f"crates directory not found: {crates_dir}"]
    errors: list[str] = []
    pattern = re.compile(r"\btauri\s*::")
    for rs_file in sorted(crates_dir.rglob("*.rs")):
        if any(part in IGNORED_DIRS for part in rs_file.parts):
            continue
        cleaned = _strip_rust_comments_and_strings(rs_file.read_text(encoding="utf-8", errors="replace"))
        for lineno, line in enumerate(cleaned.splitlines(), start=1):
            if pattern.search(line):
                errors.append(f"Forbidden tauri:: usage in {rs_file}:{lineno}")
    return errors


def check_ui_dependencies(package_json: Path) -> list[str]:
    if not package_json.is_file():
        return [f"UI package.json not found: {package_json}"]
    try:
        data = json.loads(package_json.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        return [f"Invalid UI package.json ({package_json}): {exc}"]
    deps = data.get("dependencies") or {}
    errors: list[str] = []
    if len(deps) > 4:
        errors.append(f"UI runtime dependencies exceed cap (got {len(deps)} > 4): {sorted(deps.keys())}")
    extra = sorted(set(deps.keys()) - ALLOWED_UI_DEPS)
    if extra:
        errors.append(f"Unexpected UI runtime dependencies (outside allowlist): {extra}")
    return errors


def check_no_unsafe_html(ui_src_dir: Path) -> list[str]:
    if not ui_src_dir.is_dir():
        return [f"UI src directory not found: {ui_src_dir}"]
    errors: list[str] = []
    pattern = re.compile(r"\b(innerHTML|dangerouslySetInnerHTML)\b")
    exts = {".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".css", ".html"}
    for fpath in sorted(p for p in ui_src_dir.rglob("*") if p.is_file() and p.suffix.lower() in exts):
        if any(part in IGNORED_DIRS for part in fpath.parts):
            continue
        cleaned = _strip_ui_comments(fpath.read_text(encoding="utf-8", errors="replace"), fpath.suffix.lower())
        for lineno, line in enumerate(cleaned.splitlines(), start=1):
            m = pattern.search(line)
            if m:
                errors.append(f"Forbidden {m.group(1)} in {fpath}:{lineno}")
    return errors


def _sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def _is_intentional_icon_mirror(a: Path, b: Path) -> bool:
    pair = {
        (a.parent.name, a.name),
        (b.parent.name, b.name),
    }
    for ext in ("png", "ico", "icns"):
        if pair == {("icons", f"icon.{ext}"), ("icons", f"app-icon-arctic_blue-transparent.{ext}")}:
            return True
    return False


def check_duplicate_assets(roots: list[Path]) -> list[str]:
    existing = [r for r in roots if r.is_dir()]
    if not existing:
        return [f"No asset directories found among: {[str(r) for r in roots]}"]
    seen: dict[str, Path] = {}
    errors: list[str] = []
    for root in existing:
        for fpath in sorted(p for p in root.rglob("*") if p.is_file()):
            if any(part in IGNORED_DIRS for part in fpath.parts):
                continue
            digest = _sha256(fpath)
            if digest in seen:
                prev = seen[digest]
                if _is_intentional_icon_mirror(prev, fpath):
                    continue
                errors.append(f"Duplicate asset SHA-256 ({digest[:12]}...): {prev} == {fpath}")
            else:
                seen[digest] = fpath
    return errors


def check_all_icns_colorways(assets_icons_dir: Path, tauri_icons_dir: Path | None = None) -> list[str]:
    errors: list[str] = []
    if not assets_icons_dir.is_dir():
        return [f"Icons directory not found: {assets_icons_dir}"]
    for colorway in ICON_COLORWAYS:
        icns = assets_icons_dir / f"app-icon-{colorway}-transparent.icns"
        if not icns.is_file():
            errors.append(f"Missing colorway .icns (P1-02): {icns}")
        else:
            errors.extend(SIZE_BUDGET.validate_icns_file(icns))
    if tauri_icons_dir is not None and tauri_icons_dir.is_dir():
        tauri_icns = tauri_icons_dir / "icon.icns"
        if not tauri_icns.is_file():
            errors.append(f"Missing Tauri bundle icon.icns: {tauri_icns}")
        else:
            errors.extend(SIZE_BUDGET.validate_icns_file(tauri_icns))
    return errors


def check_windows_packaging(win_dir: Path) -> list[str]:
    if not win_dir.is_dir():
        return [f"Windows packaging directory not found: {win_dir}"]
    errors: list[str] = []
    for fpath in sorted(p for p in win_dir.rglob("*") if p.is_file()):
        text = fpath.read_text(encoding="utf-8", errors="replace")
        for needle in FORBIDDEN_WIX_PATTERNS:
            if needle.lower() in text.lower():
                errors.append(f"P0-07 forbidden pattern '{needle}' found in {fpath}")
    return errors


def check_tauri_browser_args(tauri_conf: Path) -> list[str]:
    if not tauri_conf.is_file():
        return [f"tauri.conf.json not found: {tauri_conf}"]
    try:
        data = json.loads(tauri_conf.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        return [f"Invalid tauri.conf.json ({tauri_conf}): {exc}"]
    errors: list[str] = []
    windows = (data.get("app") or {}).get("windows") or []
    for idx, win in enumerate(windows):
        if not isinstance(win, dict):
            continue
        label = win.get("label") or f"index-{idx}"
        browser_args = win.get("additionalBrowserArgs") or ""
        if not isinstance(browser_args, str):
            errors.append(f"Window '{label}' additionalBrowserArgs must be a string in {tauri_conf}")
            continue
        lowered = browser_args.lower()
        for needle in FORBIDDEN_BROWSER_ARGS:
            if needle.lower() in lowered:
                errors.append(
                    f"L-04 forbidden browser arg '{needle}' in {tauri_conf} window '{label}'"
                )
    return errors


def check_cargo_lock_banned(
    cargo_lock: Path,
    workspace_manifests: list[Path] | None = None,
    *,
    strict_banned: bool = False,
) -> tuple[list[str], list[str]]:
    if not cargo_lock.is_file():
        return [f"Cargo.lock not found: {cargo_lock}"], []
    try:
        data = tomllib.loads(cargo_lock.read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError) as exc:
        return [f"Invalid Cargo.lock ({cargo_lock}): {exc}"], []

    packages = data.get("package") or []
    present: set[str] = set()
    rev_deps: dict[str, set[str]] = {}
    for pkg in packages:
        name = pkg.get("name", "")
        present.add(name)
        for dep in pkg.get("dependencies") or []:
            dep_name = dep.split()[0]
            rev_deps.setdefault(dep_name, set()).add(name)

    errors: list[str] = []
    warnings: list[str] = []

    if workspace_manifests:
        for mf in workspace_manifests:
            if not mf.is_file():
                continue
            mf_text = mf.read_text(encoding="utf-8", errors="replace")
            for banned in BANNED_CRATES:
                if re.search(rf"(?m)^\s*{re.escape(banned)}\s*=", mf_text):
                    errors.append(f"Banned dependency '{banned}' directly declared in {mf}")

    for banned in BANNED_CRATES:
        if banned not in present:
            continue
        parents = sorted(rev_deps.get(banned, set()))
        if banned == "brotli" and not strict_banned and parents and set(parents) <= ALLOWED_BROTLI_TRANSITIVE_PARENTS:
            warnings.append(
                f"WARN: transitive banned dep 'brotli' pulled only by {parents} "
                "(upstream Tauri v2 default compression; use --strict-banned to fail)."
            )
            continue
        errors.append(f"Banned Rust dependency in Cargo.lock: '{banned}' (required by: {parents or ['root/unknown']})")
    return errors, warnings


def check_binary(
    binary_path: Path,
    *,
    installer_platform: str | None = None,
    p2p_mode: str = "lazy",
    check_pe_imports: bool = True,
) -> list[str]:
    if not binary_path.exists():
        return [f"Binary path not found: {binary_path}"]
    errors: list[str] = []

    # 1. Reject universal fat Mach-O binaries
    errors.extend(SIZE_BUDGET.check_macho(binary_path))

    # 2. Windows PE import audit (fail closed when objdump is missing or fails)
    if check_pe_imports and binary_path.is_file() and binary_path.suffix.lower() in (".exe", ".dll"):
        objdump = shutil.which("llvm-objdump") or shutil.which("objdump")
        if not objdump:
            errors.append(
                f"Required PE import audit tool (llvm-objdump/objdump) not found for {binary_path}"
            )
        else:
            proc = subprocess.run([objdump, "-p", str(binary_path)], capture_output=True, text=True, check=False)
            if proc.returncode != 0:
                errors.append(
                    f"PE import audit ({Path(objdump).name}) failed ({proc.returncode}) for {binary_path}"
                )
            else:
                for line in proc.stdout.splitlines():
                    if "DLL Name:" not in line:
                        continue
                    dll = line.split("DLL Name:", 1)[1].strip().lower()
                    for bad in BANNED_PE_IMPORT_SUBSTRINGS:
                        if bad in dll:
                            errors.append(f"Unexpected/banned PE import '{dll}' in {binary_path}")

    # 3. Compressed size gate
    if binary_path.is_file():
        if installer_platform:
            errors.extend(SIZE_BUDGET.check_installer(binary_path, installer_platform, p2p_mode))
        else:
            raw = binary_path.read_bytes()
            comp_bytes = len(lzma.compress(raw, format=lzma.FORMAT_XZ, preset=6)) if raw else 0
            max_bytes = MAX_CORE_LZMA_MB * MB_BYTES
            if comp_bytes > max_bytes:
                errors.append(
                    f"Core binary LZMA budget exceeded: {comp_bytes:,} B "
                    f"({comp_bytes / MB_BYTES:.2f} MB) > {MAX_CORE_LZMA_MB} MB ({binary_path})"
                )
    return errors


def check_licenses_files(licenses_md: Path, notice_file: Path) -> list[str]:
    errors: list[str] = []
    combined = ""
    for fpath in (licenses_md, notice_file):
        if not fpath.is_file() or fpath.stat().st_size == 0:
            errors.append(f"Missing or empty license/notice file: {fpath}")
        else:
            combined += "\n" + fpath.read_text(encoding="utf-8", errors="replace").lower()
    for token in REQUIRED_LICENSE_TOKENS:
        if token not in combined:
            errors.append(f"Missing required notice token '{token}' in THIRD_PARTY_LICENSES.md / NOTICE")
    return errors


def _make_icns(payload: bytes = b"\x89PNGtest", *, le_total: bool = False) -> bytes:
    chunk = b"ic07" + struct.pack(">I", 8 + len(payload)) + payload
    total = 8 + len(chunk)
    return b"icns" + struct.pack("<I" if le_total else ">I", total) + chunk


def run_self_test() -> int:
    passed = 0

    def expect(ok: bool, msg: str) -> None:
        nonlocal passed
        if not ok:
            print(f"FAIL: {msg}", file=sys.stderr)
            raise AssertionError(msg)
        passed += 1
        print(f"PASS: {msg}")

    with tempfile.TemporaryDirectory(prefix="nuvio-hygiene-selftest-") as td:
        base = Path(td)

        # 1. tauri:: in crates
        c_ok = base / "crates_ok"
        c_ok.mkdir()
        (c_ok / "lib.rs").write_text('// Zero tauri:: imports\n/* tauri::nested /* tauri::x */ */\nlet s = "tauri::str";\nlet r = r#"tauri::raw"#;\n', encoding="utf-8")
        expect(not check_no_tauri_in_crates(c_ok), "crates comments/strings ignored")

        c_bad = base / "crates_bad"
        c_bad.mkdir()
        (c_bad / "lib.rs").write_text("use tauri::Manager;\n", encoding="utf-8")
        expect(bool(check_no_tauri_in_crates(c_bad)), "crates real tauri:: import rejected")

        # 2. UI deps cap <= 4 & allowlist
        pkg_ok = base / "pkg_ok.json"
        pkg_ok.write_text(json.dumps({"dependencies": {k: "1.0.0" for k in sorted(ALLOWED_UI_DEPS)}}), encoding="utf-8")
        expect(not check_ui_dependencies(pkg_ok), "UI 4 allowlisted deps pass")

        pkg_bad = base / "pkg_bad.json"
        bad_deps = {k: "1.0.0" for k in sorted(ALLOWED_UI_DEPS)}
        bad_deps["lodash"] = "4.17.21"
        pkg_bad.write_text(json.dumps({"dependencies": bad_deps}), encoding="utf-8")
        expect(len(check_ui_dependencies(pkg_bad)) == 2, "UI 5th/unapproved dep rejected")

        # 3. innerHTML / dangerouslySetInnerHTML
        ui_ok = base / "ui_ok"
        ui_ok.mkdir()
        (ui_ok / "a.css").write_text("/* zero innerHTML */\n.box { color: red; }\n", encoding="utf-8")
        (ui_ok / "a.ts").write_text("// no dangerouslySetInnerHTML\nexport const x = 'ok';\n", encoding="utf-8")
        expect(not check_no_unsafe_html(ui_ok), "UI comment mentions ignored")

        ui_bad = base / "ui_bad"
        ui_bad.mkdir()
        (ui_bad / "bad.tsx").write_text("el.innerHTML = data;\n", encoding="utf-8")
        expect(bool(check_no_unsafe_html(ui_bad)), "UI innerHTML assignment rejected")

        # 4. Duplicate assets (intentional mirror allowed, accidental dup rejected)
        r1 = base / "apps" / "icons"
        r2 = base / "assets" / "icons"
        r1.mkdir(parents=True)
        r2.mkdir(parents=True)
        (r1 / "icon.icns").write_bytes(b"orig-icns")
        (r2 / "app-icon-arctic_blue-transparent.icns").write_bytes(b"orig-icns")
        expect(not check_duplicate_assets([r1, r2]), "intentional icon mirror allowed")
        (r2 / "dup.png").write_bytes(b"dup-bytes")
        (r2 / "dup2.png").write_bytes(b"dup-bytes")
        expect(bool(check_duplicate_assets([r1, r2])), "accidental duplicate asset rejected")

        # 5. All 7 ICNS colorways
        ic_dir = base / "icns7"
        ic_dir.mkdir()
        for c in ICON_COLORWAYS:
            (ic_dir / f"app-icon-{c}-transparent.icns").write_bytes(_make_icns(c.encode("ascii")))
        expect(not check_all_icns_colorways(ic_dir), "all 7 valid BE .icns pass")
        (ic_dir / "app-icon-gold-transparent.icns").write_bytes(_make_icns(b"gold", le_total=True))
        expect(bool(check_all_icns_colorways(ic_dir)), "corrupt LE gold .icns rejected")
        (ic_dir / "app-icon-gold-transparent.icns").unlink()
        expect(bool(check_all_icns_colorways(ic_dir)), "missing gold .icns rejected")

        # 6. Windows packaging P0-07
        win_ok = base / "win_ok"
        win_ok.mkdir()
        (win_ok / "frag.wxs").write_text("<Fragment/>\n", encoding="utf-8")
        expect(not check_windows_packaging(win_ok), "clean WiX passes")
        (win_ok / "bad.wxs").write_text("<CustomAction Id='WixRemoveFoldersEx'/>\n", encoding="utf-8")
        expect(bool(check_windows_packaging(win_ok)), "WixRemoveFoldersEx rejected")

        # 7. Cargo.lock banned crates
        lock_ok = base / "Cargo.ok.lock"
        lock_ok.write_text('[[package]]\nname = "rustls"\nversion = "0.23.0"\n', encoding="utf-8")
        errs, warns = check_cargo_lock_banned(lock_ok)
        expect(not errs and not warns, "clean Cargo.lock passes")

        lock_brotli_tauri = base / "Cargo.tauri.lock"
        lock_brotli_tauri.write_text(
            '[[package]]\nname = "brotli"\nversion = "9.0.0"\n'
            '[[package]]\nname = "tauri-codegen"\nversion = "2.8.0"\ndependencies = ["brotli"]\n',
            encoding="utf-8",
        )
        errs, warns = check_cargo_lock_banned(lock_brotli_tauri)
        expect(not errs and len(warns) == 1, "tauri-codegen transitive brotli warns in default mode")
        errs_strict, _ = check_cargo_lock_banned(lock_brotli_tauri, strict_banned=True)
        expect(bool(errs_strict), "tauri-codegen transitive brotli fails in --strict-banned mode")

        lock_brotli_bad = base / "Cargo.bad.lock"
        lock_brotli_bad.write_text(
            '[[package]]\nname = "brotli"\nversion = "9.0.0"\n'
            '[[package]]\nname = "nuvio-core"\nversion = "0.1.0"\ndependencies = ["brotli"]\n',
            encoding="utf-8",
        )
        errs, _ = check_cargo_lock_banned(lock_brotli_bad)
        expect(bool(errs), "non-tauri brotli dependency rejected")

        lock_banned = base / "Cargo.aws.lock"
        lock_banned.write_text('[[package]]\nname = "aws-lc-rs"\nversion = "1.0.0"\n', encoding="utf-8")
        errs, _ = check_cargo_lock_banned(lock_banned)
        expect(bool(errs), "aws-lc-rs rejected")

        # 8. Binary checks (fat Mach-O rejected + LZMA size budget)
        fat = base / "fat.dylib"
        fat.write_bytes(struct.pack(">II", 0xCAFEBABE, 2) + b"\x00" * 32)
        expect(bool(check_binary(fat, check_pe_imports=False)), "fat Mach-O CAFEBABE rejected")

        over_core = base / "huge.bin"
        over_core.write_bytes(os.urandom(MAX_CORE_LZMA_MB * MB_BYTES + 100_000))
        expect(bool(check_binary(over_core, check_pe_imports=False)), "oversized core binary LZMA rejected")

        tiny_ok = base / "tiny.bin"
        tiny_ok.write_bytes(b"ok-core")
        expect(not check_binary(tiny_ok, check_pe_imports=False), "tiny clean binary passes")

        # 8b. Missing objdump must fail closed for PE files
        pe_dummy = base / "dummy.dll"
        pe_dummy.write_bytes(b"MZ")
        orig_which = shutil.which
        try:
            shutil.which = lambda _name: None
            expect(bool(check_binary(pe_dummy, check_pe_imports=True)), "missing objdump fails PE audit")
        finally:
            shutil.which = orig_which

        # 9. License files
        lic_md = base / "THIRD_PARTY_LICENSES.md"
        notice = base / "NOTICE"
        lic_md.write_text(" ".join(REQUIRED_LICENSE_TOKENS), encoding="utf-8")
        notice.write_text("GPL-3.0-or-later notice", encoding="utf-8")
        expect(not check_licenses_files(lic_md, notice), "complete licenses/notice pass")
        lic_md.write_text("missing tokens", encoding="utf-8")
        expect(bool(check_licenses_files(lic_md, notice)), "incomplete licenses rejected")

        # 10. tauri.conf.json browser args (L-04)
        conf_ok = base / "tauri.ok.conf.json"
        conf_ok.write_text(
            json.dumps({"app": {"windows": [{"label": "main", "additionalBrowserArgs": "--disable-features=Translate --no-pings"}]}}),
            encoding="utf-8",
        )
        expect(not check_tauri_browser_args(conf_ok), "clean tauri.conf.json browser args pass")

        conf_smartscreen = base / "tauri.smartscreen.conf.json"
        conf_smartscreen.write_text(
            json.dumps({"app": {"windows": [{"label": "main", "additionalBrowserArgs": "--disable-features=msSmartScreenProtection,Translate"}]}}),
            encoding="utf-8",
        )
        expect(bool(check_tauri_browser_args(conf_smartscreen)), "msSmartScreenProtection rejected")

        conf_crash = base / "tauri.crash.conf.json"
        conf_crash.write_text(
            json.dumps({"app": {"windows": [{"label": "main", "additionalBrowserArgs": "--disable-crash-reporter --no-pings"}]}}),
            encoding="utf-8",
        )
        expect(bool(check_tauri_browser_args(conf_crash)), "--disable-crash-reporter rejected")

    print(f"SELF-TEST OK: {passed} assertions passed.")
    return 0


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    p = argparse.ArgumentParser(description="NuvioAir release hygiene gate")
    p.add_argument("--root", type=Path, default=REPO_ROOT, help="Repository root (default: auto-detected)")
    p.add_argument("--binary", type=Path, help="Optional binary/app/installer path for Mach-O/PE/LZMA checks")
    p.add_argument("--installer-platform", help="If set with --binary, check full installer budget (e.g. win-x64)")
    p.add_argument("--p2p", choices=("lazy", "bundled"), default="lazy")
    p.add_argument("--strict-banned", action="store_true", help="Fail even on upstream Tauri transitive brotli")
    p.add_argument("--self-test", action="store_true", help="Run positive & negative self-tests for every gate")
    return p.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    if args.self_test:
        return run_self_test()

    root = args.root.resolve()
    errors: list[str] = []
    warnings: list[str] = []

    errors.extend(check_no_tauri_in_crates(root / "crates"))
    errors.extend(check_ui_dependencies(root / "apps" / "desktop-tauri" / "ui" / "package.json"))
    errors.extend(check_no_unsafe_html(root / "apps" / "desktop-tauri" / "ui" / "src"))
    errors.extend(
        check_duplicate_assets([
            root / "apps" / "desktop-tauri" / "icons",
            root / "assets",
            root / "crates" / "nuvio-app" / "assets",
        ])
    )
    errors.extend(
        check_all_icns_colorways(
            root / "assets" / "icons",
            root / "apps" / "desktop-tauri" / "icons",
        )
    )
    errors.extend(check_windows_packaging(root / "packaging" / "windows"))
    errors.extend(check_tauri_browser_args(root / "apps" / "desktop-tauri" / "tauri.conf.json"))

    ws_manifests = [
        root / "Cargo.toml",
        *sorted((root / "crates").glob("*/Cargo.toml")),
        *sorted((root / "apps").glob("*/Cargo.toml")),
    ]
    lock_errs, lock_warns = check_cargo_lock_banned(
        root / "Cargo.lock",
        ws_manifests,
        strict_banned=args.strict_banned,
    )
    errors.extend(lock_errs)
    warnings.extend(lock_warns)

    errors.extend(check_licenses_files(root / "THIRD_PARTY_LICENSES.md", root / "NOTICE"))

    if args.binary is not None:
        errors.extend(
            check_binary(
                args.binary,
                installer_platform=args.installer_platform,
                p2p_mode=args.p2p,
            )
        )

    for w in warnings:
        print(w, file=sys.stderr)

    if errors:
        for e in errors:
            print(f"FAIL: {e}", file=sys.stderr)
        return 1

    print("OK: All release hygiene checks passed.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
