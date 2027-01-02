//! MP4/MOV `moov` subtitle sample-table parser for AutoSync V2.
//!
//! Walks top-level boxes via 16-byte range reads (handling `size == 1` 64-bit extended sizes
//! and `moov` located at EOF after `mdat`), inspects `mdia/hdlr` first to skip `stbl` completely
//! for video/audio tracks, and validates `entry_count * entry_width <= remaining_box_bytes`
//! BEFORE every table allocation to defeat OOM bombs.

use std::collections::HashSet;
use std::time::Instant;

use crate::range_reader::{BudgetedRangeSource, RangeChunk, RangeSource, TAIL_BYTES};
use crate::types::{AutoSyncError, CueInterval, IndexedEmbeddedTimeline, ReferenceTrack};

const HEADER_SIZE: usize = 8;
const FULL_HEADER_SIZE: usize = 12;
const MP4_BOX_HEADER_BYTES: usize = 16;
const MAX_MP4_TOP_LEVEL_BOXES: usize = 64;
const MAX_MP4_MOOV_BYTES: u64 = 24 * 1024 * 1024;
const MAX_MP4_SAMPLES: usize = 1_000_000;
const MIN_INDEXED_CUES: usize = 8;
const MIN_INDEXED_SPAN_MS: i64 = 30_000;
const DEFAULT_CUE_DURATION_US: i64 = 5_000_000;
const MICROS_PER_SECOND: i64 = 1_000_000;

const TYPE_FTYP: u32 = u32::from_be_bytes(*b"ftyp");
const TYPE_MOOV: u32 = u32::from_be_bytes(*b"moov");
const TYPE_MVHD: u32 = u32::from_be_bytes(*b"mvhd");
const TYPE_MVEX: u32 = u32::from_be_bytes(*b"mvex");
const TYPE_MDAT: u32 = u32::from_be_bytes(*b"mdat");
const TYPE_FREE: u32 = u32::from_be_bytes(*b"free");
const TYPE_SKIP: u32 = u32::from_be_bytes(*b"skip");
const TYPE_WIDE: u32 = u32::from_be_bytes(*b"wide");
const TYPE_PNOT: u32 = u32::from_be_bytes(*b"pnot");
const TYPE_UUID: u32 = u32::from_be_bytes(*b"uuid");
const TYPE_PDIN: u32 = u32::from_be_bytes(*b"pdin");
const TYPE_MOOF: u32 = u32::from_be_bytes(*b"moof");
const TYPE_SIDX: u32 = u32::from_be_bytes(*b"sidx");
const TYPE_STYP: u32 = u32::from_be_bytes(*b"styp");
const TYPE_TRAK: u32 = u32::from_be_bytes(*b"trak");
const TYPE_TKHD: u32 = u32::from_be_bytes(*b"tkhd");
const TYPE_EDTS: u32 = u32::from_be_bytes(*b"edts");
const TYPE_ELST: u32 = u32::from_be_bytes(*b"elst");
const TYPE_MDIA: u32 = u32::from_be_bytes(*b"mdia");
const TYPE_MDHD: u32 = u32::from_be_bytes(*b"mdhd");
const TYPE_HDLR: u32 = u32::from_be_bytes(*b"hdlr");
const TYPE_MINF: u32 = u32::from_be_bytes(*b"minf");
const TYPE_STBL: u32 = u32::from_be_bytes(*b"stbl");
const TYPE_STSD: u32 = u32::from_be_bytes(*b"stsd");
const TYPE_STTS: u32 = u32::from_be_bytes(*b"stts");
const TYPE_CTTS: u32 = u32::from_be_bytes(*b"ctts");
const TYPE_STSS: u32 = u32::from_be_bytes(*b"stss");
const TYPE_STSC: u32 = u32::from_be_bytes(*b"stsc");
const TYPE_STSZ: u32 = u32::from_be_bytes(*b"stsz");
const TYPE_STZ2: u32 = u32::from_be_bytes(*b"stz2");
const TYPE_STCO: u32 = u32::from_be_bytes(*b"stco");
const TYPE_CO64: u32 = u32::from_be_bytes(*b"co64");

const HANDLER_TEXT: u32 = u32::from_be_bytes(*b"text");
const HANDLER_SBTL: u32 = u32::from_be_bytes(*b"sbtl");
const HANDLER_SUBT: u32 = u32::from_be_bytes(*b"subt");
const HANDLER_CLCP: u32 = u32::from_be_bytes(*b"clcp");
const HANDLER_SUBP: u32 = u32::from_be_bytes(*b"subp");

const CODEC_TX3G: u32 = u32::from_be_bytes(*b"tx3g");
const CODEC_WVTT: u32 = u32::from_be_bytes(*b"wvtt");
const CODEC_SBTL: u32 = u32::from_be_bytes(*b"sbtl");
const CODEC_SUBT: u32 = u32::from_be_bytes(*b"subt");
const CODEC_TEXT: u32 = u32::from_be_bytes(*b"text");
const CODEC_STPP: u32 = u32::from_be_bytes(*b"stpp");

/// Supported MP4 subtitle sample entry codecs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mp4SubtitleCodec {
    Tx3g,
    Wvtt,
    Sbtl,
    Subt,
    Text,
    Stpp,
}

impl Mp4SubtitleCodec {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tx3g => "tx3g",
            Self::Wvtt => "wvtt",
            Self::Sbtl => "sbtl",
            Self::Subt => "subt",
            Self::Text => "text",
            Self::Stpp => "stpp",
        }
    }

    fn is_empty_sample(self, sample_size: u32) -> bool {
        match self {
            Self::Tx3g => sample_size <= 2,
            Self::Wvtt => sample_size <= 8,
            Self::Sbtl | Self::Subt | Self::Text | Self::Stpp => sample_size == 0,
        }
    }
}

/// Extracted sample timing table for a single MP4 subtitle track.
#[derive(Debug, Clone)]
pub struct Mp4SubtitleSampleTable {
    pub track_id: u32,
    pub codec: Mp4SubtitleCodec,
    pub language: Option<String>,
    pub timestamps_us: Vec<i64>,
    pub sizes: Vec<u32>,
    pub duration_us: i64,
}

/// Parsed subtitle index from one complete `moov` box.
#[derive(Debug, Clone)]
pub struct Mp4SubtitleIndex {
    pub has_text_tracks: bool,
    pub tables: Vec<Mp4SubtitleSampleTable>,
}

/// Loads MP4 subtitle reference tracks over a seekable `BudgetedRangeSource`.
pub async fn load_mp4_index_from_probe<S: RangeSource>(
    source: &BudgetedRangeSource<S>,
    initial: &RangeChunk,
    started: Instant,
) -> Result<Option<IndexedEmbeddedTimeline>, AutoSyncError> {
    let total_length = initial.total_length.or_else(|| source.pinned_total_length());
    let Some(moov_loc) = find_mp4_moov(source, initial, total_length).await? else {
        return Ok(None);
    };
    if moov_loc.size == 0 || moov_loc.size > MAX_MP4_MOOV_BYTES {
        return Ok(None);
    }
    let moov_size = usize::try_from(moov_loc.size)
        .map_err(|_| AutoSyncError::AllocationRejected("moov exceeds addressable size".to_owned()))?;
    let moov_end = moov_loc
        .position
        .checked_add(moov_loc.size)
        .ok_or_else(|| AutoSyncError::InvalidContainer("moov end overflow".to_owned()))?;

    let moov_bytes = if let Some(ref prefetched) = moov_loc.prefetched
        && prefetched.len() >= moov_size
    {
        prefetched[..moov_size].to_vec()
    } else if moov_end <= initial.bytes.len() as u64 {
        let s = moov_loc.position as usize;
        initial.bytes[s..s + moov_size].to_vec()
    } else if let Some(mut prefetched) = moov_loc.prefetched
        && !prefetched.is_empty()
    {
        let rem = moov_size - prefetched.len();
        if rem as u64 > source.remaining_bytes() {
            return Err(AutoSyncError::BudgetExceeded(
                "moov remainder exceeds download budget".to_owned(),
            ));
        }
        let mut cursor = moov_loc.position + prefetched.len() as u64;
        while prefetched.len() < moov_size {
            let want = moov_size - prefetched.len();
            let chunk = source.fetch_range(cursor, want).await?;
            if chunk.bytes.is_empty() {
                return Err(AutoSyncError::InvalidContainer("truncated moov read".to_owned()));
            }
            let take = chunk.bytes.len().min(want);
            prefetched.extend_from_slice(&chunk.bytes[..take]);
            cursor += take as u64;
        }
        prefetched
    } else {
        if moov_size as u64 > source.remaining_bytes() {
            return Err(AutoSyncError::BudgetExceeded(
                "moov exceeds download budget".to_owned(),
            ));
        }
        let mut buf = Vec::with_capacity(moov_size);
        let mut cursor = moov_loc.position;
        while buf.len() < moov_size {
            let want = moov_size - buf.len();
            let chunk = source.fetch_range(cursor, want).await?;
            if chunk.bytes.is_empty() {
                return Err(AutoSyncError::InvalidContainer("truncated moov read".to_owned()));
            }
            let take = chunk.bytes.len().min(want);
            buf.extend_from_slice(&chunk.bytes[..take]);
            cursor += take as u64;
        }
        buf
    };

    let index = parse_moov_subtitle_tables(&moov_bytes)?;
    let (bytes_downloaded, range_requests) = source.stats();
    if !index.has_text_tracks {
        return Ok(Some(IndexedEmbeddedTimeline {
            tracks: Vec::new(),
            source: "mp4-no-text-tracks".to_owned(),
            bytes_downloaded,
            range_requests,
            load_ms: started.elapsed().as_millis() as u64,
            no_subtitle_tracks: true,
        }));
    }
    let tracks: Vec<ReferenceTrack> = index
        .tables
        .iter()
        .filter_map(build_reference_track)
        .collect();
    if tracks.is_empty() {
        return Ok(None);
    }
    Ok(Some(IndexedEmbeddedTimeline {
        tracks,
        source: "mp4-sample-table".to_owned(),
        bytes_downloaded,
        range_requests,
        load_ms: started.elapsed().as_millis() as u64,
        no_subtitle_tracks: false,
    }))
}

struct MoovLocation {
    position: u64,
    size: u64,
    prefetched: Option<Vec<u8>>,
}

async fn find_mp4_moov<S: RangeSource>(
    source: &BudgetedRangeSource<S>,
    initial: &RangeChunk,
    total_length: Option<u64>,
) -> Result<Option<MoovLocation>, AutoSyncError> {
    let mut pos = 0u64;
    let mut first_box = true;
    let mut tail_start = u64::MAX;
    let mut tail_bytes: Option<Vec<u8>> = None;

    for _ in 0..MAX_MP4_TOP_LEVEL_BOXES {
        if let Some(total) = total_length
            && pos >= total
        {
            return Ok(None);
        }
        let in_initial = pos
            .checked_add(MP4_BOX_HEADER_BYTES as u64)
            .is_some_and(|e| e <= initial.bytes.len() as u64);
        let in_tail = tail_bytes.as_ref().is_some_and(|tb| {
            pos >= tail_start && {
                let off = pos - tail_start;
                off.checked_add(MP4_BOX_HEADER_BYTES as u64)
                    .is_some_and(|e| e <= tb.len() as u64)
                    || total_length.is_some_and(|tot| {
                        tail_start + tb.len() as u64 >= tot
                            && off.checked_add(HEADER_SIZE as u64).is_some_and(|e| e <= tb.len() as u64)
                    })
            }
        });

        let (buf_slice, offset) = if in_initial {
            (initial.bytes.as_slice(), pos as usize)
        } else if in_tail {
            (tail_bytes.as_deref().unwrap(), (pos - tail_start) as usize)
        } else {
            let rem_eof = total_length.and_then(|t| t.checked_sub(pos)).filter(|&v| v > 0);
            let req_len = match rem_eof {
                Some(rem) if rem <= TAIL_BYTES as u64 && rem <= source.remaining_bytes() => {
                    rem as usize
                }
                _ => MP4_BOX_HEADER_BYTES.min(rem_eof.unwrap_or(MP4_BOX_HEADER_BYTES as u64) as usize),
            };
            if req_len < HEADER_SIZE {
                return Ok(None);
            }
            let fetched = source.fetch_range(pos, req_len).await?;
            if fetched.bytes.len() > MP4_BOX_HEADER_BYTES {
                tail_start = pos;
                tail_bytes = Some(fetched.bytes);
                (tail_bytes.as_deref().unwrap(), 0usize)
            } else {
                let extends = rem_eof.unwrap_or(u64::MAX);
                let Some((box_type, box_size)) = read_top_box_header(&fetched.bytes, 0, extends)
                else {
                    return Ok(None);
                };
                if first_box {
                    if !is_plausible_top_level(box_type) {
                        return Ok(None);
                    }
                    first_box = false;
                }
                if box_type == TYPE_MOOV {
                    return Ok(Some(MoovLocation {
                        position: pos,
                        size: box_size,
                        prefetched: None,
                    }));
                }
                if box_size == 0 {
                    return Ok(None);
                }
                pos = match pos.checked_add(box_size) {
                    Some(next) => next,
                    None => return Ok(None),
                };
                continue;
            }
        };

        let extends = total_length
            .and_then(|t| t.checked_sub(pos))
            .unwrap_or(u64::MAX);
        let Some((box_type, box_size)) = read_top_box_header(buf_slice, offset, extends) else {
            return Ok(None);
        };
        if first_box {
            if !is_plausible_top_level(box_type) {
                return Ok(None);
            }
            first_box = false;
        }
        if box_type == TYPE_MOOV {
            let prefetched = tail_bytes.as_ref().and_then(|tb| {
                if pos >= tail_start && pos - tail_start < tb.len() as u64 {
                    let off = (pos - tail_start) as usize;
                    let take = box_size.min((tb.len() - off) as u64) as usize;
                    Some(tb[off..off + take].to_vec())
                } else {
                    None
                }
            });
            return Ok(Some(MoovLocation {
                position: pos,
                size: box_size,
                prefetched,
            }));
        }
        if box_size == 0 {
            return Ok(None);
        }
        pos = match pos.checked_add(box_size) {
            Some(next) => next,
            None => return Ok(None),
        };
    }
    Ok(None)
}

fn read_top_box_header(bytes: &[u8], offset: usize, extends_to_eof: u64) -> Option<(u32, u64)> {
    if offset.checked_add(HEADER_SIZE)? > bytes.len() {
        return None;
    }
    let size32 = u32::from_be_bytes(bytes[offset..offset + 4].try_into().ok()?);
    let box_type = u32::from_be_bytes(bytes[offset + 4..offset + 8].try_into().ok()?);
    let (size, header_size) = match size32 {
        0 => (extends_to_eof, HEADER_SIZE as u64),
        1 => {
            if offset.checked_add(MP4_BOX_HEADER_BYTES)? > bytes.len() {
                return None;
            }
            let ext = u64::from_be_bytes(bytes[offset + 8..offset + 16].try_into().ok()?);
            if ext & (1u64 << 63) != 0 {
                return None;
            }
            (ext, MP4_BOX_HEADER_BYTES as u64)
        }
        n => (u64::from(n), HEADER_SIZE as u64),
    };
    if size < header_size {
        return None;
    }
    Some((box_type, size))
}

fn is_plausible_top_level(t: u32) -> bool {
    matches!(
        t,
        TYPE_FTYP
            | TYPE_MOOV
            | TYPE_MDAT
            | TYPE_FREE
            | TYPE_SKIP
            | TYPE_WIDE
            | TYPE_PNOT
            | TYPE_UUID
            | TYPE_PDIN
            | TYPE_MOOF
            | TYPE_SIDX
            | TYPE_STYP
    )
}

#[derive(Debug, Clone, Copy)]
struct Mp4Box {
    box_type: u32,
    start: usize,
    end: usize,
    header_size: usize,
}

impl Mp4Box {
    fn data_start(self) -> usize {
        self.start + self.header_size
    }
}

/// Parses all non-fragmented subtitle/text tracks from a complete `moov` box.
/// Video and audio tracks are skipped immediately after checking `mdia/hdlr`.
pub fn parse_moov_subtitle_tables(moov: &[u8]) -> Result<Mp4SubtitleIndex, AutoSyncError> {
    let root = read_box_at(moov, 0, moov.len())
        .ok_or_else(|| AutoSyncError::InvalidContainer("invalid moov box".to_owned()))?;
    if root.box_type != TYPE_MOOV || root.end != moov.len() {
        return Err(AutoSyncError::InvalidContainer("box is not a complete moov".to_owned()));
    }
    let root_children = children(moov, root)?;
    if root_children.iter().any(|b| b.box_type == TYPE_MVEX) {
        return Err(AutoSyncError::InvalidContainer("fragmented MP4 (mvex) unsupported".to_owned()));
    }
    let mvhd = root_children.iter().copied().find(|b| b.box_type == TYPE_MVHD);
    let mut tables = Vec::new();
    let mut has_text_tracks = false;

    for trak in root_children.into_iter().filter(|b| b.box_type == TYPE_TRAK) {
        // Check mdia/hdlr BEFORE descending into minf/stbl so video/audio stbl tables are never parsed.
        let Some(mdia) = text_track_mdia(moov, trak) else {
            continue;
        };
        has_text_tracks = true;
        let mvhd_box = mvhd
            .ok_or_else(|| AutoSyncError::InvalidContainer("moov missing mvhd".to_owned()))?;
        if let Some(table) = parse_text_track(moov, trak, mdia, mvhd_box)? {
            tables.push(table);
        }
    }

    Ok(Mp4SubtitleIndex {
        has_text_tracks,
        tables,
    })
}

fn text_track_mdia(bytes: &[u8], trak: Mp4Box) -> Option<Mp4Box> {
    let mdia = find_child(bytes, trak, TYPE_MDIA).ok().flatten()?;
    let hdlr = find_child(bytes, mdia, TYPE_HDLR).ok().flatten()?;
    let mut r = BoxReader::new(bytes, hdlr);
    r.skip((FULL_HEADER_SIZE - HEADER_SIZE) + 4).ok()?;
    let handler = r.read_u32().ok()?;
    matches!(
        handler,
        HANDLER_TEXT | HANDLER_SBTL | HANDLER_SUBT | HANDLER_CLCP | HANDLER_SUBP
    )
    .then_some(mdia)
}

fn parse_text_track(
    bytes: &[u8],
    trak: Mp4Box,
    mdia: Mp4Box,
    mvhd: Mp4Box,
) -> Result<Option<Mp4SubtitleSampleTable>, AutoSyncError> {
    let tkhd = find_child(bytes, trak, TYPE_TKHD)?
        .ok_or_else(|| AutoSyncError::InvalidContainer("trak missing tkhd".to_owned()))?;
    let track_id = parse_tkhd_track_id(bytes, tkhd)?;
    let movie_timescale = parse_mvhd_timescale(bytes, mvhd)?;
    if movie_timescale == 0 {
        return Err(AutoSyncError::InvalidContainer("mvhd timescale is 0".to_owned()));
    }
    let mdhd_box = find_child(bytes, mdia, TYPE_MDHD)?
        .ok_or_else(|| AutoSyncError::InvalidContainer("mdia missing mdhd".to_owned()))?;
    let (timescale, language) = parse_mdhd(bytes, mdhd_box)?;
    if timescale == 0 {
        return Err(AutoSyncError::InvalidContainer("mdhd timescale is 0".to_owned()));
    }
    let minf = find_child(bytes, mdia, TYPE_MINF)?
        .ok_or_else(|| AutoSyncError::InvalidContainer("mdia missing minf".to_owned()))?;
    let stbl = find_child(bytes, minf, TYPE_STBL)?
        .ok_or_else(|| AutoSyncError::InvalidContainer("minf missing stbl".to_owned()))?;
    let stsd = find_child(bytes, stbl, TYPE_STSD)?
        .ok_or_else(|| AutoSyncError::InvalidContainer("stbl missing stsd".to_owned()))?;
    let Some(codec) = parse_stsd_codec(bytes, stsd)? else {
        return Ok(None);
    };
    let edits = match find_child(bytes, trak, TYPE_EDTS)? {
        Some(edts) => match find_child(bytes, edts, TYPE_ELST)? {
            Some(elst) => Some(parse_elst(bytes, elst)?),
            None => None,
        },
        None => None,
    };
    let meta = TrackStblMeta {
        track_id,
        codec,
        timescale,
        language,
        movie_timescale,
        edits: edits.as_ref(),
    };
    Ok(Some(parse_stbl(bytes, stbl, meta)?))
}

fn parse_tkhd_track_id(bytes: &[u8], tkhd: Mp4Box) -> Result<u32, AutoSyncError> {
    let mut r = BoxReader::new(bytes, tkhd);
    let version = r.read_u32()? >> 24;
    r.skip(if version == 0 { 8 } else { 16 })?;
    r.read_u32()
}

fn parse_mvhd_timescale(bytes: &[u8], mvhd: Mp4Box) -> Result<u64, AutoSyncError> {
    let mut r = BoxReader::new(bytes, mvhd);
    let version = r.read_u32()? >> 24;
    r.skip(if version == 0 { 8 } else { 16 })?;
    Ok(u64::from(r.read_u32()?))
}

fn parse_mdhd(bytes: &[u8], mdhd: Mp4Box) -> Result<(u64, Option<String>), AutoSyncError> {
    let mut r = BoxReader::new(bytes, mdhd);
    let version = r.read_u32()? >> 24;
    r.skip(if version == 0 { 8 } else { 16 })?;
    let timescale = u64::from(r.read_u32()?);
    r.skip(if version == 0 { 4 } else { 8 })?;
    let code = r.read_u16()?;
    let c0 = (((code >> 10) & 0x1F) + 0x60) as u8;
    let c1 = (((code >> 5) & 0x1F) + 0x60) as u8;
    let c2 = ((code & 0x1F) + 0x60) as u8;
    let lang = if [c0, c1, c2].iter().all(|c| c.is_ascii_lowercase()) {
        Some(String::from_utf8_lossy(&[c0, c1, c2]).into_owned())
    } else {
        None
    };
    Ok((timescale, lang))
}

fn parse_stsd_codec(bytes: &[u8], stsd: Mp4Box) -> Result<Option<Mp4SubtitleCodec>, AutoSyncError> {
    let mut r = BoxReader::new(bytes, stsd);
    r.skip(FULL_HEADER_SIZE - HEADER_SIZE)?;
    let entry_count = r.read_u32()? as usize;
    check_table_bounds(entry_count, 8, r.remaining(), "stsd")?;
    let mut last_codec = None;
    for _ in 0..entry_count {
        let entry_start = r.pos;
        let entry_size = r.read_u32()? as usize;
        if entry_size < 8 {
            return Err(AutoSyncError::InvalidContainer("stsd entry size < 8".to_owned()));
        }
        let entry_type = r.read_u32()?;
        last_codec = match entry_type {
            CODEC_TX3G => Some(Mp4SubtitleCodec::Tx3g),
            CODEC_WVTT => Some(Mp4SubtitleCodec::Wvtt),
            CODEC_SBTL => Some(Mp4SubtitleCodec::Sbtl),
            CODEC_SUBT => Some(Mp4SubtitleCodec::Subt),
            CODEC_TEXT => Some(Mp4SubtitleCodec::Text),
            CODEC_STPP => Some(Mp4SubtitleCodec::Stpp),
            _ => last_codec,
        };
        let next = entry_start
            .checked_add(entry_size)
            .filter(|&e| e <= r.end)
            .ok_or_else(|| AutoSyncError::InvalidContainer("stsd entry overrun".to_owned()))?;
        r.pos = next;
    }
    Ok(last_codec)
}

struct EditList {
    durations: Vec<i64>,
    media_times: Vec<i64>,
}

fn parse_elst(bytes: &[u8], elst: Mp4Box) -> Result<EditList, AutoSyncError> {
    let mut r = BoxReader::new(bytes, elst);
    let version = r.read_u32()? >> 24;
    let entry_count = r.read_u32()? as usize;
    let entry_width = if version == 1 { 20 } else { 12 };
    check_table_bounds(entry_count, entry_width, r.remaining(), "elst")?;
    let mut durations = Vec::with_capacity(entry_count);
    let mut media_times = Vec::with_capacity(entry_count);
    for _ in 0..entry_count {
        let raw_dur = if version == 1 {
            r.read_u64()?
        } else {
            u64::from(r.read_u32()?)
        };
        let dur = i64::try_from(raw_dur).map_err(|_| {
            AutoSyncError::InvalidContainer("elst segment_duration exceeds i64::MAX".to_owned())
        })?;
        let mt = if version == 1 {
            r.read_i64()?
        } else {
            i64::from(r.read_i32()?)
        };
        if mt < -1 {
            return Err(AutoSyncError::InvalidContainer(
                "elst media_time must be >= -1".to_owned(),
            ));
        }
        let rate_int = r.read_i16()?;
        if rate_int != 1 {
            return Err(AutoSyncError::InvalidContainer("unsupported elst media rate".to_owned()));
        }
        r.skip(2)?;
        durations.push(dur);
        media_times.push(mt);
    }
    Ok(EditList {
        durations,
        media_times,
    })
}

fn check_table_bounds(
    entry_count: usize,
    entry_width: usize,
    remaining_bytes: usize,
    table_name: &str,
) -> Result<(), AutoSyncError> {
    let needed = entry_count.checked_mul(entry_width).ok_or_else(|| {
        AutoSyncError::AllocationRejected(format!("{table_name} entry_count * width overflow"))
    })?;
    if needed > remaining_bytes {
        return Err(AutoSyncError::AllocationRejected(format!(
            "{table_name} needs {needed} bytes for {entry_count} entries, box has {remaining_bytes}"
        )));
    }
    Ok(())
}

struct TrackStblMeta<'a> {
    track_id: u32,
    codec: Mp4SubtitleCodec,
    timescale: u64,
    language: Option<String>,
    movie_timescale: u64,
    edits: Option<&'a EditList>,
}

fn parse_stbl(
    bytes: &[u8],
    stbl: Mp4Box,
    meta: TrackStblMeta<'_>,
) -> Result<Mp4SubtitleSampleTable, AutoSyncError> {
    let TrackStblMeta {
        track_id,
        codec,
        timescale,
        language,
        movie_timescale,
        edits,
    } = meta;
    let sizes_vec = if let Some(stsz) = find_child(bytes, stbl, TYPE_STSZ)? {
        parse_stsz(bytes, stsz)?
    } else if let Some(stz2) = find_child(bytes, stbl, TYPE_STZ2)? {
        parse_stz2(bytes, stz2)?
    } else {
        return Err(AutoSyncError::InvalidContainer("stbl missing stsz/stz2".to_owned()));
    };
    let sample_count = sizes_vec.len();
    if sample_count == 0 {
        return Ok(Mp4SubtitleSampleTable {
            track_id,
            codec,
            language,
            timestamps_us: Vec::new(),
            sizes: Vec::new(),
            duration_us: 0,
        });
    }

    let stco_box = find_child(bytes, stbl, TYPE_STCO)?;
    let co64_box = if stco_box.is_none() {
        find_child(bytes, stbl, TYPE_CO64)?
    } else {
        None
    };
    let chunk_count = if let Some(stco) = stco_box {
        let mut r = BoxReader::new(bytes, stco);
        r.skip(FULL_HEADER_SIZE - HEADER_SIZE)?;
        let n = r.read_u32()? as usize;
        check_table_bounds(n, 4, r.remaining(), "stco")?;
        n
    } else if let Some(co64) = co64_box {
        let mut r = BoxReader::new(bytes, co64);
        r.skip(FULL_HEADER_SIZE - HEADER_SIZE)?;
        let n = r.read_u32()? as usize;
        check_table_bounds(n, 8, r.remaining(), "co64")?;
        n
    } else {
        return Err(AutoSyncError::InvalidContainer("stbl missing stco/co64".to_owned()));
    };

    let stsc_box = find_child(bytes, stbl, TYPE_STSC)?
        .ok_or_else(|| AutoSyncError::InvalidContainer("stbl missing stsc".to_owned()))?;
    let stsc_entries = parse_stsc(bytes, stsc_box)?;

    let stts_box = find_child(bytes, stbl, TYPE_STTS)?
        .ok_or_else(|| AutoSyncError::InvalidContainer("stbl missing stts".to_owned()))?;
    let stts_entries = parse_stts(bytes, stts_box)?;

    let ctts_entries = match find_child(bytes, stbl, TYPE_CTTS)? {
        Some(ctts) => Some(parse_ctts(bytes, ctts)?),
        None => None,
    };
    let stss_sync = match find_child(bytes, stbl, TYPE_STSS)? {
        Some(stss) => parse_stss(bytes, stss)?,
        None => None,
    };

    let chunk_capacity = count_chunk_samples(&stsc_entries, chunk_count);
    let actual_count = sample_count.min(chunk_capacity);
    if actual_count > MAX_MP4_SAMPLES {
        return Err(AutoSyncError::AllocationRejected(format!(
            "expanded sample count {actual_count} exceeds cap {MAX_MP4_SAMPLES}"
        )));
    }

    let mut timestamps = Vec::with_capacity(actual_count);
    let mut sizes = Vec::with_capacity(actual_count);
    let mut keyframes = Vec::with_capacity(actual_count);

    let mut stts_idx = 0usize;
    let mut stts_rem = stts_entries[0].0;
    let mut stts_delta = stts_entries[0].1;
    let mut ctts_idx = 0usize;
    let mut ctts_rem = 0u32;
    let mut ctts_off = 0i32;
    let mut sync_pos = 0usize;
    let mut pts_units = 0i64;

    for (i, &sz) in sizes_vec.iter().take(actual_count).enumerate() {
        if let Some(ref ctts) = ctts_entries {
            while ctts_rem == 0 && ctts_idx < ctts.len() {
                ctts_rem = ctts[ctts_idx].0;
                ctts_off = ctts[ctts_idx].1;
                ctts_idx += 1;
            }
            if ctts_rem > 0 {
                ctts_rem -= 1;
            }
        }
        timestamps.push(pts_units.saturating_add(i64::from(ctts_off)));
        sizes.push(sz);

        let is_key = match stss_sync {
            None => true,
            Some(ref sync) => {
                if let Some(&next) = sync.get(sync_pos)
                    && next == i + 1
                {
                    sync_pos += 1;
                    true
                } else {
                    false
                }
            }
        };
        keyframes.push(is_key);

        pts_units = pts_units.saturating_add(i64::from(stts_delta));
        if stts_rem > 0 {
            stts_rem -= 1;
        }
        while stts_rem == 0 && stts_idx + 1 < stts_entries.len() {
            stts_idx += 1;
            stts_rem = stts_entries[stts_idx].0;
            stts_delta = stts_entries[stts_idx].1;
        }
    }

    let duration_units = pts_units.saturating_add(i64::from(ctts_off));
    let mut duration_us = scale_large_timestamp(duration_units, MICROS_PER_SECOND, timescale as i64);

    if let Some(elst) = edits {
        if elst.durations.len() == 1 && elst.durations[0] == 0 {
            let shift = elst.media_times[0];
            for ts in &mut timestamps {
                *ts = scale_large_timestamp(ts.saturating_sub(shift), MICROS_PER_SECOND, timescale as i64);
            }
            duration_us = scale_large_timestamp(
                duration_units.saturating_sub(shift),
                MICROS_PER_SECOND,
                timescale as i64,
            );
            return Ok(Mp4SubtitleSampleTable {
                track_id,
                codec,
                language,
                timestamps_us: timestamps,
                sizes,
                duration_us,
            });
        }
        let mut ranges = Vec::with_capacity(elst.durations.len());
        let mut total_edited = 0usize;
        for (&dur, &mt) in elst.durations.iter().zip(elst.media_times.iter()) {
            if mt == -1 || timestamps.is_empty() {
                ranges.push((0usize, 0usize));
                continue;
            }
            let edit_dur = scale_large_timestamp(dur, timescale as i64, movie_timescale as i64);
            let mut s = binary_search_floor(&timestamps, mt);
            let e = binary_search_ceil(&timestamps, mt.saturating_add(edit_dur));
            let init_s = s;
            while s > 0 && !keyframes[s] {
                s -= 1;
            }
            if !keyframes[s] {
                s = init_s;
                while s < e && !keyframes[s] {
                    s += 1;
                }
            }
            let span = e.saturating_sub(s);
            total_edited = total_edited.checked_add(span).ok_or_else(|| {
                AutoSyncError::AllocationRejected("elst expanded count overflow".to_owned())
            })?;
            if total_edited > MAX_MP4_SAMPLES {
                return Err(AutoSyncError::AllocationRejected(format!(
                    "elst expanded count {total_edited} exceeds cap {MAX_MP4_SAMPLES}"
                )));
            }
            ranges.push((s, e));
        }

        let mut edited_ts = Vec::with_capacity(total_edited);
        let mut edited_sz = Vec::with_capacity(total_edited);
        let mut pts = 0i64;
        for (idx, (s, e)) in ranges.into_iter().enumerate() {
            let mt = elst.media_times[idx];
            let pts_us = scale_large_timestamp(pts, MICROS_PER_SECOND, movie_timescale as i64);
            for j in s..e {
                let rel = scale_large_timestamp(
                    timestamps[j].saturating_sub(mt),
                    MICROS_PER_SECOND,
                    timescale as i64,
                );
                edited_ts.push(pts_us.saturating_add(rel));
                edited_sz.push(sizes[j]);
            }
            pts = pts.saturating_add(elst.durations[idx]);
        }
        duration_us = scale_large_timestamp(pts, MICROS_PER_SECOND, movie_timescale as i64);
        return Ok(Mp4SubtitleSampleTable {
            track_id,
            codec,
            language,
            timestamps_us: edited_ts,
            sizes: edited_sz,
            duration_us,
        });
    }

    for ts in &mut timestamps {
        *ts = scale_large_timestamp(*ts, MICROS_PER_SECOND, timescale as i64);
    }
    Ok(Mp4SubtitleSampleTable {
        track_id,
        codec,
        language,
        timestamps_us: timestamps,
        sizes,
        duration_us,
    })
}

fn parse_stsz(bytes: &[u8], stsz: Mp4Box) -> Result<Vec<u32>, AutoSyncError> {
    let mut r = BoxReader::new(bytes, stsz);
    r.skip(FULL_HEADER_SIZE - HEADER_SIZE)?;
    let fixed_size = r.read_u32()?;
    let sample_count = r.read_u32()? as usize;
    if sample_count > MAX_MP4_SAMPLES {
        return Err(AutoSyncError::AllocationRejected(format!(
            "stsz sample_count {sample_count} exceeds cap {MAX_MP4_SAMPLES}"
        )));
    }
    if fixed_size != 0 {
        return Ok(vec![fixed_size; sample_count]);
    }
    check_table_bounds(sample_count, 4, r.remaining(), "stsz")?;
    let mut out = Vec::with_capacity(sample_count);
    for _ in 0..sample_count {
        out.push(r.read_u32()?);
    }
    Ok(out)
}

fn parse_stz2(bytes: &[u8], stz2: Mp4Box) -> Result<Vec<u32>, AutoSyncError> {
    let mut r = BoxReader::new(bytes, stz2);
    r.skip(FULL_HEADER_SIZE - HEADER_SIZE)?;
    let field_size = (r.read_u32()? & 0xFF) as usize;
    let sample_count = r.read_u32()? as usize;
    if sample_count > MAX_MP4_SAMPLES {
        return Err(AutoSyncError::AllocationRejected(format!(
            "stz2 sample_count {sample_count} exceeds cap {MAX_MP4_SAMPLES}"
        )));
    }
    let needed_bytes = match field_size {
        4 => sample_count.div_ceil(2),
        8 => sample_count,
        16 => sample_count.checked_mul(2).ok_or_else(|| {
            AutoSyncError::AllocationRejected("stz2 overflow".to_owned())
        })?,
        other => {
            return Err(AutoSyncError::InvalidContainer(format!(
                "invalid stz2 field_size {other}"
            )));
        }
    };
    if needed_bytes > r.remaining() {
        return Err(AutoSyncError::AllocationRejected(format!(
            "stz2 needs {needed_bytes} bytes, box has {}",
            r.remaining()
        )));
    }
    let mut out = Vec::with_capacity(sample_count);
    let mut cur = 0u8;
    for i in 0..sample_count {
        let val = match field_size {
            8 => u32::from(r.read_u8()?),
            16 => u32::from(r.read_u16()?),
            4 => {
                if i % 2 == 0 {
                    cur = r.read_u8()?;
                    u32::from((cur & 0xF0) >> 4)
                } else {
                    u32::from(cur & 0x0F)
                }
            }
            _ => unreachable!(),
        };
        out.push(val);
    }
    Ok(out)
}

fn parse_stsc(bytes: &[u8], stsc: Mp4Box) -> Result<Vec<(u32, u32)>, AutoSyncError> {
    let mut r = BoxReader::new(bytes, stsc);
    r.skip(FULL_HEADER_SIZE - HEADER_SIZE)?;
    let count = r.read_u32()? as usize;
    if count == 0 {
        return Err(AutoSyncError::InvalidContainer("empty stsc".to_owned()));
    }
    check_table_bounds(count, 12, r.remaining(), "stsc")?;
    let mut out = Vec::with_capacity(count);
    for idx in 0..count {
        let first_chunk = r.read_u32()?;
        let samples_per_chunk = r.read_u32()?;
        r.skip(4)?; // sample_description_index
        if idx == 0 && first_chunk != 1 {
            return Err(AutoSyncError::InvalidContainer("stsc first_chunk != 1".to_owned()));
        }
        out.push((first_chunk, samples_per_chunk));
    }
    Ok(out)
}

fn count_chunk_samples(stsc: &[(u32, u32)], chunk_count: usize) -> usize {
    let mut total = 0usize;
    for (i, &(first_chunk, per_chunk)) in stsc.iter().enumerate() {
        let start = (first_chunk.saturating_sub(1) as usize).min(chunk_count);
        let end = stsc
            .get(i + 1)
            .map(|&(next, _)| (next.saturating_sub(1) as usize).min(chunk_count))
            .unwrap_or(chunk_count);
        if end > start {
            total = total.saturating_add((end - start).saturating_mul(per_chunk as usize));
        }
    }
    total
}

fn parse_stts(bytes: &[u8], stts: Mp4Box) -> Result<Vec<(u32, i32)>, AutoSyncError> {
    let mut r = BoxReader::new(bytes, stts);
    r.skip(FULL_HEADER_SIZE - HEADER_SIZE)?;
    let count = r.read_u32()? as usize;
    if count == 0 {
        return Err(AutoSyncError::InvalidContainer("empty stts".to_owned()));
    }
    check_table_bounds(count, 8, r.remaining(), "stts")?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let sample_count = r.read_u32()?;
        let delta = r.read_i32()?;
        out.push((sample_count, delta));
    }
    Ok(out)
}

fn parse_ctts(bytes: &[u8], ctts: Mp4Box) -> Result<Vec<(u32, i32)>, AutoSyncError> {
    let mut r = BoxReader::new(bytes, ctts);
    r.skip(FULL_HEADER_SIZE - HEADER_SIZE)?;
    let count = r.read_u32()? as usize;
    check_table_bounds(count, 8, r.remaining(), "ctts")?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let sample_count = r.read_u32()?;
        let offset = r.read_i32()?;
        out.push((sample_count, offset));
    }
    Ok(out)
}

fn parse_stss(bytes: &[u8], stss: Mp4Box) -> Result<Option<Vec<usize>>, AutoSyncError> {
    let mut r = BoxReader::new(bytes, stss);
    r.skip(FULL_HEADER_SIZE - HEADER_SIZE)?;
    let count = r.read_u32()? as usize;
    if count == 0 {
        return Ok(None);
    }
    check_table_bounds(count, 4, r.remaining(), "stss")?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(r.read_u32()? as usize);
    }
    Ok(Some(out))
}

fn build_reference_track(table: &Mp4SubtitleSampleTable) -> Option<ReferenceTrack> {
    let mut cues = Vec::with_capacity(table.timestamps_us.len());
    for (i, &start_us) in table.timestamps_us.iter().enumerate() {
        if table.codec.is_empty_sample(table.sizes[i]) || start_us < 0 {
            continue;
        }
        let next_us = table
            .timestamps_us
            .get(i + 1)
            .copied()
            .unwrap_or(table.duration_us);
        let end_us = if next_us <= start_us {
            start_us.saturating_add(DEFAULT_CUE_DURATION_US)
        } else {
            next_us
        };
        let start_ms = start_us / 1_000;
        let end_ms = (end_us / 1_000).max(start_ms + 1);
        cues.push(CueInterval::new(start_ms, end_ms, ""));
    }
    cues.sort_by_key(|c| c.start_ms);
    cues.dedup_by_key(|c| c.start_ms);
    if cues.len() < MIN_INDEXED_CUES {
        return None;
    }
    if cues.last().unwrap().start_ms - cues.first().unwrap().start_ms < MIN_INDEXED_SPAN_MS {
        return None;
    }
    let label = format!(
        "{} [Full]",
        table.language.as_deref().unwrap_or("Subtitle")
    );
    Some(ReferenceTrack {
        key: format!("mp4-samples:{}", table.track_id),
        language: table.language.clone(),
        label,
        codec_id: Some(table.codec.as_str().to_owned()),
        forced: false,
        hearing_impaired: false,
        visual_impaired: false,
        commentary: false,
        cues,
        estimated_end_starts_ms: HashSet::new(),
    })
}

fn read_box_at(bytes: &[u8], offset: usize, limit: usize) -> Option<Mp4Box> {
    if offset.checked_add(HEADER_SIZE)? > limit || limit > bytes.len() {
        return None;
    }
    let size32 = u32::from_be_bytes(bytes[offset..offset + 4].try_into().ok()?);
    let box_type = u32::from_be_bytes(bytes[offset + 4..offset + 8].try_into().ok()?);
    let (size, header_size) = match size32 {
        0 => ((limit - offset) as u64, HEADER_SIZE),
        1 => {
            if offset.checked_add(16)? > limit {
                return None;
            }
            let ext = u64::from_be_bytes(bytes[offset + 8..offset + 16].try_into().ok()?);
            (ext, 16)
        }
        n => (u64::from(n), HEADER_SIZE),
    };
    if size < header_size as u64 {
        return None;
    }
    let end = (offset as u64).checked_add(size)?;
    if end > limit as u64 {
        return None;
    }
    Some(Mp4Box {
        box_type,
        start: offset,
        end: end as usize,
        header_size,
    })
}

fn children(bytes: &[u8], parent: Mp4Box) -> Result<Vec<Mp4Box>, AutoSyncError> {
    let mut out = Vec::new();
    let mut pos = parent.data_start();
    while pos < parent.end {
        let b = read_box_at(bytes, pos, parent.end)
            .ok_or_else(|| AutoSyncError::InvalidContainer("malformed child MP4 box".to_owned()))?;
        out.push(b);
        pos = b.end;
    }
    Ok(out)
}

fn find_child(bytes: &[u8], parent: Mp4Box, target: u32) -> Result<Option<Mp4Box>, AutoSyncError> {
    Ok(children(bytes, parent)?.into_iter().find(|b| b.box_type == target))
}

struct BoxReader<'a> {
    bytes: &'a [u8],
    pos: usize,
    end: usize,
}

impl<'a> BoxReader<'a> {
    fn new(bytes: &'a [u8], b: Mp4Box) -> Self {
        Self {
            bytes,
            pos: b.data_start(),
            end: b.end,
        }
    }

    fn remaining(&self) -> usize {
        self.end.saturating_sub(self.pos)
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], AutoSyncError> {
        let next = self
            .pos
            .checked_add(n)
            .filter(|&e| e <= self.end)
            .ok_or_else(|| AutoSyncError::InvalidContainer("MP4 box overrun".to_owned()))?;
        let slice = &self.bytes[self.pos..next];
        self.pos = next;
        Ok(slice)
    }

    fn skip(&mut self, n: usize) -> Result<(), AutoSyncError> {
        self.take(n).map(|_| ())
    }

    fn read_u8(&mut self) -> Result<u8, AutoSyncError> {
        Ok(self.take(1)?[0])
    }

    fn read_u16(&mut self) -> Result<u16, AutoSyncError> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }

    fn read_i16(&mut self) -> Result<i16, AutoSyncError> {
        Ok(i16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }

    fn read_u32(&mut self) -> Result<u32, AutoSyncError> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn read_i32(&mut self) -> Result<i32, AutoSyncError> {
        Ok(i32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn read_u64(&mut self) -> Result<u64, AutoSyncError> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn read_i64(&mut self) -> Result<i64, AutoSyncError> {
        Ok(i64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }
}

fn scale_large_timestamp(value: i64, mul: i64, div: i64) -> i64 {
    if value == 0 || mul == 0 || div == 0 {
        return 0;
    }
    let prod = (value as i128) * (mul as i128);
    (prod / (div as i128)).clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

fn binary_search_floor(arr: &[i64], value: i64) -> usize {
    let mut idx = match arr.binary_search(&value) {
        Ok(i) => {
            let mut k = i;
            while k > 0 && arr[k - 1] == value {
                k -= 1;
            }
            k
        }
        Err(ins) => ins.saturating_sub(1),
    };
    if idx >= arr.len() {
        idx = arr.len().saturating_sub(1);
    }
    idx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn box_reader_handles_extended_size_mvhd() {
        // Build a 16-byte extended-size `mvhd` box (version 0, timescale = 1000).
        let mut box_bytes = Vec::new();
        let total_size: u64 = 16 + 20;
        box_bytes.extend_from_slice(&1u32.to_be_bytes());
        box_bytes.extend_from_slice(b"mvhd");
        box_bytes.extend_from_slice(&total_size.to_be_bytes());
        box_bytes.extend_from_slice(&0u32.to_be_bytes()); // version + flags
        box_bytes.extend_from_slice(&0u32.to_be_bytes()); // creation_time
        box_bytes.extend_from_slice(&0u32.to_be_bytes()); // modification_time
        box_bytes.extend_from_slice(&1000u32.to_be_bytes()); // timescale
        box_bytes.extend_from_slice(&0u32.to_be_bytes()); // duration

        let mvhd = read_box_at(&box_bytes, 0, box_bytes.len()).expect("parse extended mvhd");
        assert_eq!(mvhd.header_size, 16);
        assert_eq!(parse_mvhd_timescale(&box_bytes, mvhd).unwrap(), 1000);
    }

    fn build_elst_v1(entries: &[(u64, i64)]) -> Vec<u8> {
        let payload_len = 8 + entries.len() * 20;
        let total = (8 + payload_len) as u32;
        let mut buf = Vec::with_capacity(total as usize);
        buf.extend_from_slice(&total.to_be_bytes());
        buf.extend_from_slice(b"elst");
        buf.extend_from_slice(&0x0100_0000u32.to_be_bytes()); // version 1, flags 0
        buf.extend_from_slice(&(entries.len() as u32).to_be_bytes());
        for &(dur, mt) in entries {
            buf.extend_from_slice(&dur.to_be_bytes());
            buf.extend_from_slice(&mt.to_be_bytes());
            buf.extend_from_slice(&1i16.to_be_bytes()); // media_rate_integer
            buf.extend_from_slice(&0u16.to_be_bytes()); // media_rate_fraction
        }
        buf
    }

    #[test]
    fn parse_elst_rejects_overflowing_durations_and_invalid_negative_media_times() {
        for bad_dur in [u64::MAX, 0x8000_0000_0000_0000u64] {
            let bytes = build_elst_v1(&[(bad_dur, 0)]);
            let elst = read_box_at(&bytes, 0, bytes.len()).unwrap();
            assert!(
                parse_elst(&bytes, elst).is_err(),
                "must reject v1 elst segment_duration={bad_dur:#x}"
            );
        }

        let bad_mt = build_elst_v1(&[(1000, -2)]);
        let elst = read_box_at(&bad_mt, 0, bad_mt.len()).unwrap();
        assert!(parse_elst(&bad_mt, elst).is_err());

        let valid = build_elst_v1(&[(500, -1), (i64::MAX as u64, 0)]);
        let elst = read_box_at(&valid, 0, valid.len()).unwrap();
        let parsed = parse_elst(&valid, elst).expect("valid v1 elst must parse");
        assert_eq!(parsed.durations, vec![500, i64::MAX]);
        assert_eq!(parsed.media_times, vec![-1, 0]);
    }
}

fn binary_search_ceil(arr: &[i64], value: i64) -> usize {
    match arr.binary_search(&value) {
        Ok(i) => {
            let mut k = i;
            while k + 1 < arr.len() && arr[k + 1] == value {
                k += 1;
            }
            k
        }
        Err(ins) => ins,
    }
}
