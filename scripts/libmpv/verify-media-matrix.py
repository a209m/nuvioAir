#!/usr/bin/env python3
"""Synthetic media fixture generator and headless libmpv verification matrix.

Python 3 stdlib only. Supports:
  --generate-only              Generate compact (<2 MB total) 1-2s test fixtures.
  --fixtures-dir <path>        Fixture directory (default: fixtures/generated).
  --libmpv <path>              Load libmpv via ctypes and run full verification.
  --report <path>              JSON report path (default: <fixtures-dir>/media-matrix-report.json).
  --self-test                  Run offline option/readback helper checks (no ffmpeg/libmpv required).
"""

from __future__ import annotations

import argparse
import base64
import ctypes
import ctypes.util
import json
import locale
import math
import os
import pathlib
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import time
import xml.etree.ElementTree as ET
from typing import Any

# Known deterministic 16-byte ClearKey test vectors (synthetic test data only).
SINGLE_KID = "00112233445566778899aabbccddeeff"
SINGLE_KEY = "ffeeddccbbaa99887766554433221100"
MULTI_KID_2 = "102132435465768798a9bacbdcedfe0f"
MULTI_KEY_2 = "0fedcba9876543210123456789abcdef"

# Unified c1 §2.3 libmpv options (incl. fixed stream-lavf-o 408 typo).
UNIFIED_MPV_OPTIONS = {
    "config": "no",
    "osc": "no",
    "osd-level": "0",
    "input-default-bindings": "no",
    "input-vo-keyboard": "no",
    "input-cursor": "no",
    "cursor-autohide": "no",
    "keep-open": "yes",
    "idle": "yes",
    "stop-playback-on-init-failure": "no",
    "force-seekable": "yes",
    "dither-depth": "auto",
    "tone-mapping": "bt.2390",
    "target-colorspace-hint": "yes",
    "target-colorspace-hint-mode": "source",
    "target-colorspace-hint-strict": "no",
    "hdr-compute-peak": "no",
    "hwdec-codecs": "all",
    "gpu-hwdec-interop": "auto",
    # Matches Balanced default in crates/nuvio-core/src/ram.rs.
    "demuxer-max-bytes": "48MiB",
    "demuxer-max-back-bytes": "16MiB",
    "demuxer-seekable-cache": "yes",
    "audio-channels": "auto",
    "volume-max": "200",
    "stream-lavf-o": (
        "reconnect=1,reconnect_on_network_error=1,"
        "reconnect_on_http_error=408,429,500,502,503,504,reconnect_delay_max=15"
    ),
}

# Explicit opt-in matching NetworkBufferMode::Large in crates/nuvio-core/src/ram.rs.
LARGE_DEMUXER_OPTIONS = {
    "demuxer-max-bytes": "150MiB",
    "demuxer-max-back-bytes": "50MiB",
}

# Options scoped strictly to Windows in crates/nuvio-mpv/src/player.rs.
WINDOWS_ONLY_OPTION_KEYS = frozenset({
    "fbo-format",
    "swapchain-depth",
    "hwdec-extra-frames",
    "vd-lavc-threads",
})

# Options introduced in mpv 0.40+; skipped only when verifying older distro libmpv (< 0.40).
MPV_0_40_OPTIONAL_KEYS = frozenset({
    "target-colorspace-hint-mode",
    "target-colorspace-hint-strict",
})

# Lua built-in script options absent when custom libmpv is built with -Dlua=disabled.
LUA_SCRIPT_OPTIONAL_KEYS = frozenset({
    "osc",
    "ytdl",
})

CONTAINER_MP4_BOXES = frozenset({
    b"moov", b"trak", b"mdia", b"minf", b"stbl", b"moof", b"traf",
})


def parse_version_tuple(raw: str | None) -> tuple[int, int, int] | None:
    """Extract (major, minor, patch) from mpv/ffmpeg version strings."""
    if not raw:
        return None
    m = re.search(r"(\d+)\.(\d+)(?:\.(\d+))?", raw)
    if not m:
        return None
    return (int(m.group(1)), int(m.group(2)), int(m.group(3) or 0))


def supports_ffmpeg_multi_key_cenc(ffmpeg_version: str | None) -> bool:
    """Return True if FFmpeg version supports multi-key `decryption_keys` (added in 8.1)."""
    ver = parse_version_tuple(ffmpeg_version)
    return ver is None or ver >= (8, 1, 0)


def filter_legacy_mpv_option_errors(
    errors: list[str],
    mpv_version: str | None,
) -> tuple[list[str], list[str]]:
    """Separate optional Lua-script and mpv 0.40+ HDR-hint misses from fatal option errors."""
    if not errors:
        return [], []
    ver = parse_version_tuple(mpv_version)
    allow_legacy_hdr = ver is not None and ver < (0, 40, 0)
    fatal: list[str] = []
    skipped: list[str] = []
    for err in errors:
        is_lua_opt = any(
            err.startswith(f"option {key}=") and err.endswith(": option not found")
            for key in LUA_SCRIPT_OPTIONAL_KEYS
        )
        is_legacy_opt = allow_legacy_hdr and any(
            err.startswith(f"option {key}=") and err.endswith(": option not found")
            for key in MPV_0_40_OPTIONAL_KEYS
        )
        if is_lua_opt or is_legacy_opt:
            skipped.append(err)
        else:
            fatal.append(err)
    return fatal, skipped


def reorder_saiz_before_saio(data: bytes) -> bytes:
    """Swap adjacent saio+saiz boxes inside ISO BMFF containers for FFmpeg 6.1 compatibility.

    FFmpeg 8.x movenc writes [saio][saiz] in traf; FFmpeg 6.1 mov.c rejects saio seen before saiz.
    Swapping the adjacent pair preserves parent box sizes and every absolute offset outside the pair.
    """
    out = bytearray()
    offset = 0
    total = len(data)
    boxes: list[tuple[bytes, bytes]] = []
    while offset + 8 <= total:
        size, box_type = struct.unpack_from(">I4s", data, offset)
        header = 8
        if size == 1 and offset + 16 <= total:
            size = struct.unpack_from(">Q", data, offset + 8)[0]
            header = 16
        elif size == 0:
            size = total - offset
        if size < header or offset + size > total:
            return data
        raw = data[offset : offset + size]
        if box_type in CONTAINER_MP4_BOXES:
            raw = raw[:header] + reorder_saiz_before_saio(raw[header:])
        boxes.append((box_type, raw))
        offset += size
    if offset != total:
        return data

    i = 0
    while i < len(boxes):
        if i + 1 < len(boxes) and boxes[i][0] == b"saio" and boxes[i + 1][0] == b"saiz":
            out.extend(boxes[i + 1][1])
            out.extend(boxes[i][1])
            i += 2
        else:
            out.extend(boxes[i][1])
            i += 1
    return bytes(out)


def mp4_nonempty_senc_track_ids(data: bytes) -> set[int]:
    """Return distinct `tfhd.track_id` values for `moof/traf` boxes holding a non-empty `senc`."""
    track_ids: set[int] = set()
    offset = 0
    total = len(data)
    while offset + 8 <= total:
        size, box_type = struct.unpack_from(">I4s", data, offset)
        header = 8
        if size == 1 and offset + 16 <= total:
            size = struct.unpack_from(">Q", data, offset + 8)[0]
            header = 16
        elif size == 0:
            size = total - offset
        if size < header or offset + size > total:
            return track_ids
        payload = data[offset + header : offset + size]
        if box_type == b"traf":
            if mp4_has_nonempty_senc(payload):
                t_off = 0
                t_total = len(payload)
                while t_off + 8 <= t_total:
                    t_size, t_type = struct.unpack_from(">I4s", payload, t_off)
                    t_hdr = 8
                    if t_size == 1 and t_off + 16 <= t_total:
                        t_size = struct.unpack_from(">Q", payload, t_off + 8)[0]
                        t_hdr = 16
                    elif t_size == 0:
                        t_size = t_total - t_off
                    if t_size < t_hdr or t_off + t_size > t_total:
                        break
                    if t_type == b"tfhd" and t_size - t_hdr >= 8:
                        track_ids.add(struct.unpack_from(">I", payload, t_off + t_hdr + 4)[0])
                        break
                    t_off += t_size
        elif box_type == b"moof":
            track_ids.update(mp4_nonempty_senc_track_ids(payload))
        offset += size
    return track_ids


def mp4_has_nonempty_senc(data: bytes) -> bool:
    """Return True if any MP4 `senc` box (inside `moov/stbl` or `moof/traf`) has sample_count > 0."""
    offset = 0
    total = len(data)
    while offset + 8 <= total:
        size, box_type = struct.unpack_from(">I4s", data, offset)
        header = 8
        if size == 1 and offset + 16 <= total:
            size = struct.unpack_from(">Q", data, offset + 8)[0]
            header = 16
        elif size == 0:
            size = total - offset
        if size < header or offset + size > total:
            return False
        payload = data[offset + header : offset + size]
        if box_type == b"senc":
            if len(payload) >= 8 and struct.unpack_from(">I", payload, 4)[0] > 0:
                return True
        elif box_type in CONTAINER_MP4_BOXES and mp4_has_nonempty_senc(payload):
            return True
        offset += size
    return False


def parse_byte_size(value: int | str | None) -> int | None:
    """Normalize mpv byte-size option/property readbacks (int bytes or unit strings)."""
    if value is None or isinstance(value, bool):
        return None
    if isinstance(value, int):
        return value if value >= 0 else None
    text = value.strip()
    if not text:
        return None
    lower = text.lower()
    units = (
        ("gib", 1024 ** 3),
        ("mib", 1024 ** 2),
        ("kib", 1024),
        ("gb", 1000 ** 3),
        ("mb", 1000 ** 2),
        ("kb", 1000),
        ("b", 1),
    )
    for suffix, mult in units:
        if lower.endswith(suffix):
            num = text[: -len(suffix)].strip()
            return int(num) * mult if num.isascii() and num.isdigit() else None
    return int(text) if text.isascii() and text.isdigit() else None


def build_screenshot_check_options(out_dir: pathlib.Path, fmt: str = "png") -> dict[str, str]:
    """Return headless vo=image options exercising libavcodec image encoders for screenshots."""
    return {
        "vo": "image",
        "vo-image-outdir": str(out_dir),
        "vo-image-format": fmt,
        "ao": "null",
        "keep-open": "no",
        "frames": "1",
    }


def build_mpv_options(buffer_mode: str = "balanced") -> dict[str, str]:
    """Return cross-platform unified mpv options for balanced (default) or large opt-in."""
    opts = dict(UNIFIED_MPV_OPTIONS)
    if buffer_mode == "large":
        opts.update(LARGE_DEMUXER_OPTIONS)
    elif buffer_mode != "balanced":
        raise ValueError(f"Unsupported buffer_mode={buffer_mode!r} (expected balanced|large)")
    return opts

# libmpv C ABI constants
MPV_FORMAT_STRING = 1
MPV_FORMAT_FLAG = 3
MPV_FORMAT_INT64 = 4
MPV_FORMAT_DOUBLE = 5

MPV_EVENT_NONE = 0
MPV_EVENT_LOG_MESSAGE = 2
MPV_EVENT_END_FILE = 7
MPV_EVENT_FILE_LOADED = 8
MPV_EVENT_PLAYBACK_RESTART = 21

MPV_END_FILE_REASON_EOF = 0
MPV_END_FILE_REASON_STOP = 2
MPV_END_FILE_REASON_QUIT = 3
MPV_END_FILE_REASON_ERROR = 4


class MpvEventEndFile(ctypes.Structure):
    _fields_ = [
        ("reason", ctypes.c_int),
        ("error", ctypes.c_int),
        ("playlist_entry_id", ctypes.c_int64),
        ("playlist_insert_id", ctypes.c_int64),
        ("playlist_insert_num_entries", ctypes.c_int),
    ]


class MpvEventLogMessage(ctypes.Structure):
    _fields_ = [
        ("prefix", ctypes.c_char_p),
        ("level", ctypes.c_char_p),
        ("text", ctypes.c_char_p),
        ("log_level", ctypes.c_int),
    ]


class MpvEvent(ctypes.Structure):
    _fields_ = [
        ("event_id", ctypes.c_int),
        ("error", ctypes.c_int),
        ("reply_userdata", ctypes.c_uint64),
        ("data", ctypes.c_void_p),
    ]


def run_ffmpeg(ffmpeg_bin: str, args: list[str]) -> subprocess.CompletedProcess[str]:
    cmd = [ffmpeg_bin, "-y", "-hide_banner", "-loglevel", "error", *args]
    proc = subprocess.run(cmd, capture_output=True, text=True, check=False)
    if proc.returncode != 0:
        raise RuntimeError(f"ffmpeg failed ({proc.returncode}): {' '.join(cmd)}\n{proc.stderr.strip()}")
    return proc


def list_ffmpeg_encoders(ffmpeg_bin: str) -> set[str]:
    proc = subprocess.run(
        [ffmpeg_bin, "-hide_banner", "-encoders"],
        capture_output=True,
        text=True,
        check=True,
    )
    encoders: set[str] = set()
    for line in proc.stdout.splitlines():
        parts = line.split()
        if len(parts) >= 2 and len(parts[0]) == 6 and parts[0][0] in ("V", "A", "S"):
            encoders.add(parts[1])
    return encoders


def hex_to_uuid(hex32: str) -> str:
    h = hex32.lower()
    return f"{h[0:8]}-{h[8:12]}-{h[12:16]}-{h[16:20]}-{h[20:32]}"


def find_mp4_box_range(data: bytes, target: bytes) -> tuple[int, int] | None:
    """Return inclusive (start, end) byte range of the first top-level MP4 box."""
    offset = 0
    total = len(data)
    while offset + 8 <= total:
        size, box_type = struct.unpack_from(">I4s", data, offset)
        header = 8
        if size == 1 and offset + 16 <= total:
            size = struct.unpack_from(">Q", data, offset + 8)[0]
            header = 16
        elif size == 0:
            size = total - offset
        if size < header or offset + size > total:
            break
        if box_type == target:
            return (offset, offset + size - 1)
        offset += size
    return None


def find_init_range(data: bytes) -> tuple[int, int]:
    """Init segment covers from byte 0 through end of moov box."""
    moov = find_mp4_box_range(data, b"moov")
    if moov is None:
        return (0, min(len(data) - 1, 1024))
    return (0, moov[1])


def build_clearkey_pssh_b64(kid_hex: str) -> str:
    """Build exact 52-byte ISO/IEC 23001-7 ClearKey v1 PSSH box with the given 16-byte KID."""
    system_id = bytes.fromhex("1077efecc0b24d02ace33c1e52e2fb4b")
    kid_bytes = bytes.fromhex(kid_hex)
    if len(kid_bytes) != 16:
        raise ValueError(f"Expected 16-byte KID hex, got {len(kid_bytes)} bytes")
    body = (
        b"pssh"
        + struct.pack(">I", 0x01000000)
        + system_id
        + struct.pack(">I", 1)
        + kid_bytes
        + struct.pack(">I", 0)
    )
    box = struct.pack(">I", 4 + len(body)) + body
    if len(box) != 52:
        raise RuntimeError(f"Unexpected PSSH box length {len(box)} (expected 52)")
    return base64.b64encode(box).decode("ascii")


CLEARKEY_DECRYPT_ERROR_TOKENS = (
    "decrypt",
    "cenc",
    "decryption_key",
    "non-existing pps",
    "non-existing sps",
    "no frame!",
    "error while decoding",
    "invalid nal",
    "nal unit",
    "corrupt",
    "truncated",
)


def write_clearkey_mpd(path: pathlib.Path, mp4_name: str, mp4_bytes: bytes, kid_hex: str) -> None:
    is_fragmented = find_mp4_box_range(mp4_bytes, b"moof") is not None
    kid_uuid = hex_to_uuid(kid_hex)
    pssh_b64 = build_clearkey_pssh_b64(kid_hex)
    if is_fragmented:
        init_start, init_end = find_init_range(mp4_bytes)
        sidx = find_mp4_box_range(mp4_bytes, b"sidx")
        seg_base_attrs = f' indexRange="{sidx[0]}-{sidx[1]}"' if sidx is not None else ""
        segment_base_xml = (
            f"\n        <SegmentBase{seg_base_attrs}>"
            f'\n          <Initialization range="{init_start}-{init_end}"/>'
            f"\n        </SegmentBase>"
        )
    else:
        segment_base_xml = ""

    xml_text = f"""<?xml version="1.0" encoding="UTF-8"?>
<MPD xmlns="urn:mpeg:dash:schema:mpd:2011"
     xmlns:cenc="urn:mpeg:cenc:2013"
     type="static"
     mediaPresentationDuration="PT1.5S"
     minBufferTime="PT0.5S"
     profiles="urn:mpeg:dash:profile:isoff-on-demand:2011">
  <Period id="1" duration="PT1.5S">
    <AdaptationSet id="1" mimeType="video/mp4" codecs="avc1.42c00d" segmentAlignment="true" subsegmentAlignment="true">
      <ContentProtection schemeIdUri="urn:mpeg:dash:mp4protection:2011" value="cenc" cenc:default_KID="{kid_uuid}"/>
      <ContentProtection schemeIdUri="urn:uuid:1077efec-c0b2-4d02-ace3-3c1e52e2fb4b" value="ClearKey">
        <cenc:pssh>{pssh_b64}</cenc:pssh>
      </ContentProtection>
      <Representation id="v1" bandwidth="150000" width="320" height="180" frameRate="24">
        <BaseURL>{mp4_name}</BaseURL>{segment_base_xml}
      </Representation>
    </AdaptationSet>
  </Period>
</MPD>
"""
    # Validate well-formed XML locally via stdlib ElementTree
    ET.fromstring(xml_text)
    path.write_text(xml_text, encoding="utf-8")


def write_subtitles(fixtures_dir: pathlib.Path) -> tuple[pathlib.Path, pathlib.Path]:
    ass_path = fixtures_dir / "styled_multilingual.ass"
    ass_content = """[Script Info]
Title: NuvioAir Multilingual RTL/Indic/CJK/Karaoke Probe
ScriptType: v4.00+
PlayResX: 320
PlayResY: 180
ScaledBorderAndShadow: yes

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Default,Arial,18,&H00FFFFFF,&H0000FFFF,&H00000000,&H80000000,-1,0,0,0,100,100,0,0,1,2,1,2,10,10,12,1
Style: Karaoke,Arial,18,&H00FFFFFF,&H0020A0FF,&H00101010,&H80000000,1,0,0,0,100,100,0,0,1,2,1,8,10,10,10,1

[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: 0,0:00:00.00,0:00:00.60,Karaoke,,0,0,0,,{\\k20}Nu{\\k20}vio{\\k20}Air {\\i1}Karaoke{\\i0}
Dialogue: 0,0:00:00.60,0:00:01.00,Default,,0,0,0,,\\Nمرحبا بالعالم (Arabic RTL)
Dialogue: 0,0:00:01.00,0:00:01.35,Default,,0,0,0,,שלום עולם (Hebrew RTL)
Dialogue: 0,0:00:01.35,0:00:01.70,Default,,0,0,0,,வணக்கம் உலகம் (Tamil)
Dialogue: 0,0:00:01.70,0:00:02.00,Default,,0,0,0,,こんにちは世界 (Japanese)
"""
    ass_path.write_text(ass_content, encoding="utf-8-sig")

    srt_path = fixtures_dir / "sample.srt"
    srt_content = """1
00:00:00,000 --> 00:00:00,900
NuvioAir subtitle probe

2
00:00:00,950 --> 00:00:01,900
مرحبا · שלום · வணக்கம் · こんにちは
"""
    srt_path.write_text(srt_content, encoding="utf-8")
    return ass_path, srt_path


def clear_key_lavf_options(pairs: list[tuple[str, str]], sep: str = "=", pair_sep: str = ":") -> str:
    """Build demuxer-lavf-o value using mpv %len% quoting.

    FFmpeg 8.x AV_OPT_TYPE_DICT (`av_dict_parse_string`) parses `decryption_keys`
    with `=` between KID/KEY and `:` between pairs (`kid1=key1:kid2=key2`).
    """
    keys_str = pair_sep.join(f"{kid.lower()}{sep}{key.lower()}" for kid, key in pairs)
    # Note: mpv strips %len% on top-level demuxer-lavf-o entries; inside seg_format_options
    # FFmpeg's dash demuxer uses av_dict_parse_string("=", ":"), where `:` inside values
    # must be backslash-escaped.
    escaped_keys = keys_str.replace("\\", "\\\\").replace(":", "\\:")
    if len(pairs) == 1:
        k = pairs[0][1].lower()
        seg_opts = f"decryption_keys={escaped_keys}:decryption_key={k}"
    else:
        seg_opts = f"decryption_keys={escaped_keys}"
    parts = [
        f"cenc_decryption_keys=%{len(keys_str)}%{keys_str}",
        f"decryption_keys=%{len(keys_str)}%{keys_str}",
        f"seg_format_options=%{len(seg_opts)}%{seg_opts}",
    ]
    if len(pairs) == 1:
        k = pairs[0][1].lower()
        parts.append(f"cenc_decryption_key={k}")
        parts.append(f"decryption_key={k}")
    return ",".join(parts)


def generate_fixtures(fixtures_dir: pathlib.Path, ffmpeg_bin: str) -> dict[str, Any]:
    fixtures_dir.mkdir(parents=True, exist_ok=True)
    encoders = list_ffmpeg_encoders(ffmpeg_bin)
    results: dict[str, Any] = {"fixtures": {}, "notes": [], "total_bytes": 0}

    def record(name: str, path: pathlib.Path, status: str = "ok", note: str | None = None) -> None:
        size = path.stat().st_size if path.is_file() else 0
        results["total_bytes"] += size
        entry: dict[str, Any] = {"file": path.name, "status": status, "bytes": size}
        if note:
            entry["note"] = note
        results["fixtures"][name] = entry

    # 1. h264_aac.mp4 (H.264 8-bit + AAC)
    h264_mp4 = fixtures_dir / "h264_aac.mp4"
    run_ffmpeg(ffmpeg_bin, [
        "-f", "lavfi", "-i", "testsrc=duration=2:size=320x180:rate=24",
        "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=2",
        "-c:v", "libx264", "-preset", "veryfast", "-crf", "28", "-pix_fmt", "yuv420p",
        "-c:a", "aac", "-b:a", "64k", "-ac", "2",
        "-movflags", "+faststart",
        str(h264_mp4),
    ])
    record("h264_aac", h264_mp4)

    # 2. hevc_10bit_hdr10.mkv (HEVC 10-bit PQ bt2020/bt2020nc + E-AC-3/AC-3)
    hdr10_mkv = fixtures_dir / "hevc_10bit_hdr10.mkv"
    ac_codec = "eac3" if "eac3" in encoders else "ac3"
    run_ffmpeg(ffmpeg_bin, [
        "-f", "lavfi", "-i", (
            "testsrc2=duration=1.5:size=320x180:rate=24,"
            "setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc"
        ),
        "-f", "lavfi", "-i", "sine=frequency=520:sample_rate=48000:duration=1.5",
        "-c:v", "libx265", "-preset", "ultrafast", "-crf", "28", "-pix_fmt", "yuv420p10le",
        "-color_primaries", "bt2020", "-color_trc", "smpte2084", "-colorspace", "bt2020nc",
        "-x265-params", "log-level=error:hdr10=1:repeat-headers=1:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc",
        "-c:a", ac_codec, "-b:a", "96k", "-ac", "2",
        str(hdr10_mkv),
    ])
    record("hevc_10bit_hdr10", hdr10_mkv, note=f"audio={ac_codec}, color=bt2020/smpte2084/bt2020nc")

    # 3. hevc_10bit_hlg.mkv (HEVC 10-bit HLG arib-std-b67 + Opus)
    hlg_mkv = fixtures_dir / "hevc_10bit_hlg.mkv"
    opus_codec = "libopus" if "libopus" in encoders else "opus"
    run_ffmpeg(ffmpeg_bin, [
        "-f", "lavfi", "-i", (
            "testsrc2=duration=1.5:size=320x180:rate=24,"
            "setparams=color_primaries=bt2020:color_trc=arib-std-b67:colorspace=bt2020nc"
        ),
        "-f", "lavfi", "-i", "sine=frequency=660:sample_rate=48000:duration=1.5",
        "-c:v", "libx265", "-preset", "ultrafast", "-crf", "28", "-pix_fmt", "yuv420p10le",
        "-color_primaries", "bt2020", "-color_trc", "arib-std-b67", "-colorspace", "bt2020nc",
        "-x265-params", "log-level=error:repeat-headers=1:colorprim=bt2020:transfer=arib-std-b67:colormatrix=bt2020nc",
        "-c:a", opus_codec, "-b:a", "48k", "-ac", "2",
        str(hlg_mkv),
    ])
    record("hevc_10bit_hlg", hlg_mkv, note=f"audio={opus_codec}, color=bt2020/arib-std-b67/bt2020nc")

    # 4. av1_8bit.mkv (libsvtav1 preferred, else libaom-av1, else graceful skip)
    av1_mkv = fixtures_dir / "av1_8bit.mkv"
    if "libsvtav1" in encoders:
        run_ffmpeg(ffmpeg_bin, [
            "-f", "lavfi", "-i", "testsrc=duration=1.5:size=320x180:rate=24",
            "-f", "lavfi", "-i", "sine=frequency=330:sample_rate=48000:duration=1.5",
            "-c:v", "libsvtav1", "-preset", "10", "-crf", "35", "-pix_fmt", "yuv420p",
            "-c:a", opus_codec, "-b:a", "48k", "-ac", "2",
            str(av1_mkv),
        ])
        record("av1_8bit", av1_mkv, note="encoder=libsvtav1")
    elif "libaom-av1" in encoders:
        run_ffmpeg(ffmpeg_bin, [
            "-f", "lavfi", "-i", "testsrc=duration=1.5:size=320x180:rate=24",
            "-f", "lavfi", "-i", "sine=frequency=330:sample_rate=48000:duration=1.5",
            "-c:v", "libaom-av1", "-cpu-used", "8", "-crf", "35", "-pix_fmt", "yuv420p",
            "-c:a", opus_codec, "-b:a", "48k", "-ac", "2",
            str(av1_mkv),
        ])
        record("av1_8bit", av1_mkv, note="encoder=libaom-av1")
    else:
        results["fixtures"]["av1_8bit"] = {
            "file": av1_mkv.name,
            "status": "skipped",
            "bytes": 0,
            "note": "Local ffmpeg lacks libsvtav1 and libaom-av1 encoders.",
        }
        results["notes"].append("av1_8bit.mkv skipped: no AV1 encoder available.")

    # 5. Subtitles (styled ASS v4+ RTL/Tamil/Japanese/karaoke + SRT)
    ass_path, srt_path = write_subtitles(fixtures_dir)
    record("styled_multilingual_ass", ass_path)
    record("sample_srt", srt_path)

    # 6. ClearKey single-key CENC fMP4 (video-only, no +faststart) + DASH MPD XML (libxml2 probe).
    # Single-track fMP4 avoids FFmpeg 8.1.1 movenc muxed A+V CENC audio corruption and matches
    # standard DASH single-AdaptationSet packaging.
    ck_single = fixtures_dir / "clearkey_single.mp4"
    run_ffmpeg(ffmpeg_bin, [
        "-f", "lavfi", "-i", "testsrc=duration=1.5:size=320x180:rate=24",
        "-c:v", "libx264", "-preset", "veryfast", "-crf", "30", "-g", "24", "-keyint_min", "24", "-sc_threshold", "0", "-pix_fmt", "yuv420p",
        "-movflags", "frag_keyframe+empty_moov+default_base_moof",
        "-encryption_scheme", "cenc-aes-ctr",
        "-encryption_kid", SINGLE_KID,
        "-encryption_key", SINGLE_KEY,
        str(ck_single),
    ])
    ck_bytes = ck_single.read_bytes()
    if mp4_has_nonempty_senc(ck_bytes):
        ck_single.write_bytes(reorder_saiz_before_saio(ck_bytes))
        record("clearkey_single_mp4", ck_single, note=f"video-only fMP4, kid={SINGLE_KID}")
    else:
        # FFmpeg < 7.0 movenc only writes CENC atoms in moov/stbl, not moof/traf.
        # Keep non-fragmented MP4 without +faststart so saio file offsets stay valid.
        run_ffmpeg(ffmpeg_bin, [
            "-f", "lavfi", "-i", "testsrc=duration=1.5:size=320x180:rate=24",
            "-c:v", "libx264", "-preset", "veryfast", "-crf", "30", "-g", "24", "-keyint_min", "24", "-sc_threshold", "0", "-pix_fmt", "yuv420p",
            "-encryption_scheme", "cenc-aes-ctr",
            "-encryption_kid", SINGLE_KID,
            "-encryption_key", SINGLE_KEY,
            str(ck_single),
        ])
        ck_bytes = reorder_saiz_before_saio(ck_single.read_bytes())
        if not mp4_has_nonempty_senc(ck_bytes):
            raise RuntimeError("clearkey_single.mp4 missing non-empty senc box even after non-fragmented fallback")
        ck_single.write_bytes(ck_bytes)
        note = f"video-only MP4 (non-fragmented fallback for ffmpeg < 7.0 CENC), kid={SINGLE_KID}"
        record("clearkey_single_mp4", ck_single, note=note)
        results["notes"].append(note)

    ck_mpd = fixtures_dir / "clearkey_single.mpd"
    write_clearkey_mpd(ck_mpd, ck_single.name, ck_single.read_bytes(), SINGLE_KID)
    record("clearkey_single_mpd", ck_mpd)

    # 7. ClearKey multi-key CENC fMP4 (video encrypted w/ key1, audio w/ key2)
    ck_multi = fixtures_dir / "clearkey_multi.mp4"
    multi_note = "multi-key dual-track"
    try:
        with tempfile.TemporaryDirectory() as td:
            td_path = pathlib.Path(td)
            v_enc = td_path / "v_enc.mp4"
            a_enc = td_path / "a_enc.mp4"
            run_ffmpeg(ffmpeg_bin, [
                "-f", "lavfi", "-i", "testsrc=duration=1.5:size=320x180:rate=24",
                "-c:v", "libx264", "-preset", "veryfast", "-crf", "30", "-g", "24", "-keyint_min", "24", "-sc_threshold", "0", "-pix_fmt", "yuv420p",
                "-movflags", "frag_keyframe+empty_moov+default_base_moof",
                "-encryption_scheme", "cenc-aes-ctr",
                "-encryption_kid", SINGLE_KID,
                "-encryption_key", SINGLE_KEY,
                str(v_enc),
            ])
            run_ffmpeg(ffmpeg_bin, [
                "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=1.5",
                "-c:a", "aac", "-b:a", "64k", "-ac", "2",
                "-movflags", "frag_keyframe+empty_moov+default_base_moof",
                "-encryption_scheme", "cenc-aes-ctr",
                "-encryption_kid", MULTI_KID_2,
                "-encryption_key", MULTI_KEY_2,
                str(a_enc),
            ])
            v_ok = mp4_has_nonempty_senc(v_enc.read_bytes())
            a_ok = mp4_has_nonempty_senc(a_enc.read_bytes())
            run_ffmpeg(ffmpeg_bin, [
                "-i", str(v_enc), "-i", str(a_enc),
                "-map", "0:v:0", "-map", "1:a:0", "-c", "copy",
                "-movflags", "frag_keyframe+empty_moov+default_base_moof",
                str(ck_multi),
            ])
        raw_multi = reorder_saiz_before_saio(ck_multi.read_bytes())
        ck_multi.write_bytes(raw_multi)
        has_k1 = bytes.fromhex(SINGLE_KID) in raw_multi
        has_k2 = bytes.fromhex(MULTI_KID_2) in raw_multi
        senc_tracks = mp4_nonempty_senc_track_ids(raw_multi)
        if v_ok and a_ok and len(senc_tracks) >= 2 and has_k1 and has_k2:
            record("clearkey_multi_mp4", ck_multi, note=f"{multi_note} (both KIDs and tracks {sorted(senc_tracks)} verified)")
        else:
            ck_multi.unlink(missing_ok=True)
            reason = (
                "Remux dropped distinct KIDs"
                if v_ok and a_ok and len(senc_tracks) >= 2
                else f"Incomplete encrypted tracks in fragmented CENC output (track_ids={sorted(senc_tracks)})"
            )
            results["fixtures"]["clearkey_multi_mp4"] = {
                "file": ck_multi.name,
                "status": "fallback",
                "bytes": 0,
                "note": f"{reason}; verify multi-entry demuxer-lavf-o against clearkey_single.mp4.",
            }
            results["notes"].append(f"clearkey_multi.mp4 fell back to multi-entry demuxer-lavf-o test on clearkey_single.mp4 ({reason}).")
    except RuntimeError as exc:
        ck_multi.unlink(missing_ok=True)
        results["fixtures"]["clearkey_multi_mp4"] = {
            "file": ck_multi.name,
            "status": "fallback",
            "bytes": 0,
            "note": f"Fallback to multi-entry demuxer-lavf-o test ({exc})",
        }

    # 8. audiosync_pcm_probe.mkv (48 kHz stereo w/ 440 Hz tone bursts at 0.5s and 1.5s)
    probe_mkv = fixtures_dir / "audiosync_pcm_probe.mkv"
    run_ffmpeg(ffmpeg_bin, [
        "-f", "lavfi", "-i", "color=c=black:s=160x90:r=24:d=2.2",
        "-f", "lavfi", "-i", (
            "aevalsrc='0.5*sin(2*PI*440*t)*(between(t,0.5,0.7)+between(t,1.5,1.7))'"
            ":s=48000:c=stereo:d=2.2"
        ),
        "-c:v", "libx264", "-preset", "veryfast", "-crf", "35", "-pix_fmt", "yuv420p",
        "-c:a", "flac",
        str(probe_mkv),
    ])
    record("audiosync_pcm_probe", probe_mkv, note="48kHz stereo, 440Hz bursts at 0.5-0.7s and 1.5-1.7s")

    total_mb = results["total_bytes"] / (1024 * 1024)
    results["total_mib"] = round(total_mb, 3)
    if results["total_bytes"] >= 2 * 1024 * 1024:
        raise RuntimeError(f"Generated fixtures exceeded 2 MiB budget: {total_mb:.3f} MiB")

    return results


def set_c_numeric_locale() -> str:
    """Call C setlocale(LC_NUMERIC, 'C') BEFORE mpv_create()."""
    if os.name == "nt":
        for crt_name in ("ucrtbase", "msvcrt"):
            try:
                crt = ctypes.CDLL(crt_name)
                crt.setlocale.argtypes = [ctypes.c_int, ctypes.c_char_p]
                crt.setlocale.restype = ctypes.c_char_p
                res = crt.setlocale(locale.LC_NUMERIC, b"C")
                return res.decode("ascii", errors="replace") if res else "C"
            except OSError:
                continue
    libc_name = ctypes.util.find_library("c")
    libc = ctypes.CDLL(libc_name) if libc_name else ctypes.CDLL(None)
    libc.setlocale.argtypes = [ctypes.c_int, ctypes.c_char_p]
    libc.setlocale.restype = ctypes.c_char_p
    res = libc.setlocale(locale.LC_NUMERIC, b"C")
    return res.decode("ascii", errors="replace") if res else "C"


class LibMpvHandle:
    def __init__(self, lib_path: str) -> None:
        p = pathlib.Path(lib_path).resolve()
        if os.name == "nt" and hasattr(os, "add_dll_directory"):
            os.add_dll_directory(str(p.parent))
        self.lib = ctypes.CDLL(str(p))

        self.lib.mpv_client_api_version.restype = ctypes.c_ulong
        self.lib.mpv_create.restype = ctypes.c_void_p
        self.lib.mpv_initialize.argtypes = [ctypes.c_void_p]
        self.lib.mpv_initialize.restype = ctypes.c_int
        self.lib.mpv_terminate_destroy.argtypes = [ctypes.c_void_p]
        self.lib.mpv_set_option_string.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_char_p]
        self.lib.mpv_set_option_string.restype = ctypes.c_int
        self.lib.mpv_get_property_string.argtypes = [ctypes.c_void_p, ctypes.c_char_p]
        self.lib.mpv_get_property_string.restype = ctypes.c_void_p
        self.lib.mpv_get_property.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int, ctypes.c_void_p]
        self.lib.mpv_get_property.restype = ctypes.c_int
        self.lib.mpv_free.argtypes = [ctypes.c_void_p]
        self.lib.mpv_command.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_char_p)]
        self.lib.mpv_command.restype = ctypes.c_int
        self.lib.mpv_wait_event.argtypes = [ctypes.c_void_p, ctypes.c_double]
        self.lib.mpv_wait_event.restype = ctypes.POINTER(MpvEvent)
        self.lib.mpv_request_log_messages.argtypes = [ctypes.c_void_p, ctypes.c_char_p]
        self.lib.mpv_request_log_messages.restype = ctypes.c_int
        self.lib.mpv_error_string.argtypes = [ctypes.c_int]
        self.lib.mpv_error_string.restype = ctypes.c_char_p

    def err_str(self, code: int) -> str:
        raw = self.lib.mpv_error_string(code)
        return raw.decode("utf-8", errors="replace") if raw else str(code)

    def create_ctx(self, options: dict[str, str], log_level: str = "warn") -> tuple[int, list[str]]:
        set_c_numeric_locale()
        ctx = self.lib.mpv_create()
        if not ctx:
            raise RuntimeError("mpv_create() returned NULL")
        errors: list[str] = []
        rc = self.lib.mpv_request_log_messages(ctx, log_level.encode("utf-8"))
        if rc < 0:
            errors.append(f"log_level: {self.err_str(rc)}")
        for k, v in options.items():
            rc = self.lib.mpv_set_option_string(ctx, k.encode("utf-8"), v.encode("utf-8"))
            if rc < 0:
                errors.append(f"option {k}={v}: {self.err_str(rc)}")
        rc = self.lib.mpv_initialize(ctx)
        if rc < 0:
            self.lib.mpv_terminate_destroy(ctx)
            raise RuntimeError(f"mpv_initialize() failed: {self.err_str(rc)} ({errors})")
        return ctx, errors

    def get_str(self, ctx: int, prop: str) -> str | None:
        ptr = self.lib.mpv_get_property_string(ctx, prop.encode("utf-8"))
        if not ptr:
            return None
        try:
            return ctypes.string_at(ptr).decode("utf-8", errors="replace")
        finally:
            self.lib.mpv_free(ptr)

    def get_int(self, ctx: int, prop: str) -> int | None:
        val = ctypes.c_int64(0)
        rc = self.lib.mpv_get_property(ctx, prop.encode("utf-8"), MPV_FORMAT_INT64, ctypes.byref(val))
        return int(val.value) if rc >= 0 else None

    def get_double(self, ctx: int, prop: str) -> float | None:
        val = ctypes.c_double(0.0)
        rc = self.lib.mpv_get_property(ctx, prop.encode("utf-8"), MPV_FORMAT_DOUBLE, ctypes.byref(val))
        return float(val.value) if rc >= 0 else None

    def command(self, ctx: int, *args: str) -> int:
        arr = (ctypes.c_char_p * (len(args) + 1))()
        for idx, a in enumerate(args):
            arr[idx] = a.encode("utf-8")
        arr[len(args)] = None
        return self.lib.mpv_command(ctx, arr)

    def run_file(
        self,
        media_path: pathlib.Path,
        extra_opts: dict[str, str],
        sub_path: pathlib.Path | None = None,
        timeout_s: float = 15.0,
        log_level: str = "warn",
        wait_for_eof: bool = False,
        mpv_version: str | None = None,
    ) -> dict[str, Any]:
        opts = dict(UNIFIED_MPV_OPTIONS)
        opts.update(extra_opts)
        ctx, raw_opt_errors = self.create_ctx(opts, log_level=log_level)
        opt_errors, skipped_legacy_opts = filter_legacy_mpv_option_errors(raw_opt_errors, mpv_version)
        logs: list[str] = []
        file_loaded = False
        end_reason: int | None = None
        end_error: int | None = None
        width: int | None = None
        height: int | None = None
        max_time_pos = 0.0
        track_count: int | None = None
        sub_added = False
        try:
            rc = self.command(ctx, "loadfile", str(media_path))
            if rc < 0:
                return {"ok": False, "error": f"loadfile failed: {self.err_str(rc)}", "option_errors": opt_errors}

            deadline = time.monotonic() + timeout_s
            completed = False
            while time.monotonic() < deadline:
                ev = self.lib.mpv_wait_event(ctx, 0.1).contents
                if ev.event_id == MPV_EVENT_NONE:
                    pos = self.get_double(ctx, "time-pos")
                    if pos is not None and pos > max_time_pos:
                        max_time_pos = pos
                    continue
                if ev.event_id == MPV_EVENT_LOG_MESSAGE and ev.data:
                    lm = ctypes.cast(ev.data, ctypes.POINTER(MpvEventLogMessage)).contents
                    txt = (lm.text or b"").decode("utf-8", errors="replace").strip()
                    if txt:
                        prefix = (lm.prefix or b"").decode("utf-8", errors="replace")
                        logs.append(f"[{prefix}] {txt}")
                elif ev.event_id == MPV_EVENT_FILE_LOADED:
                    file_loaded = True
                    if sub_path is not None:
                        src = self.command(ctx, "sub-add", str(sub_path), "select")
                        sub_added = src >= 0
                elif ev.event_id == MPV_EVENT_PLAYBACK_RESTART:
                    w = self.get_int(ctx, "video-params/w")
                    h = self.get_int(ctx, "video-params/h")
                    if w and h:
                        width, height = w, h
                elif ev.event_id == MPV_EVENT_END_FILE and ev.data:
                    ef = ctypes.cast(ev.data, ctypes.POINTER(MpvEventEndFile)).contents
                    end_reason = ef.reason
                    end_error = ef.error
                    completed = True
                    break

                if file_loaded:
                    if width is None:
                        w = self.get_int(ctx, "video-params/w")
                        h = self.get_int(ctx, "video-params/h")
                        if w and h:
                            width, height = w, h
                    pos = self.get_double(ctx, "time-pos")
                    if pos is not None and pos > max_time_pos:
                        max_time_pos = pos
                    if not wait_for_eof and max_time_pos >= 0.4 and end_reason is None:
                        # For keep-open=yes we'll hit EOF while staying open; grab stats & break once decoded.
                        track_count = self.get_int(ctx, "track-list/count")
                        completed = True
                        break

            timed_out = not completed
            if track_count is None:
                track_count = self.get_int(ctx, "track-list/count")
            result: dict[str, Any] = {
                "ok": file_loaded and end_reason != MPV_END_FILE_REASON_ERROR and not opt_errors and not timed_out,
                "timed_out": timed_out,
                "file_loaded": file_loaded,
                "end_reason": end_reason,
                "end_error": end_error,
                "end_error_str": self.err_str(end_error) if end_error else None,
                "width": width,
                "height": height,
                "max_time_pos": round(max_time_pos, 3),
                "track_count": track_count,
                "sub_added": sub_added,
                "option_errors": opt_errors,
                "logs_tail": logs[-20:],
            }
            if skipped_legacy_opts:
                result["skipped_legacy_options"] = skipped_legacy_opts
            return result
        finally:
            self.lib.mpv_terminate_destroy(ctx)


def pcm_rms(samples: list[float], sample_rate: int, t0: float, t1: float) -> float:
    i0 = max(0, int(t0 * sample_rate))
    i1 = min(len(samples), int(t1 * sample_rate))
    if i1 <= i0:
        return 0.0
    acc = 0.0
    for s in samples[i0:i1]:
        acc += s * s
    return math.sqrt(acc / (i1 - i0))


def check_demuxer_readback(mpv: LibMpvHandle, ctx: int, expected_opts: dict[str, str]) -> list[str]:
    errs: list[str] = []
    for prop in ("demuxer-max-bytes", "demuxer-max-back-bytes"):
        expected = parse_byte_size(expected_opts[prop])
        raw_int = mpv.get_int(ctx, prop)
        raw_val: int | str | None = raw_int if raw_int is not None else mpv.get_str(ctx, prop)
        actual = parse_byte_size(raw_val)
        if actual != expected:
            errs.append(f"{prop}: expected {expected} B ({expected_opts[prop]}), got {raw_val!r}")
    return errs


def verify_libmpv(libmpv_path: str, fixtures_dir: pathlib.Path, gen_info: dict[str, Any]) -> dict[str, Any]:
    mpv = LibMpvHandle(libmpv_path)
    api_ver = mpv.lib.mpv_client_api_version()
    base_ctx, raw_base_opt_errors = mpv.create_ctx({**UNIFIED_MPV_OPTIONS, "vo": "null", "ao": "null"})
    try:
        mpv_version = mpv.get_str(base_ctx, "mpv-version")
        ffmpeg_version = mpv.get_str(base_ctx, "ffmpeg-version")
        balanced_demuxer_errors = check_demuxer_readback(mpv, base_ctx, UNIFIED_MPV_OPTIONS)
    finally:
        mpv.lib.mpv_terminate_destroy(base_ctx)
    base_opt_errors, base_skipped_legacy = filter_legacy_mpv_option_errors(
        raw_base_opt_errors, mpv_version
    )

    large_opts = build_mpv_options("large")
    large_ctx, raw_large_opt_errors = mpv.create_ctx({**large_opts, "vo": "null", "ao": "null"})
    try:
        large_demuxer_errors = check_demuxer_readback(mpv, large_ctx, large_opts)
    finally:
        mpv.lib.mpv_terminate_destroy(large_ctx)
    large_opt_errors, large_skipped_legacy = filter_legacy_mpv_option_errors(
        raw_large_opt_errors, mpv_version
    )

    report: dict[str, Any] = {
        "libmpv_path": str(pathlib.Path(libmpv_path).resolve()),
        "api_version": f"{api_ver >> 16}.{api_ver & 0xFFFF}",
        "mpv_version": mpv_version,
        "ffmpeg_version": ffmpeg_version,
        "unified_option_errors": base_opt_errors,
        "checks": {},
        "passed": True,
    }
    if base_skipped_legacy:
        report["skipped_legacy_options"] = base_skipped_legacy

    def record_check(name: str, ok: bool, detail: dict[str, Any]) -> None:
        report["checks"][name] = {**detail, "ok": ok}
        if not ok:
            report["passed"] = False

    windows_keys_present = sorted(WINDOWS_ONLY_OPTION_KEYS & set(UNIFIED_MPV_OPTIONS))
    unified_detail: dict[str, Any] = {
        "option_errors": base_opt_errors,
        "demuxer_errors": balanced_demuxer_errors,
        "windows_only_keys": windows_keys_present,
    }
    if base_skipped_legacy:
        unified_detail["skipped_legacy_options"] = base_skipped_legacy
    record_check(
        "unified_options",
        len(base_opt_errors) == 0 and len(balanced_demuxer_errors) == 0 and not windows_keys_present,
        unified_detail,
    )
    large_detail: dict[str, Any] = {
        "option_errors": large_opt_errors,
        "demuxer_errors": large_demuxer_errors,
    }
    if large_skipped_legacy:
        large_detail["skipped_legacy_options"] = large_skipped_legacy
    record_check(
        "demuxer_large_opt_in",
        len(large_opt_errors) == 0 and len(large_demuxer_errors) == 0,
        large_detail,
    )

    null_opts = {"vo": "null", "ao": "null", "keep-open": "no"}

    # Decode core video/audio fixtures
    for key, fname in [
        ("h264_aac", "h264_aac.mp4"),
        ("hevc_10bit_hdr10", "hevc_10bit_hdr10.mkv"),
        ("hevc_10bit_hlg", "hevc_10bit_hlg.mkv"),
        ("av1_8bit", "av1_8bit.mkv"),
    ]:
        if gen_info["fixtures"].get(key, {}).get("status") == "skipped":
            record_check(key, True, {"skipped": True, "reason": "encoder unavailable during fixture gen"})
            continue
        res = mpv.run_file(fixtures_dir / fname, null_opts, mpv_version=mpv_version)
        ok = bool(res["ok"] and (res["width"] or 0) > 0)
        record_check(key, ok, res)

    # Subtitle attachment checks (ASS v4+ multilingual/RTL/karaoke + SRT)
    for key, sname in [("sub_ass_multilingual", "styled_multilingual.ass"), ("sub_srt", "sample.srt")]:
        res = mpv.run_file(
            fixtures_dir / "h264_aac.mp4",
            null_opts,
            sub_path=fixtures_dir / sname,
            mpv_version=mpv_version,
        )
        ok = bool(res["ok"] and res["sub_added"])
        record_check(key, ok, res)

    # Screenshot encoder check (exercises FFmpeg png encoder via mpv's image writer)
    with tempfile.TemporaryDirectory() as td:
        shot_dir = pathlib.Path(td)
        shot_opts = build_screenshot_check_options(shot_dir, "png")
        shot_res = mpv.run_file(
            fixtures_dir / "h264_aac.mp4",
            shot_opts,
            timeout_s=15.0,
            wait_for_eof=True,
            mpv_version=mpv_version,
        )
        png_files = sorted(shot_dir.glob("*.png"))
        has_valid_png = bool(
            png_files and png_files[0].read_bytes().startswith(b"\x89PNG\r\n\x1a\n")
        )
        shot_ok = bool(
            shot_res["file_loaded"]
            and shot_res["end_reason"] != MPV_END_FILE_REASON_ERROR
            and not shot_res["option_errors"]
            and has_valid_png
        )
        record_check("screenshot_png_encoder", shot_ok, {
            **shot_res,
            "png_count": len(png_files),
            "has_valid_png": has_valid_png,
        })

    # Headless ao=pcm 16 kHz mono extraction probe
    with tempfile.TemporaryDirectory() as td:
        pcm_path = pathlib.Path(td) / "probe.pcm"
        pcm_opts = {
            "vid": "no",
            "sid": "no",
            "ytdl": "no",
            "load-scripts": "no",
            "cache": "no",
            "ao": "pcm",
            "ao-pcm-file": str(pcm_path),
            "ao-pcm-waveheader": "no",
            "audio-format": "float",
            "audio-samplerate": "16000",
            "audio-channels": "mono",
            "keep-open": "no",
        }
        res = mpv.run_file(
            fixtures_dir / "audiosync_pcm_probe.mkv",
            pcm_opts,
            timeout_s=20.0,
            wait_for_eof=True,
            mpv_version=mpv_version,
        )
        raw = pcm_path.read_bytes() if pcm_path.is_file() else b""
        n_samples = len(raw) // 4
        samples = list(struct.unpack(f"<{n_samples}f", raw[: n_samples * 4])) if n_samples else []
        rms_quiet_1 = pcm_rms(samples, 16000, 0.10, 0.30)
        rms_burst_1 = pcm_rms(samples, 16000, 0.52, 0.68)
        rms_quiet_2 = pcm_rms(samples, 16000, 1.00, 1.30)
        rms_burst_2 = pcm_rms(samples, 16000, 1.52, 1.68)
        ok = bool(
            res["file_loaded"]
            and n_samples >= int(16000 * 1.8)
            and rms_burst_1 > 0.05
            and rms_burst_2 > 0.05
            and rms_burst_1 > max(rms_quiet_1, 1e-4) * 5.0
            and rms_burst_2 > max(rms_quiet_2, 1e-4) * 5.0
        )
        record_check("ao_pcm_16k_mono", ok, {
            **res,
            "pcm_bytes": len(raw),
            "samples": n_samples,
            "rms_quiet_1": round(rms_quiet_1, 5),
            "rms_burst_1": round(rms_burst_1, 5),
            "rms_quiet_2": round(rms_quiet_2, 5),
            "rms_burst_2": round(rms_burst_2, 5),
        })

    # ClearKey single-key (positive + negative)
    single_opts = {**null_opts, "demuxer-lavf-o": clear_key_lavf_options([(SINGLE_KID, SINGLE_KEY)])}
    ck_ok = mpv.run_file(
        fixtures_dir / "clearkey_single.mp4",
        single_opts,
        log_level="error",
        mpv_version=mpv_version,
    )
    record_check("clearkey_single_with_key", bool(ck_ok["ok"] and (ck_ok["width"] or 0) > 0), ck_ok)

    ck_no_key = mpv.run_file(
        fixtures_dir / "clearkey_single.mp4",
        null_opts,
        log_level="error",
        mpv_version=mpv_version,
    )
    has_decrypt_error_log = any(
        tok in " ".join(ck_no_key.get("logs_tail", [])).lower()
        for tok in CLEARKEY_DECRYPT_ERROR_TOKENS
    )
    negative_detected = (
        (not ck_no_key["ok"] and not ck_no_key.get("timed_out"))
        or ((ck_no_key["width"] or 0) == 0 and not ck_no_key.get("timed_out"))
        or has_decrypt_error_log
    )
    record_check("clearkey_single_without_key_fails", negative_detected, {
        **ck_no_key,
        "has_decrypt_error_log": has_decrypt_error_log,
    })

    # ClearKey multi-key (requires FFmpeg >= 8.1 for decryption_keys dict option)
    multi_check_name = (
        "clearkey_multi_with_keys"
        if gen_info["fixtures"].get("clearkey_multi_mp4", {}).get("status") == "ok"
        else "clearkey_multi_demuxer_format"
    )
    if not supports_ffmpeg_multi_key_cenc(ffmpeg_version):
        record_check(multi_check_name, True, {
            "skipped": True,
            "reason": f"FFmpeg {ffmpeg_version} predates multi-key decryption_keys (requires >= 8.1)",
        })
    elif multi_check_name == "clearkey_multi_with_keys":
        multi_opts = {
            **null_opts,
            "demuxer-lavf-o": clear_key_lavf_options([(SINGLE_KID, SINGLE_KEY), (MULTI_KID_2, MULTI_KEY_2)]),
        }
        ck_m = mpv.run_file(
            fixtures_dir / "clearkey_multi.mp4",
            multi_opts,
            log_level="error",
            mpv_version=mpv_version,
        )
        record_check(multi_check_name, bool(ck_m["ok"] and (ck_m["width"] or 0) > 0), ck_m)
    else:
        multi_fmt_opts = {
            **null_opts,
            "demuxer-lavf-o": clear_key_lavf_options([(MULTI_KID_2, MULTI_KEY_2), (SINGLE_KID, SINGLE_KEY)]),
        }
        ck_m = mpv.run_file(
            fixtures_dir / "clearkey_single.mp4",
            multi_fmt_opts,
            log_level="error",
            mpv_version=mpv_version,
        )
        record_check(multi_check_name, bool(ck_m["ok"] and (ck_m["width"] or 0) > 0), {
            **ck_m,
            "note": "Tested multi-entry demuxer-lavf-o against clearkey_single.mp4.",
        })

    # DASH MPD (exercises libxml2 + ClearKey)
    dash_res = mpv.run_file(
        fixtures_dir / "clearkey_single.mpd",
        single_opts,
        log_level="error",
        mpv_version=mpv_version,
    )
    record_check("dash_mpd_libxml2", is_dash_mpd_check_ok(dash_res), dash_res)

    return report


def is_dash_mpd_check_ok(res: dict[str, Any]) -> bool:
    """Return True only when DASH playback loaded cleanly with a decoded video frame."""
    return bool(res.get("ok") and (res.get("width") or 0) > 0)


def run_self_test() -> int:
    passed = 0

    def expect(ok: bool, msg: str) -> None:
        nonlocal passed
        if not ok:
            raise AssertionError(msg)
        passed += 1
        print(f"PASS: {msg}")

    shot_dir_sample = pathlib.Path("shots-out")
    shot_opts_sample = build_screenshot_check_options(shot_dir_sample, "png")
    expect(
        shot_opts_sample["vo"] == "image"
        and shot_opts_sample["vo-image-format"] == "png"
        and shot_opts_sample["vo-image-outdir"] == str(shot_dir_sample)
        and shot_opts_sample["frames"] == "1",
        "build_screenshot_check_options configures headless png image output",
    )

    balanced = build_mpv_options()
    expect(balanced["demuxer-max-bytes"] == "48MiB", "default demuxer-max-bytes is 48MiB (Balanced)")
    expect(balanced["demuxer-max-back-bytes"] == "16MiB", "default demuxer-max-back-bytes is 16MiB (Balanced)")

    large = build_mpv_options("large")
    expect(large["demuxer-max-bytes"] == "150MiB", "large opt-in demuxer-max-bytes is 150MiB")
    expect(large["demuxer-max-back-bytes"] == "50MiB", "large opt-in demuxer-max-back-bytes is 50MiB")
    expect(UNIFIED_MPV_OPTIONS["demuxer-max-bytes"] == "48MiB", "large opt-in does not mutate defaults")

    try:
        build_mpv_options("invalid")
        expect(False, "invalid buffer_mode must raise ValueError")
    except ValueError:
        expect(True, "invalid buffer_mode raises ValueError")

    expect(not (WINDOWS_ONLY_OPTION_KEYS & set(balanced)), "balanced omits Windows-only options")
    expect(not (WINDOWS_ONLY_OPTION_KEYS & set(large)), "large omits Windows-only options")

    expect(parse_byte_size(48 * 1024 * 1024) == 50331648, "parse_byte_size int bytes")
    expect(parse_byte_size("50331648") == 50331648, "parse_byte_size numeric string")
    expect(parse_byte_size("48MiB") == 50331648, "parse_byte_size MiB")
    expect(parse_byte_size("16mib") == 16 * 1024 * 1024, "parse_byte_size case-insensitive mib")
    expect(parse_byte_size("150MiB") == 150 * 1024 * 1024, "parse_byte_size 150MiB")
    expect(parse_byte_size("50MiB") == 50 * 1024 * 1024, "parse_byte_size 50MiB")
    expect(parse_byte_size("1024KiB") == 1024 * 1024, "parse_byte_size KiB")
    expect(parse_byte_size("1GiB") == 1024 ** 3, "parse_byte_size GiB")
    expect(parse_byte_size("16MB") == 16_000_000, "parse_byte_size decimal MB")
    expect(parse_byte_size("128B") == 128, "parse_byte_size B suffix")
    expect(parse_byte_size(None) is None, "parse_byte_size None")
    expect(parse_byte_size(True) is None, "parse_byte_size bool rejected")
    expect(parse_byte_size(-1) is None, "parse_byte_size negative int rejected")
    expect(parse_byte_size("abc") is None, "parse_byte_size invalid text rejected")
    expect(parse_byte_size("²MiB") is None, "parse_byte_size non-ASCII digits rejected")

    pssh_raw = base64.b64decode(build_clearkey_pssh_b64(SINGLE_KID))
    expect(len(pssh_raw) == 52, "ClearKey PSSH box is exactly 52 bytes")
    expect(struct.unpack_from(">I", pssh_raw, 0)[0] == 52, "ClearKey PSSH box size field is 52")
    expect(pssh_raw[4:8] == b"pssh", "ClearKey PSSH box type is pssh")
    expect(pssh_raw[8:12] == b"\x01\x00\x00\x00", "ClearKey PSSH version is 1")
    expect(pssh_raw[12:28] == bytes.fromhex("1077efecc0b24d02ace33c1e52e2fb4b"), "ClearKey system ID exact")
    expect(struct.unpack_from(">I", pssh_raw, 28)[0] == 1, "ClearKey KID count is 1")
    expect(pssh_raw[32:48] == bytes.fromhex(SINGLE_KID), "ClearKey KID payload exact")
    expect(struct.unpack_from(">I", pssh_raw, 48)[0] == 0, "ClearKey data size is 0")
    expect(
        not ({"error", "invalid", "missing"} & set(CLEARKEY_DECRYPT_ERROR_TOKENS)),
        "ClearKey log tokens exclude broad generic words",
    )

    def box(btype: bytes, payload: bytes) -> bytes:
        return struct.pack(">I4s", 8 + len(payload), btype) + payload

    senc = box(b"senc", b"1234")
    saio = box(b"saio", b"AAAA")
    saiz = box(b"saiz", b"BB")
    traf = box(b"traf", senc + saio + saiz)
    reordered = reorder_saiz_before_saio(box(b"moof", traf))
    expect(len(reordered) == len(box(b"moof", traf)), "reorder_saiz_before_saio preserves total length")
    expect(
        reordered.find(b"senc") < reordered.find(b"saiz") < reordered.find(b"saio"),
        "reorder_saiz_before_saio places saiz before saio after senc",
    )

    empty_senc = box(b"senc", struct.pack(">II", 0, 0))
    nonempty_senc_36 = box(b"senc", struct.pack(">II", 0, 36))
    nonempty_senc_24 = box(b"senc", struct.pack(">II", 0, 24))
    expect(
        not mp4_has_nonempty_senc(box(b"moov", box(b"trak", box(b"mdia", box(b"minf", box(b"stbl", empty_senc)))))),
        "mp4_has_nonempty_senc rejects empty senc in moov/stbl",
    )
    expect(
        mp4_has_nonempty_senc(box(b"moov", box(b"trak", box(b"mdia", box(b"minf", box(b"stbl", nonempty_senc_36)))))),
        "mp4_has_nonempty_senc accepts non-empty senc in moov/stbl",
    )
    expect(
        mp4_has_nonempty_senc(box(b"moof", box(b"traf", nonempty_senc_24))),
        "mp4_has_nonempty_senc accepts non-empty senc in moof/traf",
    )
    expect(not mp4_has_nonempty_senc(box(b"moov", box(b"mvhd", b"0000"))), "mp4_has_nonempty_senc returns False without senc")
    expect(not mp4_has_nonempty_senc(box(b"senc", b"\x00\x00\x00")), "mp4_has_nonempty_senc rejects truncated senc payload")
    expect(not mp4_has_nonempty_senc(struct.pack(">I4s", 4, b"senc")), "mp4_has_nonempty_senc rejects size < header")
    expect(not mp4_has_nonempty_senc(struct.pack(">I4s", 99, b"senc") + b"0" * 8), "mp4_has_nonempty_senc rejects size overrun")
    ext_senc = struct.pack(">I4sQ", 1, b"senc", 16 + 8) + struct.pack(">II", 0, 12)
    expect(mp4_has_nonempty_senc(ext_senc), "mp4_has_nonempty_senc accepts 64-bit extended size box")
    eof_senc = struct.pack(">I4s", 0, b"senc") + struct.pack(">II", 0, 7)
    expect(mp4_has_nonempty_senc(eof_senc), "mp4_has_nonempty_senc accepts size==0 EOF box")
    traf_t1_a = box(b"traf", box(b"tfhd", struct.pack(">II", 0, 1)) + nonempty_senc_24)
    traf_t1_b = box(b"traf", box(b"tfhd", struct.pack(">II", 0, 1)) + nonempty_senc_36)
    traf_t2 = box(b"traf", box(b"tfhd", struct.pack(">II", 0, 2)) + nonempty_senc_24)
    expect(
        mp4_nonempty_senc_track_ids(box(b"moof", traf_t1_a) + box(b"moof", traf_t1_b)) == {1},
        "mp4_nonempty_senc_track_ids deduplicates repeated fragments of same track",
    )
    expect(
        mp4_nonempty_senc_track_ids(box(b"moof", traf_t1_a + traf_t2)) == {1, 2},
        "mp4_nonempty_senc_track_ids collects distinct encrypted tracks",
    )

    with tempfile.TemporaryDirectory() as td:
        mpd_frag = pathlib.Path(td) / "frag.mpd"
        mpd_plain = pathlib.Path(td) / "plain.mpd"
        write_clearkey_mpd(mpd_frag, "frag.mp4", box(b"moov", b"") + box(b"moof", b""), SINGLE_KID)
        write_clearkey_mpd(mpd_plain, "plain.mp4", box(b"moov", b""), SINGLE_KID)
        frag_xml = mpd_frag.read_text(encoding="utf-8")
        plain_xml = mpd_plain.read_text(encoding="utf-8")
        ET.fromstring(frag_xml)
        ET.fromstring(plain_xml)
        expect(
            "<SegmentBase" in frag_xml and "<Initialization range=" in frag_xml,
            "write_clearkey_mpd emits SegmentBase and Initialization range for fragmented MP4",
        )
        expect(
            "<SegmentBase" not in plain_xml and "<BaseURL>plain.mp4</BaseURL>" in plain_xml,
            "write_clearkey_mpd omits SegmentBase for non-fragmented MP4",
        )

    expect(parse_version_tuple("mpv 0.37.0") == (0, 37, 0), "parse_version_tuple mpv 0.37.0")
    expect(parse_version_tuple("mpv 0.41.0") == (0, 41, 0), "parse_version_tuple mpv 0.41.0")
    expect(parse_version_tuple("6.1.1-3ubuntu5") == (6, 1, 1), "parse_version_tuple ffmpeg 6.1.1")
    expect(parse_version_tuple("8.0.4") == (8, 0, 4), "parse_version_tuple ffmpeg 8.0.4")

    legacy_errs = [
        "option target-colorspace-hint-mode=source: option not found",
        "option target-colorspace-hint-strict=no: option not found",
    ]
    fatal_37, skipped_37 = filter_legacy_mpv_option_errors(legacy_errs, "mpv 0.37.0")
    expect(fatal_37 == [] and len(skipped_37) == 2, "legacy mpv 0.37 filters 0.40+ optional HDR hints")
    fatal_41, skipped_41 = filter_legacy_mpv_option_errors(legacy_errs, "mpv 0.41.0")
    expect(len(fatal_41) == 2 and skipped_41 == [], "mpv 0.41 keeps missing HDR hints fatal")
    fatal_none, skipped_none = filter_legacy_mpv_option_errors(legacy_errs, None)
    expect(len(fatal_none) == 2 and skipped_none == [], "unknown mpv version keeps missing HDR hints fatal")
    lua_errs = [
        "option osc=no: option not found",
        "option ytdl=no: option not found",
        "option target-colorspace-hint-mode=source: option not found",
    ]
    fatal_lua, skipped_lua = filter_legacy_mpv_option_errors(lua_errs, "mpv v0.41.0")
    expect(
        fatal_lua == ["option target-colorspace-hint-mode=source: option not found"] and len(skipped_lua) == 2,
        "mpv v0.41.0 skips absent Lua osc/ytdl options while keeping HDR hints fatal",
    )
    lua_invalid = ["option osc=no: invalid value", "option ytdl=no: invalid value"]
    fatal_lua_bad, skipped_lua_bad = filter_legacy_mpv_option_errors(lua_invalid, "mpv v0.41.0")
    expect(
        fatal_lua_bad == lua_invalid and skipped_lua_bad == [],
        "non-option-not-found osc/ytdl errors remain fatal",
    )
    expect(supports_ffmpeg_multi_key_cenc(None), "unknown ffmpeg version fails open for multi-key check")
    expect(not supports_ffmpeg_multi_key_cenc("6.1.1-3ubuntu5"), "ffmpeg 6.1.1 lacks multi-key decryption_keys")
    expect(not supports_ffmpeg_multi_key_cenc("8.0.4"), "ffmpeg 8.0.4 lacks multi-key decryption_keys")
    expect(supports_ffmpeg_multi_key_cenc("8.1"), "ffmpeg 8.1 supports multi-key decryption_keys")
    expect(supports_ffmpeg_multi_key_cenc("8.1.0"), "ffmpeg 8.1.0 supports multi-key decryption_keys")
    expect(supports_ffmpeg_multi_key_cenc("8.1.1"), "ffmpeg 8.1.1 supports multi-key decryption_keys")
    expect(
        "decryption_key=" in clear_key_lavf_options([(SINGLE_KID, SINGLE_KEY)]),
        "single-key clear_key_lavf_options includes singular decryption_key",
    )
    single_lavf = clear_key_lavf_options([(SINGLE_KID, SINGLE_KEY)])
    seg_part = [p for p in single_lavf.split(",") if p.startswith("seg_format_options=")][0]
    expect(f":decryption_key={SINGLE_KEY}" in seg_part, "single-key seg_format_options includes decryption_key")

    with tempfile.TemporaryDirectory() as td:
        gen_dir = pathlib.Path(td)
        manifest_data = {
            "generation": {
                "fixtures": {"h264_aac": {"file": "h264_aac.mp4", "status": "ok", "bytes": 42}},
                "notes": ["from-manifest"],
                "total_bytes": 42,
                "total_mib": 0.0,
            }
        }
        (gen_dir / "media-matrix-report.json").write_text(json.dumps(manifest_data), encoding="utf-8")
        loaded = load_existing_gen_info(gen_dir)
        expect(loaded["notes"] == ["from-manifest"], "load_existing_gen_info reads generation from media-matrix-report.json")

        scan_dir = gen_dir / "scan"
        scan_dir.mkdir()
        (scan_dir / "h264_aac.mp4").write_bytes(b"1234")
        scanned = load_existing_gen_info(scan_dir)
        expect(
            scanned["fixtures"]["h264_aac"]["status"] == "ok"
            and scanned["fixtures"]["av1_8bit"]["status"] == "missing"
            and scanned["fixtures"]["clearkey_multi_mp4"]["status"] == "fallback",
            "load_existing_gen_info scans fixtures dir without manifest",
        )

        corrupt_dir = gen_dir / "corrupt"
        corrupt_dir.mkdir()
        (corrupt_dir / "media-matrix-report.json").write_text("{truncated", encoding="utf-8")
        try:
            load_existing_gen_info(corrupt_dir)
            expect(False, "load_existing_gen_info must reject corrupt JSON")
        except ValueError:
            expect(True, "load_existing_gen_info rejects corrupt JSON")

        bad_schema_dir = gen_dir / "bad_schema"
        bad_schema_dir.mkdir()
        (bad_schema_dir / "media-matrix-report.json").write_text(json.dumps({"generation": {}}), encoding="utf-8")
        try:
            load_existing_gen_info(bad_schema_dir)
            expect(False, "load_existing_gen_info must reject manifest missing fixtures dict")
        except ValueError:
            expect(True, "load_existing_gen_info rejects manifest missing fixtures dict")

    expect(
        is_dash_mpd_check_ok({"ok": True, "width": 320, "timed_out": False, "option_errors": []}),
        "is_dash_mpd_check_ok accepts clean load with positive video width",
    )
    expect(
        not is_dash_mpd_check_ok({"ok": False, "width": 320, "timed_out": True, "option_errors": []}),
        "is_dash_mpd_check_ok rejects timed_out result (ok=False)",
    )
    expect(
        not is_dash_mpd_check_ok({"ok": False, "width": 320, "timed_out": False, "option_errors": ["bad opt"]}),
        "is_dash_mpd_check_ok rejects option error result (ok=False)",
    )
    expect(
        not is_dash_mpd_check_ok({"ok": False, "error": "loadfile failed"}),
        "is_dash_mpd_check_ok rejects loadfile failure without width",
    )
    expect(
        not is_dash_mpd_check_ok({"ok": True, "width": 0, "timed_out": False, "option_errors": []}),
        "is_dash_mpd_check_ok rejects zero video width",
    )
    expect(
        not is_dash_mpd_check_ok({"ok": True, "width": None, "timed_out": False, "option_errors": []}),
        "is_dash_mpd_check_ok rejects None video width",
    )

    print(f"SELF-TEST OK: {passed} assertions passed.")
    return 0


EXPECTED_FIXTURE_FILES: tuple[tuple[str, str], ...] = (
    ("h264_aac", "h264_aac.mp4"),
    ("hevc_10bit_hdr10", "hevc_10bit_hdr10.mkv"),
    ("hevc_10bit_hlg", "hevc_10bit_hlg.mkv"),
    ("av1_8bit", "av1_8bit.mkv"),
    ("styled_multilingual_ass", "styled_multilingual.ass"),
    ("sample_srt", "sample.srt"),
    ("clearkey_single_mp4", "clearkey_single.mp4"),
    ("clearkey_single_mpd", "clearkey_single.mpd"),
    ("clearkey_multi_mp4", "clearkey_multi.mp4"),
    ("audiosync_pcm_probe", "audiosync_pcm_probe.mkv"),
)


def load_existing_gen_info(fixtures_dir: pathlib.Path) -> dict[str, Any]:
    """Load fixture metadata from media-matrix-report.json or scan fixtures_dir."""
    manifest = fixtures_dir / "media-matrix-report.json"
    if manifest.is_file():
        try:
            data = json.loads(manifest.read_text(encoding="utf-8"))
        except json.JSONDecodeError as exc:
            raise ValueError(f"Invalid JSON in {manifest}: {exc}") from exc
        gen = data.get("generation") if isinstance(data, dict) else None
        if not isinstance(gen, dict) or not isinstance(gen.get("fixtures"), dict):
            raise ValueError(f"Manifest {manifest} missing generation.fixtures dict")
        return gen
    fixtures: dict[str, Any] = {}
    total_bytes = 0
    for key, fname in EXPECTED_FIXTURE_FILES:
        path = fixtures_dir / fname
        size = path.stat().st_size if path.is_file() else 0
        if size > 0:
            total_bytes += size
            fixtures[key] = {"file": fname, "status": "ok", "bytes": size}
        elif key == "clearkey_multi_mp4":
            fixtures[key] = {"file": fname, "status": "fallback", "bytes": 0}
        else:
            fixtures[key] = {"file": fname, "status": "missing", "bytes": 0}
    return {
        "fixtures": fixtures,
        "notes": ["Loaded pre-generated fixtures without manifest."],
        "total_bytes": total_bytes,
        "total_mib": round(total_bytes / (1024 * 1024), 3),
    }


def main() -> int:
    parser = argparse.ArgumentParser(description="Generate and verify NuvioAir libmpv media matrix.")
    parser.add_argument("--generate-only", action="store_true", help="Only synthesize fixtures.")
    parser.add_argument("--skip-generate", action="store_true", help="Verify pre-generated fixtures without ffmpeg.")
    parser.add_argument("--fixtures-dir", default="fixtures/generated", help="Fixture output directory.")
    parser.add_argument("--libmpv", default=None, help="Path to libmpv shared library.")
    parser.add_argument("--report", default=None, help="Path for JSON report.")
    parser.add_argument("--self-test", action="store_true", help="Run offline option/readback self-tests.")
    args = parser.parse_args()

    if args.self_test:
        return run_self_test()

    if args.generate_only and args.skip_generate:
        print("ERROR: --generate-only and --skip-generate are mutually exclusive.", file=sys.stderr)
        return 2

    fixtures_dir = pathlib.Path(args.fixtures_dir)
    if args.skip_generate:
        gen_info = load_existing_gen_info(fixtures_dir)
    else:
        ffmpeg_bin = shutil.which("ffmpeg")
        if not ffmpeg_bin:
            print("ERROR: ffmpeg not found on PATH.", file=sys.stderr)
            return 2
        gen_info = generate_fixtures(fixtures_dir, ffmpeg_bin)
    report: dict[str, Any] = {"generation": gen_info}

    exit_code = 0
    if not args.generate_only:
        if not args.libmpv:
            print("ERROR: Specify --libmpv <path> or --generate-only.", file=sys.stderr)
            return 2
        verification = verify_libmpv(args.libmpv, fixtures_dir, gen_info)
        report["verification"] = verification
        if not verification["passed"]:
            exit_code = 1

    report_path = pathlib.Path(args.report) if args.report else fixtures_dir / "media-matrix-report.json"
    report_path.parent.mkdir(parents=True, exist_ok=True)
    report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(report, indent=2))
    return exit_code


if __name__ == "__main__":
    raise SystemExit(main())
