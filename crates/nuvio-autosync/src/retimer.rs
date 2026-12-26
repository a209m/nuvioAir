//! Subtitle cue parser and in-place timestamp retimer (`AutoSyncSubtitleTextRetimer`).
//!
//! Operates on post-repaired UTF-8 subtitle text (reusing `nuvio_streams::subtitles::SubtitleCharsetDetector`).
//! Preserves SRT, WebVTT (`WEBVTT`, `NOTE`, `STYLE`, `REGION`, cue settings), and ASS/SSA
//! (`[Script Info]`, `[V4+ Styles]`, `[Fonts]`, `[Graphics]`) byte-for-byte verbatim.

use nuvio_streams::subtitles::SubtitleCharsetDetector;

use crate::types::CueInterval;

const ASS_DEFAULT_FIELD_COUNT: usize = 10;
const ASS_DEFAULT_START_INDEX: usize = 1;
const ASS_DEFAULT_END_INDEX: usize = 2;
const ASS_MIN_DURATION_MS: i64 = 10;

/// Maps original subtitle timestamps (ms) to target media timestamps (ms).
pub trait SubtitleTimeMapping {
    fn map_start_ms(&self, original_ms: i64) -> i64;
    fn map_end_ms(&self, original_ms: i64) -> i64;
}

/// Uniform delay mapping (`t' = max(0, t + offset_ms)`).
#[derive(Debug, Clone, Copy)]
pub struct ConstantDelayMapping {
    pub offset_ms: i64,
}

impl SubtitleTimeMapping for ConstantDelayMapping {
    fn map_start_ms(&self, original_ms: i64) -> i64 {
        original_ms.saturating_add(self.offset_ms).max(0)
    }

    fn map_end_ms(&self, original_ms: i64) -> i64 {
        original_ms.saturating_add(self.offset_ms).max(1)
    }
}

/// Affine mapping (`t' = max(0, round(t * scale + intercept_ms))`).
#[derive(Debug, Clone, Copy)]
pub struct AffineTimeMapping {
    pub scale: f64,
    pub intercept_ms: f64,
}

impl SubtitleTimeMapping for AffineTimeMapping {
    fn map_start_ms(&self, original_ms: i64) -> i64 {
        ((original_ms as f64) * self.scale + self.intercept_ms)
            .round()
            .max(0.0) as i64
    }

    fn map_end_ms(&self, original_ms: i64) -> i64 {
        ((original_ms as f64) * self.scale + self.intercept_ms)
            .round()
            .max(1.0) as i64
    }
}

/// Decodes raw subtitle bytes via `nuvio_streams::subtitles::SubtitleCharsetDetector`
/// (handles BOM, UTF-8, legacy encodings, and Ktuvit double-encoded Hebrew repair).
pub fn decode_subtitle_bytes(bytes: &[u8], language_hint: Option<&str>) -> String {
    SubtitleCharsetDetector::decode(bytes, language_hint)
}

/// Parses SRT, WebVTT, or ASS/SSA subtitle text into dialogue cue intervals.
pub fn parse_subtitle_cues(text: &str, source_hint: Option<&str>) -> Vec<CueInterval> {
    let cleaned = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let hint = source_hint
        .map(|s| {
            s.split(['?', '#'])
                .next()
                .unwrap_or("")
                .to_ascii_lowercase()
        })
        .unwrap_or_default();
    if hint.ends_with(".vtt")
        || hint.ends_with(".webvtt")
        || cleaned.trim_start().starts_with("WEBVTT")
    {
        parse_vtt(cleaned)
    } else if hint.ends_with(".ass")
        || hint.ends_with(".ssa")
        || has_ass_events_header(cleaned)
    {
        parse_ass(cleaned)
    } else {
        parse_srt(cleaned)
    }
}

/// Returns `true` if `text` contains a standalone `[Events]` section header anywhere in the file
/// (scans full text so megabyte `[Fonts]`/`[Graphics]` sections never hide `[Events]`).
pub fn has_ass_events_header(text: &str) -> bool {
    for line in text.split('\n') {
        let trimmed = line.trim_matches(|c| matches!(c, ' ' | '\t' | '\r'));
        if trimmed.len() == 8 && trimmed.eq_ignore_ascii_case("[Events]") {
            return true;
        }
    }
    false
}

/// Retimes subtitle text in place without altering non-timestamp bytes.
/// Returns `None` for unsupported formats (e.g. TTML) or files with zero rewritable cues.
pub struct AutoSyncSubtitleTextRetimer;

impl AutoSyncSubtitleTextRetimer {
    pub fn retime<M: SubtitleTimeMapping + ?Sized>(body: &str, mapper: &M) -> Option<String> {
        let prefix = &body[..body.len().min(512)];
        if contains_ttml_root(prefix) {
            return None;
        }
        if has_ass_events_header(body) {
            retime_ass_verbatim(body, mapper)
        } else {
            retime_timing_lines(body, mapper)
        }
    }
}

fn contains_ttml_root(prefix: &str) -> bool {
    let lower = prefix.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    for i in 0..bytes.len().saturating_sub(3) {
        if bytes[i..i + 3] == *b"<tt" && (bytes[i + 3].is_ascii_whitespace() || bytes[i + 3] == b'>')
        {
            return true;
        }
    }
    false
}

struct TimingEntry {
    start_ts_from: usize,
    start_ts_to: usize,
    end_ts_from: usize,
    end_ts_to: usize,
    start_has_hours: bool,
    start_sep: char,
    end_has_hours: bool,
    end_sep: char,
    orig_start_ms: i64,
    orig_end_ms: i64,
    start_ms: i64,
    end_ms: i64,
}

fn retime_timing_lines<M: SubtitleTimeMapping + ?Sized>(text: &str, mapper: &M) -> Option<String> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut entries = Vec::with_capacity((len / 80).max(16));
    let mut pos = 0usize;

    while pos < len {
        let line_end = text[pos..]
            .find('\n')
            .map(|off| pos + off)
            .unwrap_or(len);
        let content_end = if line_end > pos && bytes[line_end - 1] == b'\r' {
            line_end - 1
        } else {
            line_end
        };
        if let Some(arrow_rel) = text[pos..content_end].find("-->") {
            let arrow = pos + arrow_rel;
            if let Some(entry) = parse_timing_line(text, pos, content_end, arrow, mapper) {
                entries.push(entry);
            }
        }
        if line_end >= len {
            break;
        }
        pos = line_end + 1;
    }

    if entries.is_empty() {
        return None;
    }

    // Clamp newly introduced overlaps while preserving any source overlaps.
    for i in 0..entries.len() - 1 {
        if entries[i].orig_end_ms > entries[i + 1].orig_start_ms {
            continue;
        }
        let next_start = entries[i + 1].start_ms;
        if entries[i].end_ms > next_start && next_start > entries[i].start_ms {
            entries[i].end_ms = next_start;
        }
    }

    let mut out = String::with_capacity(len + 64);
    let mut cursor = 0usize;
    for entry in entries {
        out.push_str(&text[cursor..entry.start_ts_from]);
        append_formatted_like(&mut out, entry.start_ms, entry.start_has_hours, entry.start_sep);
        out.push_str(&text[entry.start_ts_to..entry.end_ts_from]);
        append_formatted_like(&mut out, entry.end_ms, entry.end_has_hours, entry.end_sep);
        cursor = entry.end_ts_to;
    }
    out.push_str(&text[cursor..]);
    Some(out)
}

fn parse_timing_line<M: SubtitleTimeMapping + ?Sized>(
    text: &str,
    line_start: usize,
    line_end: usize,
    arrow: usize,
    mapper: &M,
) -> Option<TimingEntry> {
    let (start_ts_from, start_ts_to) = trim_bounds(text, line_start, arrow);
    let start_orig = parse_timestamp_ms(&text[start_ts_from..start_ts_to])?;

    let right_start = trim_start(text, arrow + 3, line_end);
    let mut end_ts_to = right_start;
    let bytes = text.as_bytes();
    while end_ts_to < line_end {
        let b = bytes[end_ts_to];
        if b.is_ascii_digit() || matches!(b, b':' | b'.' | b',') {
            end_ts_to += 1;
        } else {
            break;
        }
    }
    let end_orig = parse_timestamp_ms(&text[right_start..end_ts_to])?;
    let orig_end_ms = end_orig.max(start_orig + 1);
    let start_ms = mapper.map_start_ms(start_orig).max(0);
    let end_ms = mapper.map_end_ms(orig_end_ms).max(start_ms + 1);

    let s_slice = &text[start_ts_from..start_ts_to];
    let e_slice = &text[right_start..end_ts_to];
    Some(TimingEntry {
        start_ts_from,
        start_ts_to,
        end_ts_from: right_start,
        end_ts_to,
        start_has_hours: s_slice.bytes().filter(|&b| b == b':').count() >= 2,
        start_sep: if s_slice.contains('.') { '.' } else { ',' },
        end_has_hours: e_slice.bytes().filter(|&b| b == b':').count() >= 2,
        end_sep: if e_slice.contains('.') { '.' } else { ',' },
        orig_start_ms: start_orig,
        orig_end_ms,
        start_ms,
        end_ms,
    })
}

/// Retimes ASS/SSA timestamps strictly inside `[Events]` `Dialogue:` lines while copying
/// `[Script Info]`, `[V4+ Styles]`, `[V4 Styles]`, `[Fonts]`, `[Graphics]`, and line endings
/// byte-for-byte verbatim.
fn retime_ass_verbatim<M: SubtitleTimeMapping + ?Sized>(text: &str, mapper: &M) -> Option<String> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len + 64);
    let mut in_events = false;
    let mut field_count = ASS_DEFAULT_FIELD_COUNT;
    let mut start_idx = ASS_DEFAULT_START_INDEX;
    let mut end_idx = ASS_DEFAULT_END_INDEX;
    let mut rewritten = 0usize;
    let mut pos = 0usize;

    while pos < len {
        let nl_pos = text[pos..].find('\n').map(|o| pos + o);
        let content_end = match nl_pos {
            Some(n) if n > pos && bytes[n - 1] == b'\r' => n - 1,
            Some(n) => n,
            None if len > pos && bytes[len - 1] == b'\r' => len - 1,
            None => len,
        };
        let next_pos = nl_pos.map(|n| n + 1).unwrap_or(len);
        let (t_start, t_end) = trim_bounds(text, pos, content_end);
        let trimmed = &text[t_start..t_end];

        let mut handled = false;
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_events = trimmed.eq_ignore_ascii_case("[Events]");
            let is_bulk = !in_events
                && (trimmed.eq_ignore_ascii_case("[Fonts]")
                    || trimmed.eq_ignore_ascii_case("[Graphics]"));
            if is_bulk {
                let next_sec = find_next_ass_section_after_bulk(text, next_pos);
                out.push_str(&text[pos..next_sec]);
                pos = next_sec;
                continue;
            }
        } else if in_events
            && trimmed.len() >= 7
            && trimmed[..7].eq_ignore_ascii_case("Format:")
        {
            let fields: Vec<&str> = trimmed[7..].split(',').map(str::trim).collect();
            if !fields.is_empty() {
                field_count = fields.len();
                start_idx = fields
                    .iter()
                    .position(|f| f.eq_ignore_ascii_case("Start"))
                    .unwrap_or(ASS_DEFAULT_START_INDEX);
                end_idx = fields
                    .iter()
                    .position(|f| f.eq_ignore_ascii_case("End"))
                    .unwrap_or(ASS_DEFAULT_END_INDEX);
            }
        } else if in_events
            && trimmed.len() >= 9
            && trimmed[..9].eq_ignore_ascii_case("Dialogue:")
            && let Some(colon_rel) = text[pos..content_end].find(':')
        {
            let colon = pos + colon_rel;
            let ranges = split_ass_comma_ranges(text, colon + 1, content_end, field_count);
            if start_idx != end_idx && ranges.len() > start_idx.max(end_idx) {
                let (sr_s, sr_e) = ranges[start_idx];
                let (st_s, st_e) = trim_bounds(text, sr_s, sr_e);
                let (er_s, er_e) = ranges[end_idx];
                let (et_s, et_e) = trim_bounds(text, er_s, er_e);
                if let (Some(orig_s), Some(orig_e)) = (
                    parse_timestamp_ms(&text[st_s..st_e]),
                    parse_timestamp_ms(&text[et_s..et_e]),
                ) {
                    let mapped_s = mapper.map_start_ms(orig_s).max(0);
                    let mapped_e = mapper
                        .map_end_ms(orig_e.max(orig_s + 1))
                        .max(mapped_s + ASS_MIN_DURATION_MS);
                    if start_idx < end_idx {
                        out.push_str(&text[pos..st_s]);
                        append_ass_timestamp(&mut out, mapped_s);
                        out.push_str(&text[st_e..et_s]);
                        append_ass_timestamp(&mut out, mapped_e);
                        out.push_str(&text[et_e..next_pos]);
                    } else {
                        out.push_str(&text[pos..et_s]);
                        append_ass_timestamp(&mut out, mapped_e);
                        out.push_str(&text[et_e..st_s]);
                        append_ass_timestamp(&mut out, mapped_s);
                        out.push_str(&text[st_e..next_pos]);
                    }
                    rewritten += 1;
                    handled = true;
                }
            }
        }

        if !handled {
            out.push_str(&text[pos..next_pos]);
        }
        pos = next_pos;
    }

    (rewritten > 0).then_some(out)
}

fn find_next_ass_section_after_bulk(text: &str, start_pos: usize) -> usize {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut pos = start_pos;
    while pos < len {
        let nl = text[pos..].find('\n').map(|o| pos + o).unwrap_or(len);
        let content_end = if nl > pos && bytes[nl - 1] == b'\r' {
            nl - 1
        } else {
            nl
        };
        let (ts, te) = trim_bounds(text, pos, content_end);
        let trimmed = &text[ts..te];
        if is_known_ass_section_header(trimmed) {
            return pos;
        }
        if nl >= len {
            break;
        }
        pos = nl + 1;
    }
    len
}

fn is_known_ass_section_header(s: &str) -> bool {
    s.eq_ignore_ascii_case("[Events]")
        || s.eq_ignore_ascii_case("[Script Info]")
        || s.eq_ignore_ascii_case("[V4 Styles]")
        || s.eq_ignore_ascii_case("[V4+ Styles]")
        || s.eq_ignore_ascii_case("[Fonts]")
        || s.eq_ignore_ascii_case("[Graphics]")
        || (s.len() >= 10 && s.ends_with(']') && s[..9].eq_ignore_ascii_case("[Aegisub "))
}

fn split_ass_comma_ranges(
    text: &str,
    start: usize,
    end: usize,
    max_parts: usize,
) -> Vec<(usize, usize)> {
    let limit = max_parts.clamp(1, 32);
    let mut out = Vec::with_capacity(limit);
    let mut cursor = start;
    while out.len() + 1 < limit {
        match text[cursor..end].find(',') {
            Some(off) => {
                let comma = cursor + off;
                out.push((cursor, comma));
                cursor = comma + 1;
            }
            None => break,
        }
    }
    out.push((cursor, end));
    out
}

fn parse_srt(text: &str) -> Vec<CueInterval> {
    let mut cues = Vec::new();
    let lines: Vec<&str> = text.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let mut i = 0usize;
    while i < lines.len() {
        while i < lines.len() && lines[i].trim().is_empty() {
            i += 1;
        }
        if i >= lines.len() {
            break;
        }
        let mut timing_line = lines[i].trim();
        i += 1;
        if timing_line.bytes().all(|b| b.is_ascii_digit()) && i < lines.len() {
            timing_line = lines[i].trim();
            i += 1;
        }
        let Some((s, e)) = parse_arrow_range(timing_line) else {
            while i < lines.len() && !lines[i].trim().is_empty() {
                i += 1;
            }
            continue;
        };
        let mut body = String::new();
        while i < lines.len() {
            let line = lines[i].trim();
            if line.is_empty() {
                i += 1;
                break;
            }
            if !body.is_empty() && parse_arrow_range(line).is_some() {
                break;
            }
            if !body.is_empty()
                && line.bytes().all(|b| b.is_ascii_digit())
                && i + 1 < lines.len()
                && parse_arrow_range(lines[i + 1].trim()).is_some()
            {
                break;
            }
            if !body.is_empty() {
                body.push('\n');
            }
            body.push_str(line);
            i += 1;
        }
        if e > s && !body.is_empty() {
            cues.push(CueInterval::new(s, e, body));
        }
    }
    cues
}

fn parse_vtt(text: &str) -> Vec<CueInterval> {
    let mut cues = Vec::new();
    let lines: Vec<&str> = text.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let mut i = 0usize;
    while i < lines.len() {
        let line = lines[i].trim();
        i += 1;
        if line.is_empty() || line.starts_with("WEBVTT") {
            continue;
        }
        if line == "STYLE" || line == "REGION" || line == "NOTE" || line.starts_with("NOTE ") {
            while i < lines.len() && !lines[i].trim().is_empty() {
                i += 1;
            }
            continue;
        }
        let timing_line = if line.contains("-->") {
            line
        } else if i < lines.len() && lines[i].trim().contains("-->") {
            let next = lines[i].trim();
            i += 1;
            next
        } else {
            continue;
        };
        let Some((s, e)) = parse_arrow_range(timing_line) else {
            continue;
        };
        let mut body = String::new();
        while i < lines.len() {
            let b = lines[i].trim();
            i += 1;
            if b.is_empty() {
                break;
            }
            if !body.is_empty() {
                body.push('\n');
            }
            body.push_str(b);
        }
        if e > s && !body.is_empty() {
            cues.push(CueInterval::new(s, e, body));
        }
    }
    cues
}

fn parse_ass(text: &str) -> Vec<CueInterval> {
    let mut cues = Vec::new();
    let mut in_events = false;
    let mut field_count = ASS_DEFAULT_FIELD_COUNT;
    let mut start_idx = ASS_DEFAULT_START_INDEX;
    let mut end_idx = ASS_DEFAULT_END_INDEX;
    let mut text_idx = 9usize;
    let mut skip_bulk = false;

    for raw_line in text.split('\n') {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            if skip_bulk && !is_known_ass_section_header(line) {
                continue;
            }
            in_events = line.eq_ignore_ascii_case("[Events]");
            skip_bulk = line.eq_ignore_ascii_case("[Fonts]")
                || line.eq_ignore_ascii_case("[Graphics]");
            continue;
        }
        if skip_bulk || !in_events {
            continue;
        }
        if line.len() >= 7 && line[..7].eq_ignore_ascii_case("Format:") {
            let fields: Vec<&str> = line[7..].split(',').map(str::trim).collect();
            if !fields.is_empty() {
                field_count = fields.len();
                start_idx = fields
                    .iter()
                    .position(|f| f.eq_ignore_ascii_case("Start"))
                    .unwrap_or(1);
                end_idx = fields
                    .iter()
                    .position(|f| f.eq_ignore_ascii_case("End"))
                    .unwrap_or(2);
                text_idx = fields
                    .iter()
                    .position(|f| f.eq_ignore_ascii_case("Text"))
                    .unwrap_or(9);
            }
        } else if line.len() >= 9
            && line[..9].eq_ignore_ascii_case("Dialogue:")
            && let Some(colon) = line.find(':')
        {
            let ranges = split_ass_comma_ranges(line, colon + 1, line.len(), field_count);
            if ranges.len() > start_idx.max(end_idx).max(text_idx) {
                let s = parse_timestamp_ms(line[ranges[start_idx].0..ranges[start_idx].1].trim());
                let e = parse_timestamp_ms(line[ranges[end_idx].0..ranges[end_idx].1].trim());
                if let (Some(start_ms), Some(end_ms)) = (s, e)
                    && end_ms > start_ms
                {
                    let raw_text = &line[ranges[text_idx].0..ranges[text_idx].1];
                    let stripped = strip_ass_tags(raw_text);
                    if !stripped.is_empty() {
                        cues.push(CueInterval::new(start_ms, end_ms, stripped));
                    }
                }
            }
        }
    }
    cues.sort_by_key(|c| c.start_ms);
    cues
}

fn strip_ass_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '{' {
            for inner in chars.by_ref() {
                if inner == '}' {
                    break;
                }
            }
            continue;
        }
        if ch == '\\'
            && let Some(&next) = chars.peek()
        {
            if next == 'N' || next == 'n' {
                chars.next();
                out.push('\n');
                continue;
            }
            if next == 'h' {
                chars.next();
                out.push(' ');
                continue;
            }
        }
        out.push(ch);
    }
    out.trim().to_owned()
}

fn parse_arrow_range(line: &str) -> Option<(i64, i64)> {
    let arrow = line.find("-->")?;
    if line[arrow + 3..].contains("-->") {
        return None;
    }
    let left = line[..arrow]
        .split_ascii_whitespace()
        .next()
        .unwrap_or("");
    let right = line[arrow + 3..]
        .split_ascii_whitespace()
        .next()
        .unwrap_or("");
    let s = parse_timestamp_ms(left)?;
    let e = parse_timestamp_ms(right)?;
    Some((s, e))
}

/// Parses `HH:MM:SS,mmm`, `HH:MM:SS.mmm`, `MM:SS.mmm`, or ASS `H:MM:SS.CC` timestamps to ms.
pub fn parse_timestamp_ms(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let (time_part, frac_part) = match s.find(['.', ',']) {
        Some(idx) => (&s[..idx], Some(&s[idx + 1..])),
        None => (s, None),
    };
    let mut parts = time_part.split(':');
    let p1 = parts.next()?;
    let p2 = parts.next()?;
    let (hours, minutes, seconds) = match parts.next() {
        Some(p3) => {
            if parts.next().is_some() || p2.len() > 2 || p3.len() != 2 {
                return None;
            }
            (
                p1.parse::<i64>().ok()?,
                p2.parse::<i64>().ok()?,
                p3.parse::<i64>().ok()?,
            )
        }
        None => {
            if p1.len() > 2 || p2.len() != 2 {
                return None;
            }
            (0i64, p1.parse::<i64>().ok()?, p2.parse::<i64>().ok()?)
        }
    };
    let millis = match frac_part {
        None => 0i64,
        Some(f) => {
            if f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let mut m = 0i64;
            for b in f.bytes().take(3) {
                m = m * 10 + i64::from(b - b'0');
            }
            match f.len() {
                1 => m * 100,
                2 => m * 10,
                _ => m,
            }
        }
    };
    Some((hours * 3_600 + minutes * 60 + seconds) * 1_000 + millis)
}

fn append_formatted_like(out: &mut String, ms: i64, has_hours: bool, sep: char) {
    let clamped = ms.max(0);
    let hours = clamped / 3_600_000;
    if has_hours || hours > 0 {
        if hours < 10 {
            out.push('0');
        }
        out.push_str(&hours.to_string());
        out.push(':');
    }
    push_two_digits(out, ((clamped / 60_000) % 60) as u32);
    out.push(':');
    push_two_digits(out, ((clamped / 1_000) % 60) as u32);
    out.push(sep);
    let rem = (clamped % 1_000) as u32;
    out.push((b'0' + (rem / 100) as u8) as char);
    push_two_digits(out, rem % 100);
}

fn append_ass_timestamp(out: &mut String, ms: i64) {
    let centis = (ms.max(0) + 5) / 10;
    out.push_str(&(centis / 360_000).to_string());
    out.push(':');
    push_two_digits(out, ((centis / 6_000) % 60) as u32);
    out.push(':');
    push_two_digits(out, ((centis / 100) % 60) as u32);
    out.push('.');
    push_two_digits(out, (centis % 100) as u32);
}

fn push_two_digits(out: &mut String, value: u32) {
    out.push((b'0' + ((value / 10) % 10) as u8) as char);
    out.push((b'0' + (value % 10) as u8) as char);
}

fn trim_start(text: &str, start: usize, end: usize) -> usize {
    let bytes = text.as_bytes();
    let mut i = start;
    while i < end && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn trim_bounds(text: &str, start: usize, end: usize) -> (usize, usize) {
    let bytes = text.as_bytes();
    let mut s = start;
    while s < end && bytes[s].is_ascii_whitespace() {
        s += 1;
    }
    let mut e = end;
    while e > s && bytes[e - 1].is_ascii_whitespace() {
        e -= 1;
    }
    (s, e)
}
