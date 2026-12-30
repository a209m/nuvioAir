#!/usr/bin/env python3
"""Merge NuvioDesktop Android XML string resources into canonical locale XMLs.

- Drops drifted legacy Android aliases `values-iw` (missing 80 strings vs `he`) and `values-in` (dup of `id`).
- Merges multi-file directories (e.g. `values/` 10 XMLs, `values-ta/` 32 XMLs) into one canonical XML per locale.
- Preserves `<string>`, `<plurals>`, and `<string-array>` elements verbatim and fails on duplicate keys within a locale.
"""

from __future__ import annotations

import argparse
import pathlib
import sys
import xml.etree.ElementTree as ET

SKIP_DIRS = {"values-iw", "values-in"}


def dir_to_locale_tag(dirname: str) -> str:
    if dirname == "values":
        return "en"
    suffix = dirname[len("values-") :]
    if suffix.startswith("b+"):
        return suffix[2:].replace("+", "-")
    if "-r" in suffix:
        lang, region = suffix.split("-r", 1)
        return f"{lang}-{region}"
    return suffix


def merge_locale_dir(src_dir: pathlib.Path, out_file: pathlib.Path) -> tuple[int, int, int]:
    strings: dict[str, ET.Element] = {}
    plurals: dict[str, ET.Element] = {}
    arrays: dict[str, ET.Element] = {}

    for xml_path in sorted(src_dir.glob("*.xml")):
        tree = ET.parse(xml_path)
        root = tree.getroot()
        for child in root:
            name = child.attrib.get("name")
            if not name:
                continue
            if child.tag == "string":
                if name in strings:
                    raise ValueError(f"Duplicate <string> key {name!r} in {xml_path}")
                strings[name] = child
            elif child.tag == "plurals":
                if name in plurals:
                    raise ValueError(f"Duplicate <plurals> key {name!r} in {xml_path}")
                plurals[name] = child
            elif child.tag == "string-array":
                if name in arrays:
                    raise ValueError(f"Duplicate <string-array> key {name!r} in {xml_path}")
                arrays[name] = child

    merged = ET.Element("resources")
    for k in sorted(strings):
        merged.append(strings[k])
    for k in sorted(plurals):
        merged.append(plurals[k])
    for k in sorted(arrays):
        merged.append(arrays[k])

    ET.indent(merged, space="  ")
    out_file.parent.mkdir(parents=True, exist_ok=True)
    xml_bytes = ET.tostring(merged, encoding="utf-8", xml_declaration=True)
    out_file.write_bytes(xml_bytes + b"\n")
    return len(strings), len(plurals), len(arrays)


def main() -> int:
    ap = argparse.ArgumentParser(description="Extract canonical locale XMLs from NuvioDesktop reference.")
    ap.add_argument("--ref-resources", type=pathlib.Path, required=True)
    ap.add_argument("--out-dir", type=pathlib.Path, default=pathlib.Path("assets/locales"))
    args = ap.parse_args()

    if not args.ref_resources.is_dir():
        print(f"ERROR: reference resources dir not found: {args.ref_resources}", file=sys.stderr)
        return 2

    value_dirs = sorted(
        d for d in args.ref_resources.iterdir()
        if d.is_dir() and (d.name == "values" or d.name.startswith("values-"))
    )
    canonical_dirs = [d for d in value_dirs if d.name not in SKIP_DIRS]
    expected_count = len(canonical_dirs)
    if expected_count == 0:
        print(f"ERROR: no canonical locale directories found in {args.ref_resources}", file=sys.stderr)
        return 1

    count = 0
    for d in canonical_dirs:
        tag = dir_to_locale_tag(d.name)
        s_n, p_n, a_n = merge_locale_dir(d, args.out_dir / f"{tag}.xml")
        count += 1
        if tag in ("en", "ar", "he", "ur", "ta", "zh-Hant", "pt-BR"):
            print(f"  {tag:8s}: {s_n:4d} strings, {p_n:2d} plurals, {a_n:2d} arrays")

    print(f"EXTRACTED_LOCALES={count} (skipped={sorted(SKIP_DIRS)})")
    if count != expected_count:
        print(f"ERROR: expected {expected_count} canonical locales, got {count}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
