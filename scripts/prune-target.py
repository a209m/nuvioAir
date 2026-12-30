#!/usr/bin/env python3
"""LRU pruner enforcing a hard size cap on Cargo's `target/` directory.

Pure Python 3 standard library only. Safe to run from `.git/hooks/post-commit`:
never follows symlinks or Windows NTFS junctions/reparse points, skips profiles
locked by an active Cargo build, validates the target directory guard before
deleting, and skips locked/unreadable files without failing.

Eviction order (stops as soon as total `target/` size <= --max-gb):
  1. Stale `<profile>/incremental/<crate>-<hash>` dirs (keeps 1 newest/crate)
  2. Stale `<profile>/build/` hash dirs (keeps 1 newest per Cargo unit key
     from `fingerprint/*.json` across both nested Cargo 1.96+/1.100+
     `build/<crate>/<hash>` and flat `build/<crate>-<hash>`)
  3. Stale `<profile>/deps/*` hash groups (keeps 1 newest per unit key)
  4. Hard-cap fallback: evict remaining `incremental/*` then `build/` hash
     dirs oldest-first until under cap.
"""

from __future__ import annotations

import argparse
import json
import math
import os
import re
import stat
import sys
import tempfile
import time
from pathlib import Path

GIB_BYTES = 1024**3
REPO_ROOT = Path(__file__).resolve().parents[1]
HEX_DIR_RE = re.compile(r"^[0-9a-f]{8,}$")
FLAT_HASH_RE = re.compile(r"^(.+)-([0-9a-f]{8,})$")
DEP_HASH_RE = re.compile(r"^(.+?)-([0-9a-f]{8,})(?:\..*)?$")
LOCK_FILENAMES = (".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock")
FILE_ATTRIBUTE_REPARSE_POINT = getattr(stat, "FILE_ATTRIBUTE_REPARSE_POINT", 0x0400)


def _is_reparse_or_symlink(st: os.stat_result) -> bool:
    if stat.S_ISLNK(st.st_mode):
        return True
    if os.name == "nt":
        attrs = getattr(st, "st_file_attributes", 0)
        if attrs & FILE_ATTRIBUTE_REPARSE_POINT:
            return True
    return False


def _is_real_dir(path: Path) -> bool:
    try:
        st = os.lstat(path)
        return not _is_reparse_or_symlink(st) and stat.S_ISDIR(st.st_mode)
    except OSError:
        return False


def _is_real_file(path: Path) -> bool:
    try:
        st = os.lstat(path)
        return not _is_reparse_or_symlink(st) and stat.S_ISREG(st.st_mode)
    except OSError:
        return False


def _exists_lstat(path: Path) -> bool:
    try:
        os.lstat(path)
        return True
    except (FileNotFoundError, NotADirectoryError):
        return False
    except OSError:
        return True


def _canon_json(val: object) -> str:
    return json.dumps(val, sort_keys=True, separators=(",", ":"), default=str)


def _validate_target_dir(target_dir: Path) -> None:
    try:
        st = os.lstat(target_dir)
    except FileNotFoundError:
        raise ValueError(f"Target directory does not exist: {target_dir}")
    except OSError as exc:
        raise ValueError(f"Cannot inspect target directory '{target_dir}': {exc}")
    if _is_reparse_or_symlink(st):
        raise ValueError(f"Refusing symlink/reparse target directory: {target_dir}")
    if not stat.S_ISDIR(st.st_mode):
        raise ValueError(f"Target path is not a directory: {target_dir}")
    if target_dir.name != "target" and not _is_real_file(target_dir / "CACHEDIR.TAG"):
        raise ValueError(
            f"Safety guard rejected '{target_dir}': directory must be named 'target' "
            "or contain CACHEDIR.TAG."
        )


def _is_profile_locked(prof: Path) -> bool:
    """Non-blocking probe on Cargo's profile lock files (fail-closed on lock errors)."""
    for name in LOCK_FILENAMES:
        lock_path = prof / name
        if not _is_real_file(lock_path):
            continue

        fd: int | None = None
        try:
            open_flags = os.O_RDWR | getattr(os, "O_NOFOLLOW", 0)
            fd = os.open(lock_path, open_flags)
            if os.name == "nt":
                import msvcrt

                try:
                    os.lseek(fd, 0, os.SEEK_SET)
                    msvcrt.locking(fd, msvcrt.LK_NBLCK, 1)
                except OSError:
                    return True
                try:
                    os.lseek(fd, 0, os.SEEK_SET)
                    msvcrt.locking(fd, msvcrt.LK_UNLCK, 1)
                except OSError as exc:
                    print(f"WARN: failed to unlock {lock_path}: {exc}", file=sys.stderr)
            else:
                import fcntl

                try:
                    fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except OSError:
                    return True
                try:
                    fcntl.flock(fd, fcntl.LOCK_UN)
                except OSError as exc:
                    print(f"WARN: failed to unlock {lock_path}: {exc}", file=sys.stderr)
        except PermissionError:
            return True
        except OSError:
            return True
        finally:
            if fd is not None:
                try:
                    os.close(fd)
                except OSError as exc:
                    print(f"WARN: failed to close {lock_path}: {exc}", file=sys.stderr)
    return False


def _dir_stats(path: Path) -> tuple[int, float]:
    """Return (total_bytes, max_mtime) without following symlinks or reparse points."""
    total = 0
    max_mtime = 0.0
    try:
        st = os.lstat(path)
        max_mtime = st.st_mtime
        if _is_reparse_or_symlink(st):
            return 0, max_mtime
        if stat.S_ISREG(st.st_mode):
            return st.st_size, max_mtime
    except OSError:
        return 0, 0.0

    stack = [str(path)]
    while stack:
        cur = stack.pop()
        try:
            with os.scandir(cur) as it:
                for entry in it:
                    try:
                        est = entry.stat(follow_symlinks=False)
                        if est.st_mtime > max_mtime:
                            max_mtime = est.st_mtime
                        if _is_reparse_or_symlink(est):
                            continue
                        if stat.S_ISDIR(est.st_mode):
                            stack.append(entry.path)
                        elif stat.S_ISREG(est.st_mode):
                            total += est.st_size
                    except OSError:
                        continue
        except OSError:
            continue
    return total, max_mtime


def _unlink_regular_or_link(path: str, st: os.stat_result) -> tuple[int, int]:
    is_link = _is_reparse_or_symlink(st)
    try:
        os.unlink(path)
        return (st.st_size if (not is_link and stat.S_ISREG(st.st_mode)) else 0), 0
    except PermissionError:
        if is_link:
            return 0, 1
        try:
            os.chmod(path, stat.S_IWUSR | stat.S_IRUSR)
            os.unlink(path)
            return (st.st_size if stat.S_ISREG(st.st_mode) else 0), 0
        except OSError:
            return 0, 1
    except OSError:
        return 0, 1


def _remove_entry_best_effort(path: Path) -> tuple[int, int]:
    """Delete a file, symlink/junction, or directory tree without following links.

    Returns (freed_bytes, skipped_errors).
    """
    freed = 0
    skipped = 0
    try:
        st = os.lstat(path)
    except OSError:
        return 0, 1

    if _is_reparse_or_symlink(st):
        try:
            if os.name == "nt" and stat.S_ISDIR(st.st_mode):
                os.rmdir(path)
            else:
                os.unlink(path)
            return 0, 0
        except OSError:
            return 0, 1

    if not stat.S_ISDIR(st.st_mode):
        return _unlink_regular_or_link(str(path), st)

    dirs_to_remove: list[str] = []
    stack = [str(path)]
    while stack:
        cur = stack.pop()
        dirs_to_remove.append(cur)
        try:
            with os.scandir(cur) as it:
                for entry in it:
                    try:
                        est = entry.stat(follow_symlinks=False)
                        if _is_reparse_or_symlink(est):
                            try:
                                if os.name == "nt" and stat.S_ISDIR(est.st_mode):
                                    os.rmdir(entry.path)
                                else:
                                    os.unlink(entry.path)
                            except OSError:
                                skipped += 1
                        elif stat.S_ISDIR(est.st_mode):
                            stack.append(entry.path)
                        else:
                            f, s = _unlink_regular_or_link(entry.path, est)
                            freed += f
                            skipped += s
                    except OSError:
                        skipped += 1
        except OSError:
            skipped += 1

    for d in reversed(dirs_to_remove):
        try:
            os.rmdir(d)
        except OSError:
            skipped += 1
    return freed, skipped


def _read_unit_key_from_fp_dir(fp_dir: Path, crate: str, digest: str) -> tuple[object, ...]:
    """Extract Cargo unit identity from `fingerprint/*.json` so distinct active units stay kept."""
    if not _is_real_dir(fp_dir):
        return (crate, f"nofp-{digest}")
    json_files: list[Path] = []
    try:
        with os.scandir(fp_dir) as it:
            for e in it:
                if not e.name.endswith(".json"):
                    continue
                try:
                    est = e.stat(follow_symlinks=False)
                    if not _is_reparse_or_symlink(est) and stat.S_ISREG(est.st_mode):
                        json_files.append(Path(e.path))
                except OSError:
                    continue
    except OSError:
        return (crate, f"nofp-{digest}")
    if not json_files:
        return (crate, f"nofp-{digest}")
    json_files.sort()
    jf = json_files[0]
    try:
        data = json.loads(jf.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError, ValueError):
        return (crate, jf.stem)
    if not isinstance(data, dict):
        return (crate, jf.stem)

    if jf.stem.startswith("run-build-script-"):
        raw_deps = data.get("deps")
        dep_refs = []
        if isinstance(raw_deps, list):
            for d in raw_deps:
                if isinstance(d, list) and len(d) >= 2:
                    dep_refs.append([d[0], d[1], d[3] if len(d) > 3 else None])
        if not dep_refs:
            return (crate, jf.stem, f"nodeps-{digest}")
        dep_refs.sort(key=_canon_json)
        return (crate, jf.stem, "run-deps", _canon_json(dep_refs))

    return (
        crate,
        jf.stem,
        _canon_json(data.get("compile_kind")),
        _canon_json(data.get("features")),
        _canon_json(data.get("profile")),
        _canon_json(data.get("target")),
        _canon_json(data.get("path")),
        _canon_json(data.get("config")),
        _canon_json(data.get("rustflags")),
    )


def _discover_profile_dirs(target_dir: Path) -> list[Path]:
    """Find `<target>/<profile>` and `<target>/<triple>/<profile>` dirs."""
    profiles: list[Path] = []
    markers = ("incremental", "build", "deps")
    try:
        with os.scandir(target_dir) as it:
            children = sorted(
                Path(e.path)
                for e in it
                if not _is_reparse_or_symlink(e.stat(follow_symlinks=False))
                and e.is_dir(follow_symlinks=False)
            )
    except OSError:
        return profiles

    for child in children:
        if any(_is_real_dir(child / m) for m in markers):
            profiles.append(child)
            continue
        if child.name == "tmp" or child.name.startswith("."):
            continue
        try:
            with os.scandir(child) as gcit:
                grandchildren = sorted(
                    Path(e.path)
                    for e in gcit
                    if not _is_reparse_or_symlink(e.stat(follow_symlinks=False))
                    and e.is_dir(follow_symlinks=False)
                )
        except OSError:
            continue
        for gc in grandchildren:
            if any(_is_real_dir(gc / m) for m in markers):
                profiles.append(gc)
    return profiles


def _stale_incremental(
    profiles: list[Path],
) -> tuple[list[tuple[float, int, list[Path]]], list[tuple[float, int, list[Path]]]]:
    """Return (stale_items, kept_items) as (mtime, size, [dir_path])."""
    stale: list[tuple[float, int, list[Path]]] = []
    kept: list[tuple[float, int, list[Path]]] = []
    for prof in profiles:
        inc = prof / "incremental"
        if not _is_real_dir(inc):
            continue
        groups: dict[str, list[tuple[float, int, Path]]] = {}
        try:
            with os.scandir(inc) as it:
                entries = list(it)
        except OSError:
            continue
        for entry in entries:
            try:
                est = entry.stat(follow_symlinks=False)
                if _is_reparse_or_symlink(est) or not stat.S_ISDIR(est.st_mode):
                    continue
            except OSError:
                continue
            p = Path(entry.path)
            crate = p.name.rsplit("-", 1)[0] if "-" in p.name else p.name
            sz, mt = _dir_stats(p)
            groups.setdefault(crate, []).append((mt, sz, p))
        for items in groups.values():
            items.sort(key=lambda x: (x[0], x[2].name), reverse=True)
            kept.append((items[0][0], items[0][1], [items[0][2]]))
            for mt, sz, p in items[1:]:
                stale.append((mt, sz, [p]))
    return stale, kept


def _nested_hash_subdirs(crate_dir: Path) -> tuple[list[Path], bool]:
    """Return (valid_hash_subdirs, saw_nested_marker) safely per entry."""
    sub_hashes: list[Path] = []
    saw_nested_marker = False
    try:
        with os.scandir(crate_dir) as it:
            for e in it:
                if not HEX_DIR_RE.match(e.name):
                    continue
                saw_nested_marker = True
                try:
                    est = e.stat(follow_symlinks=False)
                    if not _is_reparse_or_symlink(est) and stat.S_ISDIR(est.st_mode):
                        sub_hashes.append(Path(e.path))
                except OSError:
                    continue
    except OSError:
        return [], True
    return sub_hashes, saw_nested_marker


def _stale_build(
    profiles: list[Path],
) -> tuple[list[tuple[float, int, list[Path]]], list[tuple[float, int, list[Path]]]]:
    """Support both Cargo 1.96+/1.100+ nested `build/<crate>/<hash>` and flat `build/<crate>-<hash>`."""
    stale: list[tuple[float, int, list[Path]]] = []
    kept: list[tuple[float, int, list[Path]]] = []
    for prof in profiles:
        bld = prof / "build"
        if not _is_real_dir(bld):
            continue
        fp_root = prof / ".fingerprint"
        unit_groups: dict[tuple[object, ...], list[tuple[float, int, Path]]] = {}
        try:
            with os.scandir(bld) as it:
                entries = list(it)
        except OSError:
            continue
        for entry in entries:
            try:
                est = entry.stat(follow_symlinks=False)
                if _is_reparse_or_symlink(est) or not stat.S_ISDIR(est.st_mode):
                    continue
            except OSError:
                continue
            p = Path(entry.path)
            sub_hashes, saw_nested_marker = _nested_hash_subdirs(p)
            if saw_nested_marker:
                # Nested Cargo layout: `build/<crate>/<hash>` (handles crate names ending in `-<hex>`).
                for hp in sub_hashes:
                    sz, mt = _dir_stats(hp)
                    key = _read_unit_key_from_fp_dir(hp / "fingerprint", p.name, hp.name)
                    unit_groups.setdefault(key, []).append((mt, sz, hp))
                continue

            m = FLAT_HASH_RE.match(p.name)
            if m:
                crate, digest = m.group(1), m.group(2)
                sz, mt = _dir_stats(p)
                fp_dir = fp_root / p.name
                if _is_real_dir(fp_dir):
                    key = _read_unit_key_from_fp_dir(fp_dir, crate, digest)
                else:
                    kind = "flat-run" if _is_real_dir(p / "out") else "flat-bin"
                    key = (crate, kind)
                unit_groups.setdefault(key, []).append((mt, sz, p))

        for items in unit_groups.values():
            items.sort(key=lambda x: (x[0], x[2].name), reverse=True)
            kept.append((items[0][0], items[0][1], [items[0][2]]))
            for mt, sz, hp in items[1:]:
                stale.append((mt, sz, [hp]))
    return stale, kept


def _resolve_dep_fingerprint(fp_root: Path, crate: str, digest: str) -> tuple[str, Path | None]:
    """Match `.fingerprint/` without stripping legitimate `lib*` crate prefixes prematurely."""
    candidates: list[str] = [crate.replace("_", "-"), crate]
    if crate.startswith("lib") and len(crate) > 3:
        stripped = crate[3:]
        candidates.extend([stripped.replace("_", "-"), stripped])

    seen: set[str] = set()
    for cand in candidates:
        if cand in seen:
            continue
        seen.add(cand)
        fp_dir = fp_root / f"{cand}-{digest}"
        if _is_real_dir(fp_dir):
            return cand, fp_dir
    fallback = crate[3:] if crate.startswith("lib") and len(crate) > 3 else crate
    return fallback, None


def _stale_deps(profiles: list[Path]) -> list[tuple[float, int, list[Path]]]:
    stale: list[tuple[float, int, list[Path]]] = []
    for prof in profiles:
        deps = prof / "deps"
        if not _is_real_dir(deps):
            continue
        fp_root = prof / ".fingerprint"
        groups: dict[tuple[object, ...], dict[str, list[tuple[float, int, Path]]]] = {}
        try:
            with os.scandir(deps) as it:
                entries = list(it)
        except OSError:
            continue
        for entry in entries:
            try:
                est = entry.stat(follow_symlinks=False)
                if _is_reparse_or_symlink(est) or not stat.S_ISREG(est.st_mode):
                    continue
            except OSError:
                continue
            m = DEP_HASH_RE.match(entry.name)
            if not m:
                continue
            crate, digest = m.group(1), m.group(2)
            resolved_crate, fp_dir = _resolve_dep_fingerprint(fp_root, crate, digest)
            if fp_dir is not None:
                unit_key = _read_unit_key_from_fp_dir(fp_dir, resolved_crate, digest)
            else:
                unit_key = (resolved_crate, "default")
            groups.setdefault(unit_key, {}).setdefault(digest, []).append(
                (est.st_mtime, est.st_size, Path(entry.path))
            )
        for by_hash in groups.values():
            if len(by_hash) <= 1:
                continue
            ranked = []
            for digest, flist in by_hash.items():
                max_mt = max(x[0] for x in flist)
                total_sz = sum(x[1] for x in flist)
                paths = [x[2] for x in flist]
                ranked.append((max_mt, total_sz, digest, paths))
            ranked.sort(key=lambda x: (x[0], x[2]), reverse=True)
            for max_mt, total_sz, _digest, paths in ranked[1:]:
                stale.append((max_mt, total_sz, paths))
    return stale


def _max_gb_to_bytes(max_gb: float) -> int:
    if not math.isfinite(max_gb) or max_gb < 0:
        raise ValueError(f"max_gb must be a finite number >= 0 (got {max_gb!r})")
    scaled = max_gb * GIB_BYTES
    if not math.isfinite(scaled):
        raise ValueError(f"max_gb overflows byte conversion (got {max_gb!r})")
    return int(scaled)


def prune_target(
    target_dir: Path,
    max_gb: float,
    *,
    dry_run: bool = False,
) -> dict[str, int]:
    max_bytes = _max_gb_to_bytes(max_gb)
    _validate_target_dir(target_dir)
    initial_bytes, _ = _dir_stats(target_dir)
    stats = {
        "initial_bytes": initial_bytes,
        "max_bytes": max_bytes,
        "freed_bytes": 0,
        "deleted_items": 0,
        "skipped_errors": 0,
        "skipped_profiles": 0,
        "final_bytes": initial_bytes,
    }
    if initial_bytes <= max_bytes:
        return stats

    all_profiles = _discover_profile_dirs(target_dir)
    profiles: list[Path] = []
    for prof in all_profiles:
        if _is_profile_locked(prof):
            stats["skipped_profiles"] += 1
        else:
            profiles.append(prof)

    stale_inc, kept_inc = _stale_incremental(profiles)
    stale_bld, kept_bld = _stale_build(profiles)
    stale_deps = _stale_deps(profiles)

    phases = [
        sorted(stale_inc, key=lambda x: x[0]),
        sorted(stale_bld, key=lambda x: x[0]),
        sorted(stale_deps, key=lambda x: x[0]),
        sorted(kept_inc, key=lambda x: x[0]),
        sorted(kept_bld, key=lambda x: x[0]),
    ]

    remaining = initial_bytes
    for phase in phases:
        for _mt, est_sz, paths in phase:
            if remaining <= max_bytes:
                break
            if dry_run:
                stats["freed_bytes"] += est_sz
                stats["deleted_items"] += len(paths)
                remaining = max(0, remaining - est_sz)
            else:
                item_freed = 0
                item_skipped = 0
                item_deleted = 0
                for p in paths:
                    f, s = _remove_entry_best_effort(p)
                    item_freed += f
                    item_skipped += s
                    if not _exists_lstat(p):
                        item_deleted += 1
                stats["freed_bytes"] += item_freed
                stats["skipped_errors"] += item_skipped
                stats["deleted_items"] += item_deleted
                remaining = max(0, remaining - item_freed)
        if remaining <= max_bytes:
            break

    stats["final_bytes"] = remaining if dry_run else _dir_stats(target_dir)[0]
    return stats


def _parse_max_gb(raw: str, source: str) -> float:
    try:
        val = float(raw)
    except ValueError as exc:
        raise ValueError(f"Invalid {source} value {raw!r}: expected finite number >= 0") from exc
    _max_gb_to_bytes(val)
    return val


def _write_blob(path: Path, size: int, mtime: float) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(b"x" * size)
    os.utime(path, (mtime, mtime))


def _write_fp_json(
    fp_dir: Path,
    stem: str,
    *,
    compile_kind: object = 0,
    features: object = "[]",
    profile: object = 1,
    target: object = 1,
    path: object = 1,
    config: object = 1,
    rustflags: object = None,
    deps: object = None,
) -> None:
    fp_dir.mkdir(parents=True, exist_ok=True)
    payload: dict[str, object] = {
        "compile_kind": compile_kind,
        "features": features,
        "profile": profile,
        "target": target,
        "path": path,
        "config": config,
        "rustflags": [] if rustflags is None else rustflags,
    }
    if deps is not None:
        payload["deps"] = deps
    (fp_dir / f"{stem}.json").write_text(json.dumps(payload), encoding="utf-8")


def run_self_test() -> int:
    passed = 0

    def expect(ok: bool, label: str) -> None:
        nonlocal passed
        if not ok:
            print(f"FAIL: {label}", file=sys.stderr)
            raise AssertionError(label)
        passed += 1
        print(f"PASS: {label}")

    now = time.time()
    with tempfile.TemporaryDirectory(prefix="nuvio-prune-selftest-") as td:
        base = Path(td)

        # 1. Safety guard rejects non-target directory without CACHEDIR.TAG.
        bad = base / "not_target"
        bad.mkdir()
        rejected = False
        try:
            prune_target(bad, max_gb=0)
        except ValueError:
            rejected = True
        expect(rejected, "safety guard rejects non-target dir without CACHEDIR.TAG")

        # 2. Non-finite / negative / overflowing max_gb rejected cleanly.
        for bad_val in (float("nan"), float("inf"), -1.0, 1e308):
            bad_rejected = False
            try:
                prune_target(bad, max_gb=bad_val)
            except ValueError:
                bad_rejected = True
            expect(bad_rejected, f"rejects invalid max_gb={bad_val!r}")

        # 3. Safety guard accepts dir with CACHEDIR.TAG.
        tagged = base / "custom_cache"
        tagged.mkdir()
        (tagged / "CACHEDIR.TAG").write_text("Signature: 8a477f597d28d172789f06886806bc55\n")
        res_ok = prune_target(tagged, max_gb=1)
        expect(res_ok["freed_bytes"] == 0, "CACHEDIR.TAG dir accepted under cap")

        # 4. Symlink / reparse-point guards (target root and nested child).
        real_ext = base / "external_data"
        real_ext.mkdir()
        (real_ext / "keep.txt").write_text("do-not-delete")
        link_target = base / "target_link"
        link_created = False
        link_err: OSError | None = None
        try:
            os.symlink(real_ext, link_target, target_is_directory=True)
            link_created = True
        except OSError as exc:
            link_err = exc
        if link_created:
            sym_rejected = False
            try:
                prune_target(link_target, max_gb=0)
            except ValueError:
                sym_rejected = True
            expect(sym_rejected and (real_ext / "keep.txt").exists(), "symlink target rejected safely")

            holder = base / "holder"
            holder.mkdir()
            (holder / "real.bin").write_bytes(b"a" * 100)
            os.symlink(real_ext, holder / "child_link", target_is_directory=True)
            sz, _ = _dir_stats(holder)
            _remove_entry_best_effort(holder)
            expect(sz == 100 and (real_ext / "keep.txt").exists(), "child symlink skipped in stats and unlinked safely")
        elif os.name == "nt":
            class _FakeStat:
                st_mode = stat.S_IFDIR
                st_file_attributes = FILE_ATTRIBUTE_REPARSE_POINT

            expect(
                link_err is not None and _is_reparse_or_symlink(_FakeStat()),
                "NTFS reparse-point bit detected on Windows",
            )

        # 5. Multi-version/feature run-build-script, multi-version lib-*, malformed FP JSON.
        tdir = base / "target"
        prof = tdir / "debug"
        inc_old = prof / "incremental" / "nuvio_app-aaaa1111" / "obj.bin"
        inc_new = prof / "incremental" / "nuvio_app-bbbb2222" / "obj.bin"
        nb_lib_old = prof / "build" / "nuvio-core" / "1111aaaa" / "out" / "lib.bin"
        nb_lib_new = prof / "build" / "nuvio-core" / "2222bbbb" / "out" / "lib.bin"
        nb_lib_v2 = prof / "build" / "nuvio-core" / "3333cccc" / "out" / "libv2.bin"
        nb_run_a = prof / "build" / "crc32fast" / "aaaa1111" / "out" / "ra.bin"
        nb_run_b = prof / "build" / "crc32fast" / "bbbb2222" / "out" / "rb.bin"
        nb_hexname = prof / "build" / "mycrate-deadbeef" / "4444dddd" / "out" / "h.bin"
        nb_badjson = prof / "build" / "badfp" / "5555eeee" / "out" / "j.bin"
        nb_unhash = prof / "build" / "unhashfp" / "6666ffff" / "out" / "u.bin"
        fb_old = prof / "build" / "serde-json-11111111" / "out" / "b.bin"
        fb_new = prof / "build" / "serde-json-22222222" / "out" / "b.bin"
        dep_old_r = prof / "deps" / "libfoo-11111111.rlib"
        dep_old_d = prof / "deps" / "foo-11111111.d"
        dep_new_r = prof / "deps" / "libfoo-22222222.rlib"
        dep_feat_r = prof / "deps" / "libfoo-33333333.rlib"
        dep_libload_a = prof / "deps" / "libloading-1111aaaa.rlib"
        dep_libload_b = prof / "deps" / "libloading-2222bbbb.d"

        _write_blob(inc_old, 2000, now - 300)
        _write_blob(inc_new, 1000, now - 10)
        _write_blob(nb_lib_old, 2000, now - 300)
        _write_fp_json(nb_lib_old.parents[1] / "fingerprint", "lib-nuvio_core", path=100, target=200)
        _write_blob(nb_lib_new, 1000, now - 20)
        _write_fp_json(nb_lib_new.parents[1] / "fingerprint", "lib-nuvio_core", path=100, target=200)
        _write_blob(nb_lib_v2, 1000, now - 250)
        _write_fp_json(nb_lib_v2.parents[1] / "fingerprint", "lib-nuvio_core", path=999, target=888)
        _write_blob(nb_run_a, 1000, now - 250)
        _write_fp_json(
            nb_run_a.parents[1] / "fingerprint",
            "run-build-script-build-script-build",
            features="",
            profile=0,
            target=0,
            path=0,
            deps=[[111, "build_script_build", False, 777]],
        )
        _write_blob(nb_run_b, 1000, now - 15)
        _write_fp_json(
            nb_run_b.parents[1] / "fingerprint",
            "run-build-script-build-script-build",
            features="",
            profile=0,
            target=0,
            path=0,
            deps=[[111, "build_script_build", False, 888]],
        )
        _write_blob(nb_hexname, 1000, now - 150)
        _write_fp_json(nb_hexname.parents[1] / "fingerprint", "lib-mycrate")
        _write_blob(nb_badjson, 500, now - 100)
        bad_fp_dir = nb_badjson.parents[1] / "fingerprint"
        bad_fp_dir.mkdir(parents=True, exist_ok=True)
        (bad_fp_dir / "lib-badfp.json").write_text("[]", encoding="utf-8")
        _write_blob(nb_unhash, 500, now - 100)
        _write_fp_json(nb_unhash.parents[1] / "fingerprint", "lib-unhashfp", compile_kind={"a": 1})
        _write_blob(fb_old, 2000, now - 300)
        _write_blob(fb_new, 1000, now - 10)
        _write_blob(dep_old_r, 1500, now - 300)
        _write_blob(dep_old_d, 500, now - 300)
        _write_fp_json(prof / ".fingerprint" / "foo-11111111", "lib-foo", features='["a"]')
        _write_blob(dep_new_r, 1000, now - 10)
        _write_fp_json(prof / ".fingerprint" / "foo-22222222", "lib-foo", features='["a"]')
        _write_blob(dep_feat_r, 1000, now - 200)
        _write_fp_json(prof / ".fingerprint" / "foo-33333333", "lib-foo", features='["b"]')
        _write_blob(dep_libload_a, 500, now - 200)
        _write_fp_json(prof / ".fingerprint" / "libloading-1111aaaa", "lib-libloading", features='["a"]')
        _write_blob(dep_libload_b, 500, now - 10)
        _write_fp_json(prof / ".fingerprint" / "libloading-2222bbbb", "lib-libloading", features='["b"]')

        # Stale = inc_old(2000) + nb_lib_old(2000) + fb_old(2000) + dep_old(2000) = 8000 B; kept ~= 12000 B.
        cap_gb = 13500 / GIB_BYTES
        dry = prune_target(tdir, max_gb=cap_gb, dry_run=True)
        expect(dry["freed_bytes"] >= 8000 and inc_old.exists(), "dry-run estimates stale eviction without deleting")

        res = prune_target(tdir, max_gb=cap_gb)
        expect(res["final_bytes"] <= int(cap_gb * GIB_BYTES), "stale eviction brings target under cap")
        expect(not inc_old.exists() and inc_new.exists(), "incremental keeps newest hash only")
        expect(not nb_lib_old.exists() and nb_lib_new.exists(), "nested build keeps newest hash for same unit")
        expect(nb_lib_v2.exists(), "nested build preserves distinct crate version differing by path/target")
        expect(nb_run_a.exists() and nb_run_b.exists(), "distinct run-build-script units preserved")
        expect(nb_hexname.exists(), "nested crate ending in -hex not misclassified as flat")
        expect(nb_badjson.exists() and nb_unhash.exists(), "non-dict and unhashable fingerprint JSON handled cleanly")
        expect(not fb_old.exists() and fb_new.exists(), "flat build keeps newest hash for same unit")
        expect(
            not dep_old_r.exists() and not dep_old_d.exists() and dep_new_r.exists() and dep_feat_r.exists(),
            "deps groups libfoo.rlib with foo.d and preserves distinct feature set",
        )
        expect(dep_libload_a.exists() and dep_libload_b.exists(), "deps preserves lib*-prefixed crate fingerprints")

        # 6. Locked profile skipped safely without deleting live files.
        locked_target = base / "locked" / "target"
        locked_prof = locked_target / "debug"
        locked_file = locked_prof / "incremental" / "live-1111aaaa" / "x.bin"
        _write_blob(locked_file, 1000, now - 10)
        lock_file = locked_prof / ".cargo-lock"
        lock_file.write_bytes(b"0")
        lfd = os.open(lock_file, os.O_RDWR)
        try:
            if os.name == "nt":
                import msvcrt

                os.lseek(lfd, 0, os.SEEK_SET)
                msvcrt.locking(lfd, msvcrt.LK_NBLCK, 1)
            else:
                import fcntl

                fcntl.flock(lfd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            res_lock = prune_target(locked_target, max_gb=0)
            expect(
                res_lock["skipped_profiles"] == 1 and locked_file.exists(),
                "actively locked profile skipped without touching files",
            )
        finally:
            if os.name == "nt":
                import msvcrt

                os.lseek(lfd, 0, os.SEEK_SET)
                msvcrt.locking(lfd, msvcrt.LK_UNLCK, 1)
            else:
                import fcntl

                fcntl.flock(lfd, fcntl.LOCK_UN)
            os.close(lfd)

        # 7. Target-triple profile discovery: target/<triple>/release/incremental.
        triple_old = tdir / "x86_64-apple-darwin" / "release" / "incremental" / "demo-11111111" / "x.bin"
        triple_new = tdir / "x86_64-apple-darwin" / "release" / "incremental" / "demo-22222222" / "x.bin"
        _write_blob(triple_old, 2000, now - 400)
        _write_blob(triple_new, 500, now - 5)
        expect(
            (tdir / "x86_64-apple-darwin" / "release") in _discover_profile_dirs(tdir),
            "discovers target/<triple>/<profile>/",
        )
        res_triple = prune_target(tdir, max_gb=13500 / GIB_BYTES)
        expect(not triple_old.exists() and triple_new.exists(), "evicts stale triple/profile incremental")
        expect(res_triple["deleted_items"] >= 1, "deleted_items increments on removed dirs")

        # 8. Phase 4 hard-cap fallback removes incremental before build and reaches cap.
        res_hard = prune_target(tdir, max_gb=4500 / GIB_BYTES)
        expect(not inc_new.exists() and not triple_new.exists(), "hard-cap fallback removes all incremental dirs")
        expect(not nb_lib_new.exists() and not fb_new.exists(), "hard-cap fallback removes build dirs down to cap")
        expect(dep_new_r.exists() and dep_feat_r.exists(), "hard-cap fallback preserves deps newest hashes")
        expect(res_hard["final_bytes"] <= 4500, "hard-cap fallback reaches target cap")

        # 9. Lazy env parsing rejects bad values without crashing --self-test.
        bad_env = False
        try:
            _parse_max_gb("5G", "NUVIO_TARGET_MAX_GB")
        except ValueError:
            bad_env = True
        expect(bad_env, "invalid NUVIO_TARGET_MAX_GB rejected cleanly")

    print(f"SELF-TEST OK: {passed} assertions passed.")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description="Prune Cargo target/ cache to a size cap.")
    parser.add_argument(
        "--max-gb",
        type=str,
        default=None,
        help="Maximum target/ size in GiB (default: $NUVIO_TARGET_MAX_GB or 5).",
    )
    parser.add_argument(
        "--target-dir",
        type=Path,
        default=REPO_ROOT / "target",
        help="Path to Cargo target/ directory (default: <repo>/target).",
    )
    parser.add_argument("--dry-run", action="store_true", help="Report what would be freed without deleting.")
    parser.add_argument("--quiet", action="store_true", help="Suppress output when already under cap.")
    parser.add_argument("--self-test", action="store_true", help="Run isolated self-tests and exit.")
    args = parser.parse_args()

    if args.self_test:
        return run_self_test()

    try:
        if args.max_gb is not None:
            max_gb = _parse_max_gb(args.max_gb, "--max-gb")
        else:
            raw_env = os.environ.get("NUVIO_TARGET_MAX_GB")
            max_gb = _parse_max_gb(raw_env, "NUVIO_TARGET_MAX_GB") if raw_env is not None else 5.0
    except ValueError as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 2

    if not _exists_lstat(args.target_dir):
        if not args.quiet:
            print(f"target/ does not exist ({args.target_dir}); nothing to prune.")
        return 0

    try:
        stats = prune_target(args.target_dir, max_gb, dry_run=args.dry_run)
    except ValueError as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 2

    init_gb = stats["initial_bytes"] / GIB_BYTES
    freed_gb = stats["freed_bytes"] / GIB_BYTES
    final_gb = stats["final_bytes"] / GIB_BYTES
    if stats["freed_bytes"] == 0 and stats["deleted_items"] == 0 and not stats["skipped_profiles"]:
        if not args.quiet:
            print(f"OK: {args.target_dir} is {init_gb:.2f} GiB (<= {max_gb:.2f} GiB cap).")
        return 0

    verb = "Would free" if args.dry_run else "Freed"
    notes: list[str] = []
    if stats["skipped_errors"]:
        notes.append(f"skipped {stats['skipped_errors']}")
    if stats["skipped_profiles"]:
        notes.append(f"{stats['skipped_profiles']} locked profile(s) skipped")
    extra = f", {', '.join(notes)}" if notes else ""
    print(
        f"prune-target: {verb} {freed_gb:.2f} GiB ({stats['deleted_items']} item(s){extra}); "
        f"{init_gb:.2f} GiB -> {final_gb:.2f} GiB (cap {max_gb:.2f} GiB)."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
