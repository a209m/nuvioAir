//! Matroska / WebM EBML container parser for AutoSync V2.
//!
//! Enforces strict VINT decoding (width `<= 8`, overflow-safe unknown-size sentinel),
//! `SeekHead` chain limits (`MAX_SEEK_HEAD_HOPS = 4` + visited `HashSet<u64>`),
//! subtitle `ContentEncodings` zlib decompression capped strictly at `1 MiB`,
//! and PGS display/clear cue pairing.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::time::Instant;

use flate2::read::ZlibDecoder;
use nuvio_streams::subtitles::SubtitleCharsetDetector;

use crate::range_reader::{BudgetedRangeSource, HEAD_BYTES, RangeChunk, RangeSource, TAIL_BYTES};
use crate::types::{AutoSyncError, CueInterval, IndexedEmbeddedTimeline, ReferenceTrack};

pub const MAX_SEEK_HEAD_HOPS: usize = 4;
pub const MAX_DECOMPRESSED_SUBTITLE_BYTES: usize = 1024 * 1024;
const MAX_SEEK_HEAD_BYTES: usize = 2 * 1024 * 1024;
const MAX_INFO_BYTES: usize = 512 * 1024;
const MAX_TRACKS_BYTES: usize = 4 * 1024 * 1024;
const MAX_CUES_BYTES: usize = 8 * 1024 * 1024;
const HEADER_PROBE_BYTES: usize = 64;
const METADATA_PROBE_BYTES: usize = 16 * 1024;
const CUES_FALLBACK_PROBE_BYTES: usize = 128 * 1024;
const MAX_CUES_DIRECT_FETCH_BYTES: usize = 2 * 1024 * 1024;
const DEFAULT_TIMESTAMP_SCALE_NS: u64 = 1_000_000;
const LAST_MKV_CUE_ESTIMATED_MS: i64 = 2_000;
const MAX_MKV_INTER_CUE_ESTIMATED_MS: i64 = 4_000;
const PGS_SILENCE_BOUNDARY_MS: i64 = 10_000;
const PGS_MIN_DISPLAY_MS: i64 = 150;
const PGS_MAX_DISPLAY_MS: i64 = 10_000;
const PGS_MIN_EXPLICIT_DIALOGUE_MS: i64 = 400;
const MIN_INDEXED_CUES: usize = 8;
const MIN_INDEXED_SPAN_MS: i64 = 30_000;
const TRACK_TYPE_SUBTITLE: u64 = 17;

const ID_EBML: u64 = 0x1A45_DFA3;
const ID_SEGMENT: u64 = 0x1853_8067;
const ID_SEEK_HEAD: u64 = 0x114D_9B74;
const ID_INFO: u64 = 0x1549_A966;
const ID_TRACKS: u64 = 0x1654_AE6B;
const ID_CUES: u64 = 0x1C53_BB6B;
const ID_CLUSTER: u64 = 0x1F43_B675;

const ID_SEEK: u64 = 0x4DBB;
const ID_SEEK_ID: u64 = 0x53AB;
const ID_SEEK_POSITION: u64 = 0x53AC;

const ID_TIMESTAMP_SCALE: u64 = 0x2AD7_B1;

const ID_TRACK_ENTRY: u64 = 0xAE;
const ID_TRACK_NUMBER: u64 = 0xD7;
const ID_TRACK_TYPE: u64 = 0x83;
const ID_FLAG_DEFAULT: u64 = 0x88;
const ID_FLAG_FORCED: u64 = 0x55AA;
const ID_FLAG_HEARING_IMPAIRED: u64 = 0x55AB;
const ID_FLAG_VISUAL_IMPAIRED: u64 = 0x55AC;
const ID_FLAG_TEXT_DESCRIPTIONS: u64 = 0x55AD;
const ID_FLAG_COMMENTARY: u64 = 0x55AF;
const ID_NAME: u64 = 0x536E;
const ID_LANGUAGE: u64 = 0x22B5_9C;
const ID_LANGUAGE_IETF: u64 = 0x22B5_9D;
const ID_CODEC_ID: u64 = 0x86;
const ID_CONTENT_ENCODINGS: u64 = 0x6D80;
const ID_CONTENT_ENCODING: u64 = 0x6240;
const ID_CONTENT_ENCODING_TYPE: u64 = 0x5033;
const ID_CONTENT_COMPRESSION: u64 = 0x5034;
const ID_CONTENT_COMP_ALGO: u64 = 0x4254;
const ID_CONTENT_COMP_SETTINGS: u64 = 0x4255;

const ID_CUE_POINT: u64 = 0xBB;
const ID_CUE_TIME: u64 = 0xB3;
const ID_CUE_TRACK_POSITIONS: u64 = 0xB7;
const ID_CUE_TRACK: u64 = 0xF7;
const ID_CUE_DURATION: u64 = 0xB2;

const ID_TIMESTAMP: u64 = 0xE7;
const ID_SIMPLE_BLOCK: u64 = 0xA3;
const ID_BLOCK_GROUP: u64 = 0xA0;
const ID_BLOCK: u64 = 0xA1;
const ID_BLOCK_DURATION: u64 = 0x9B;

const MATROSKA_PGS_CODEC_ID: &str = "S_HDMV/PGS";

/// Compression configured on a Matroska subtitle track via `ContentEncodings`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MkvCompression {
    Zlib,
    HeaderStripping(Vec<u8>),
    Unsupported(u64),
}

/// Parsed Matroska subtitle track metadata.
#[derive(Debug, Clone)]
pub struct MkvSubtitleTrack {
    pub number: u64,
    pub name: Option<String>,
    pub language: Option<String>,
    pub language_ietf: Option<String>,
    pub codec_id: Option<String>,
    pub is_default: bool,
    pub forced: bool,
    pub hearing_impaired: bool,
    pub visual_impaired: bool,
    pub text_descriptions: bool,
    pub commentary: bool,
    pub compression: Option<MkvCompression>,
}

/// Decoded subtitle block extracted from a Matroska Cluster.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MkvSubtitleBlock {
    pub track_number: u64,
    pub cue: CueInterval,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EbmlElement {
    pub id: u64,
    /// `None` represents the EBML unknown-size sentinel (all data bits set to 1).
    pub size: Option<u64>,
    pub header_start: usize,
    pub data_start: usize,
}

impl EbmlElement {
    pub fn header_size(self) -> usize {
        self.data_start.saturating_sub(self.header_start)
    }

    pub fn end_within(self, limit: usize) -> Option<usize> {
        let content_size = self.size?;
        let end = (self.data_start as u64).checked_add(content_size)?;
        usize::try_from(end).ok().filter(|&e| e <= limit)
    }
}

/// Strict EBML VINT length decoder. Rejects `0x00` (width > 8 bytes).
pub fn vint_length(first_byte: u8) -> Option<usize> {
    if first_byte == 0 {
        return None;
    }
    let len = first_byte.leading_zeros() as usize + 1;
    (1..=8).contains(&len).then_some(len)
}

/// Reads an EBML element header (ID + VINT size) strictly rejecting width `> 8` and overflow.
pub fn read_ebml_element(bytes: &[u8], offset: usize, limit: usize) -> Option<EbmlElement> {
    if offset >= limit || limit > bytes.len() {
        return None;
    }
    let id_len = vint_length(*bytes.get(offset)?)?;
    if id_len > 4 || offset.checked_add(id_len)? >= limit {
        return None;
    }
    let mut id = 0u64;
    for &b in bytes.get(offset..offset.checked_add(id_len)?)? {
        id = (id << 8) | u64::from(b);
    }

    let size_off = offset.checked_add(id_len)?;
    let size_len = vint_length(*bytes.get(size_off)?)?;
    let size_end = size_off.checked_add(size_len)?;
    if size_len > 8 || size_end > limit {
        return None;
    }
    let marker_mask = 1u8.checked_shl((8 - size_len) as u32).unwrap_or(0);
    let first_data_mask = if size_len == 8 { 0u8 } else { marker_mask - 1 };
    let mut value = u64::from(*bytes.get(size_off)? & first_data_mask);
    for &b in bytes.get(size_off.checked_add(1)?..size_end)? {
        value = (value << 8) | u64::from(b);
    }
    // 7 * 8 = 56 < 64, so this shift never overflows u64.
    let unknown_sentinel = (1u64 << (7 * size_len)) - 1;
    let size = (value != unknown_sentinel).then_some(value);
    Some(EbmlElement {
        id,
        size,
        header_start: offset,
        data_start: size_end,
    })
}

/// Returns `true` if `bytes` begins with a valid EBML header and Matroska/WebM `Segment`.
pub fn has_ebml_segment(bytes: &[u8]) -> bool {
    find_segment(bytes).is_some()
}

/// Decompresses a Matroska subtitle block payload with a strict 1 MiB output cap.
pub fn decompress_subtitle_payload(
    payload: &[u8],
    compression: Option<&MkvCompression>,
) -> Result<Vec<u8>, AutoSyncError> {
    match compression {
        None => Ok(payload.to_vec()),
        Some(MkvCompression::HeaderStripping(prefix)) => {
            let total = prefix.len().saturating_add(payload.len());
            if total > MAX_DECOMPRESSED_SUBTITLE_BYTES {
                return Err(AutoSyncError::DecompressionLimit {
                    limit_bytes: MAX_DECOMPRESSED_SUBTITLE_BYTES,
                });
            }
            let mut out = Vec::with_capacity(total);
            out.extend_from_slice(prefix);
            out.extend_from_slice(payload);
            Ok(out)
        }
        Some(MkvCompression::Zlib) => {
            let decoder = ZlibDecoder::new(payload);
            let mut out = Vec::new();
            decoder
                .take((MAX_DECOMPRESSED_SUBTITLE_BYTES as u64) + 1)
                .read_to_end(&mut out)
                .map_err(|e| AutoSyncError::InvalidContainer(format!("zlib subtitle decode failed: {e}")))?;
            if out.len() > MAX_DECOMPRESSED_SUBTITLE_BYTES {
                return Err(AutoSyncError::DecompressionLimit {
                    limit_bytes: MAX_DECOMPRESSED_SUBTITLE_BYTES,
                });
            }
            Ok(out)
        }
        Some(MkvCompression::Unsupported(algo)) => Err(AutoSyncError::InvalidContainer(format!(
            "unsupported MKV ContentCompAlgo {algo}"
        ))),
    }
}

/// Loads MKV/WebM subtitle reference timelines from a seekable `BudgetedRangeSource`.
pub async fn load_mkv_index_from_probe<S: RangeSource>(
    source: &BudgetedRangeSource<S>,
    initial: &RangeChunk,
    started: Instant,
) -> Result<Option<IndexedEmbeddedTimeline>, AutoSyncError> {
    let segment = match find_segment(&initial.bytes) {
        Some(seg) => seg,
        None => return Ok(None),
    };
    let segment_data_start = segment.data_start as u64;
    let total_length = initial.total_length.or_else(|| source.pinned_total_length());
    let direct_positions = find_initial_top_level_positions(&initial.bytes, segment);

    let mut resolved: HashMap<u64, u64> = direct_positions.clone();
    let mut seek_queue: VecDeque<u64> = VecDeque::new();
    if let Some(&pos) = direct_positions.get(&ID_SEEK_HEAD) {
        seek_queue.push_back(pos);
    }
    let mut visited: HashSet<u64> = HashSet::new();
    let mut hops = 0usize;

    while let Some(seek_pos) = seek_queue.pop_front() {
        if !visited.insert(seek_pos) {
            continue;
        }
        if hops >= MAX_SEEK_HEAD_HOPS {
            return Err(AutoSyncError::SeekHeadLimit {
                max_hops: MAX_SEEK_HEAD_HOPS,
            });
        }
        hops += 1;

        let seek_bytes = match extract_from_initial(
            &initial.bytes,
            seek_pos,
            ID_SEEK_HEAD,
            MAX_SEEK_HEAD_BYTES,
        ) {
            Some(b) => b,
            None => match fetch_element_at(
                source,
                seek_pos,
                ID_SEEK_HEAD,
                MAX_SEEK_HEAD_BYTES,
                total_length,
            )
            .await?
            {
                Some(b) => b,
                None => continue,
            },
        };

        for (target_id, rel_pos) in parse_seek_head(&seek_bytes) {
            let Some(abs_pos) = segment_data_start.checked_add(rel_pos) else {
                return Err(AutoSyncError::InvalidContainer("SeekPosition overflow".to_owned()));
            };
            resolved.entry(target_id).or_insert(abs_pos);
            if target_id == ID_SEEK_HEAD && !visited.contains(&abs_pos) {
                seek_queue.push_back(abs_pos);
            }
        }
    }

    let info_pos = resolved.get(&ID_INFO).copied();
    let timestamp_scale_ns = if let Some(pos) = info_pos {
        let bytes = match extract_from_initial(&initial.bytes, pos, ID_INFO, MAX_INFO_BYTES) {
            Some(b) => Some(b),
            None => fetch_element_at(source, pos, ID_INFO, MAX_INFO_BYTES, total_length).await?,
        };
        bytes
            .as_deref()
            .map(parse_timestamp_scale_ns)
            .unwrap_or(DEFAULT_TIMESTAMP_SCALE_NS)
    } else {
        DEFAULT_TIMESTAMP_SCALE_NS
    };

    let Some(tracks_pos) = resolved.get(&ID_TRACKS).copied() else {
        return Ok(None);
    };
    let tracks_bytes = match extract_from_initial(
        &initial.bytes,
        tracks_pos,
        ID_TRACKS,
        MAX_TRACKS_BYTES,
    ) {
        Some(b) => b,
        None => match fetch_element_at(source, tracks_pos, ID_TRACKS, MAX_TRACKS_BYTES, total_length)
            .await?
        {
            Some(b) => b,
            None => return Ok(None),
        },
    };
    let subtitle_tracks = parse_subtitle_tracks(&tracks_bytes);
    if subtitle_tracks.is_empty() {
        let (bytes_downloaded, range_requests) = source.stats();
        return Ok(Some(IndexedEmbeddedTimeline {
            tracks: Vec::new(),
            source: "matroska-no-subtitle-tracks".to_owned(),
            bytes_downloaded,
            range_requests,
            load_ms: started.elapsed().as_millis() as u64,
            no_subtitle_tracks: true,
        }));
    }

    let cues_map = if let Some(cues_pos) = resolved.get(&ID_CUES).copied() {
        let cues_bytes = match extract_from_initial(&initial.bytes, cues_pos, ID_CUES, MAX_CUES_BYTES)
        {
            Some(b) => Some(b),
            None => fetch_element_at(source, cues_pos, ID_CUES, MAX_CUES_BYTES, total_length).await?,
        };
        cues_bytes.map(|b| parse_subtitle_cue_timelines(&b, &subtitle_tracks, timestamp_scale_ns))
    } else {
        None
    };

    let parsed_cues = match cues_map {
        Some(map) if map.values().any(|t| !t.0.is_empty()) => map,
        _ => match find_cues_near_eof(source, total_length, &subtitle_tracks, timestamp_scale_ns).await?
        {
            Some(map) => map,
            None => {
                let (bytes_downloaded, range_requests) = source.stats();
                return Ok(Some(IndexedEmbeddedTimeline {
                    tracks: Vec::new(),
                    source: "matroska-cues-no-subtitle-entries".to_owned(),
                    bytes_downloaded,
                    range_requests,
                    load_ms: started.elapsed().as_millis() as u64,
                    no_subtitle_tracks: false,
                }));
            }
        },
    };

    let mut reference_tracks = Vec::new();
    for track in &subtitle_tracks {
        let Some((cues, estimated_end_starts_ms)) = parsed_cues.get(&track.number) else {
            continue;
        };
        if cues.len() < MIN_INDEXED_CUES {
            continue;
        }
        let span = cues
            .last()
            .unwrap()
            .start_ms
            .saturating_sub(cues.first().unwrap().start_ms);
        if span < MIN_INDEXED_SPAN_MS {
            continue;
        }
        let label = track
            .name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| fallback_track_label(track));
        let language = track
            .language_ietf
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| track.language.as_deref().filter(|s| !s.trim().is_empty()))
            .map(str::to_owned);
        reference_tracks.push(ReferenceTrack {
            key: format!("mkv-cues:{}", track.number),
            language,
            label,
            codec_id: track.codec_id.clone(),
            forced: track.forced,
            hearing_impaired: track.hearing_impaired,
            visual_impaired: track.visual_impaired || track.text_descriptions,
            commentary: track.commentary,
            cues: cues.clone(),
            estimated_end_starts_ms: estimated_end_starts_ms.clone(),
        });
    }

    if reference_tracks.is_empty() {
        return Ok(None);
    }
    let (bytes_downloaded, range_requests) = source.stats();
    Ok(Some(IndexedEmbeddedTimeline {
        tracks: reference_tracks,
        source: "matroska-cues".to_owned(),
        bytes_downloaded,
        range_requests,
        load_ms: started.elapsed().as_millis() as u64,
        no_subtitle_tracks: false,
    }))
}

/// Extracts and decompresses subtitle blocks from a raw EBML `Cluster` element.
pub fn extract_subtitle_blocks_from_cluster(
    cluster_bytes: &[u8],
    subtitle_tracks: &[MkvSubtitleTrack],
    timestamp_scale_ns: u64,
) -> Result<Vec<MkvSubtitleBlock>, AutoSyncError> {
    let root = read_ebml_element(cluster_bytes, 0, cluster_bytes.len())
        .ok_or_else(|| AutoSyncError::InvalidContainer("invalid Cluster element".to_owned()))?;
    if root.id != ID_CLUSTER {
        return Err(AutoSyncError::InvalidContainer("element is not a Cluster".to_owned()));
    }
    let root_end = root.end_within(cluster_bytes.len()).unwrap_or(cluster_bytes.len());
    let track_map: HashMap<u64, &MkvSubtitleTrack> =
        subtitle_tracks.iter().map(|t| (t.number, t)).collect();
    let mut cluster_ts_ticks = 0u64;
    let mut blocks = Vec::new();

    let mut pos = root.data_start;
    while pos < root_end {
        let Some(child) = read_ebml_element(cluster_bytes, pos, root_end) else {
            break;
        };
        let Some(child_end) = child.end_within(root_end) else {
            break;
        };
        match child.id {
            ID_TIMESTAMP => {
                if let Some(ts) = read_unsigned(cluster_bytes, child) {
                    cluster_ts_ticks = ts;
                }
            }
            ID_SIMPLE_BLOCK => {
                if let Some(raw_block) = cluster_bytes.get(child.data_start..child_end)
                    && let Some(block) = decode_block(
                        raw_block,
                        cluster_ts_ticks,
                        None,
                        timestamp_scale_ns,
                        &track_map,
                    )?
                {
                    blocks.push(block);
                }
            }
            ID_BLOCK_GROUP => {
                let mut block_slice: Option<&[u8]> = None;
                let mut block_dur_ticks: Option<u64> = None;
                let mut gpos = child.data_start;
                while gpos < child_end {
                    let Some(gchild) = read_ebml_element(cluster_bytes, gpos, child_end) else {
                        break;
                    };
                    let Some(gend) = gchild.end_within(child_end) else {
                        break;
                    };
                    match gchild.id {
                        ID_BLOCK => block_slice = cluster_bytes.get(gchild.data_start..gend),
                        ID_BLOCK_DURATION => block_dur_ticks = read_unsigned(cluster_bytes, gchild),
                        _ => {}
                    }
                    if gend <= gpos {
                        break;
                    }
                    gpos = gend;
                }
                if let Some(raw_block) = block_slice
                    && let Some(block) = decode_block(
                        raw_block,
                        cluster_ts_ticks,
                        block_dur_ticks,
                        timestamp_scale_ns,
                        &track_map,
                    )?
                {
                    blocks.push(block);
                }
            }
            _ => {}
        }
        if child_end <= pos {
            break;
        }
        pos = child_end;
    }

    Ok(blocks)
}

fn decode_block(
    raw: &[u8],
    cluster_ts_ticks: u64,
    duration_ticks: Option<u64>,
    timestamp_scale_ns: u64,
    tracks: &HashMap<u64, &MkvSubtitleTrack>,
) -> Result<Option<MkvSubtitleBlock>, AutoSyncError> {
    let Some(&first) = raw.first() else {
        return Ok(None);
    };
    let track_vint_len = match vint_length(first) {
        Some(l) if l <= 8 && l.checked_add(3).is_some_and(|n| n <= raw.len()) => l,
        _ => return Ok(None),
    };
    let mask = if track_vint_len == 8 {
        0u8
    } else {
        (1u8 << (8 - track_vint_len)) - 1
    };
    let mut track_num = u64::from(first & mask);
    let Some(track_tail) = raw.get(1..track_vint_len) else {
        return Ok(None);
    };
    for &b in track_tail {
        track_num = (track_num << 8) | u64::from(b);
    }
    let Some(&track) = tracks.get(&track_num) else {
        return Ok(None);
    };
    let Some(rel_bytes) = raw.get(track_vint_len..track_vint_len.checked_add(2).unwrap_or(raw.len()))
    else {
        return Ok(None);
    };
    if rel_bytes.len() != 2 {
        return Ok(None);
    }
    let rel_ticks = i16::from_be_bytes([rel_bytes[0], rel_bytes[1]]) as i64;
    let Some(payload) = raw.get(track_vint_len.saturating_add(3)..) else {
        return Ok(None);
    };
    let decompressed = decompress_subtitle_payload(payload, track.compression.as_ref())?;
    let abs_ticks = (i128::from(cluster_ts_ticks) + i128::from(rel_ticks))
        .clamp(0, i128::from(u64::MAX)) as u64;
    let start_ms = ticks_to_ms(abs_ticks, timestamp_scale_ns)
        .unwrap_or(0)
        .min(i64::MAX as u64) as i64;
    let dur_ms = duration_ticks
        .and_then(|d| ticks_to_ms(d, timestamp_scale_ns))
        .unwrap_or(LAST_MKV_CUE_ESTIMATED_MS as u64)
        .max(1)
        .min(i64::MAX as u64) as i64;
    let text = SubtitleCharsetDetector::decode(&decompressed, track.language.as_deref());
    Ok(Some(MkvSubtitleBlock {
        track_number: track_num,
        cue: CueInterval::new(start_ms, start_ms.saturating_add(dur_ms), text),
    }))
}

pub fn parse_subtitle_tracks(tracks_element: &[u8]) -> Vec<MkvSubtitleTrack> {
    let Some(root) = read_ebml_element(tracks_element, 0, tracks_element.len()) else {
        return Vec::new();
    };
    if root.id != ID_TRACKS {
        return Vec::new();
    }
    let Some(root_end) = root.end_within(tracks_element.len()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for_each_child(tracks_element, root.data_start, root_end, |entry| {
        if entry.id != ID_TRACK_ENTRY {
            return;
        }
        let Some(entry_end) = entry.end_within(root_end) else {
            return;
        };
        let mut number: Option<u64> = None;
        let mut track_type: Option<u64> = None;
        let mut name = None;
        let mut language = None;
        let mut language_ietf = None;
        let mut codec_id = None;
        let mut is_default = true;
        let mut forced = false;
        let mut hearing_impaired = false;
        let mut visual_impaired = false;
        let mut text_descriptions = false;
        let mut commentary = false;
        let mut compression = None;

        for_each_child(tracks_element, entry.data_start, entry_end, |child| {
            match child.id {
                ID_TRACK_NUMBER => number = read_unsigned(tracks_element, child),
                ID_TRACK_TYPE => track_type = read_unsigned(tracks_element, child),
                ID_NAME => name = read_utf8(tracks_element, child),
                ID_LANGUAGE => language = read_utf8(tracks_element, child),
                ID_LANGUAGE_IETF => language_ietf = read_utf8(tracks_element, child),
                ID_CODEC_ID => codec_id = read_utf8(tracks_element, child),
                ID_FLAG_DEFAULT => is_default = read_unsigned(tracks_element, child) != Some(0),
                ID_FLAG_FORCED => forced = read_unsigned(tracks_element, child) == Some(1),
                ID_FLAG_HEARING_IMPAIRED => {
                    hearing_impaired = read_unsigned(tracks_element, child) == Some(1)
                }
                ID_FLAG_VISUAL_IMPAIRED => {
                    visual_impaired = read_unsigned(tracks_element, child) == Some(1)
                }
                ID_FLAG_TEXT_DESCRIPTIONS => {
                    text_descriptions = read_unsigned(tracks_element, child) == Some(1)
                }
                ID_FLAG_COMMENTARY => {
                    commentary = read_unsigned(tracks_element, child) == Some(1)
                }
                ID_CONTENT_ENCODINGS => {
                    if let Some(end) = child.end_within(entry_end) {
                        compression = parse_content_encodings(tracks_element, child.data_start, end);
                    }
                }
                _ => {}
            }
        });

        if let Some(num) = number
            && track_type == Some(TRACK_TYPE_SUBTITLE)
        {
            out.push(MkvSubtitleTrack {
                number: num,
                name,
                language,
                language_ietf,
                codec_id,
                is_default,
                forced,
                hearing_impaired,
                visual_impaired,
                text_descriptions,
                commentary,
                compression,
            });
        }
    });
    out
}

fn parse_content_encodings(bytes: &[u8], start: usize, end: usize) -> Option<MkvCompression> {
    let mut result = None;
    for_each_child(bytes, start, end, |enc| {
        if enc.id != ID_CONTENT_ENCODING || result.is_some() {
            return;
        }
        let Some(enc_end) = enc.end_within(end) else {
            return;
        };
        let mut enc_type = 0u64;
        let mut comp_algo: Option<u64> = None;
        let mut comp_settings: Vec<u8> = Vec::new();
        let mut has_compression = false;

        for_each_child(bytes, enc.data_start, enc_end, |child| match child.id {
            ID_CONTENT_ENCODING_TYPE => {
                if let Some(v) = read_unsigned(bytes, child) {
                    enc_type = v;
                }
            }
            ID_CONTENT_COMPRESSION => {
                has_compression = true;
                if let Some(cend) = child.end_within(enc_end) {
                    for_each_child(bytes, child.data_start, cend, |c| match c.id {
                        ID_CONTENT_COMP_ALGO => comp_algo = read_unsigned(bytes, c),
                        ID_CONTENT_COMP_SETTINGS => {
                            if let Some(send) = c.end_within(cend)
                                && let Some(slice) = bytes.get(c.data_start..send)
                            {
                                comp_settings = slice.to_vec();
                            }
                        }
                        _ => {}
                    });
                }
            }
            _ => {}
        });

        if enc_type == 0 && has_compression {
            result = Some(match comp_algo.unwrap_or(0) {
                0 => MkvCompression::Zlib,
                3 => MkvCompression::HeaderStripping(comp_settings),
                other => MkvCompression::Unsupported(other),
            });
        }
    });
    result
}

pub fn parse_seek_head(bytes: &[u8]) -> Vec<(u64, u64)> {
    let Some(root) = read_ebml_element(bytes, 0, bytes.len()) else {
        return Vec::new();
    };
    if root.id != ID_SEEK_HEAD {
        return Vec::new();
    }
    let Some(root_end) = root.end_within(bytes.len()) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for_each_child(bytes, root.data_start, root_end, |seek| {
        if seek.id != ID_SEEK {
            return;
        }
        let Some(seek_end) = seek.end_within(root_end) else {
            return;
        };
        let mut target_id = None;
        let mut position = None;
        for_each_child(bytes, seek.data_start, seek_end, |child| match child.id {
            ID_SEEK_ID => target_id = read_binary_id(bytes, child),
            ID_SEEK_POSITION => position = read_unsigned(bytes, child),
            _ => {}
        });
        if let (Some(id), Some(pos)) = (target_id, position) {
            entries.push((id, pos));
        }
    });
    entries
}

pub fn parse_timestamp_scale_ns(bytes: &[u8]) -> u64 {
    let Some(root) = read_ebml_element(bytes, 0, bytes.len()) else {
        return DEFAULT_TIMESTAMP_SCALE_NS;
    };
    if root.id != ID_INFO {
        return DEFAULT_TIMESTAMP_SCALE_NS;
    }
    let Some(root_end) = root.end_within(bytes.len()) else {
        return DEFAULT_TIMESTAMP_SCALE_NS;
    };
    let mut scale = DEFAULT_TIMESTAMP_SCALE_NS;
    for_each_child(bytes, root.data_start, root_end, |child| {
        if child.id == ID_TIMESTAMP_SCALE
            && let Some(val) = read_unsigned(bytes, child)
            && val > 0
        {
            scale = val;
        }
    });
    scale
}

pub fn parse_subtitle_cue_timelines(
    cues_bytes: &[u8],
    subtitle_tracks: &[MkvSubtitleTrack],
    timestamp_scale_ns: u64,
) -> HashMap<u64, (Vec<CueInterval>, HashSet<i64>)> {
    let Some(root) = read_ebml_element(cues_bytes, 0, cues_bytes.len()) else {
        return HashMap::new();
    };
    if root.id != ID_CUES {
        return HashMap::new();
    }
    let Some(root_end) = root.end_within(cues_bytes.len()) else {
        return HashMap::new();
    };
    let track_meta: HashMap<u64, &MkvSubtitleTrack> =
        subtitle_tracks.iter().map(|t| (t.number, t)).collect();
    let mut raw_points: HashMap<u64, Vec<(i64, i64)>> = HashMap::new();

    for_each_child(cues_bytes, root.data_start, root_end, |cp| {
        if cp.id != ID_CUE_POINT {
            return;
        }
        let Some(cp_end) = cp.end_within(root_end) else {
            return;
        };
        let mut cue_time_ms: Option<i64> = None;
        let mut positions: Vec<(u64, i64)> = Vec::new();
        for_each_child(cues_bytes, cp.data_start, cp_end, |child| match child.id {
            ID_CUE_TIME => {
                if let Some(ticks) = read_unsigned(cues_bytes, child) {
                    cue_time_ms =
                        ticks_to_ms(ticks, timestamp_scale_ns).map(|v| v.min(i64::MAX as u64) as i64);
                }
            }
            ID_CUE_TRACK_POSITIONS => {
                if let Some(tp_end) = child.end_within(cp_end) {
                    let mut trk = None;
                    let mut dur_ticks = 0u64;
                    for_each_child(cues_bytes, child.data_start, tp_end, |tp| match tp.id {
                        ID_CUE_TRACK => trk = read_unsigned(cues_bytes, tp),
                        ID_CUE_DURATION => {
                            if let Some(v) = read_unsigned(cues_bytes, tp) {
                                dur_ticks = v;
                            }
                        }
                        _ => {}
                    });
                    if let Some(t) = trk
                        && track_meta.contains_key(&t)
                    {
                        let dur_ms = if dur_ticks > 0 {
                            ticks_to_ms(dur_ticks, timestamp_scale_ns)
                                .unwrap_or(0)
                                .min(i64::MAX as u64) as i64
                        } else {
                            0
                        };
                        positions.push((t, dur_ms));
                    }
                }
            }
            _ => {}
        });
        if let Some(start_ms) = cue_time_ms {
            for (trk, dur_ms) in positions {
                raw_points.entry(trk).or_default().push((start_ms, dur_ms));
            }
        }
    });

    let mut out = HashMap::with_capacity(raw_points.len());
    for (trk, mut pts) in raw_points {
        pts.sort_by_key(|p| p.0);
        pts.dedup_by_key(|p| p.0);
        let is_pgs = track_meta
            .get(&trk)
            .and_then(|t| t.codec_id.as_deref())
            .is_some_and(|c| c.eq_ignore_ascii_case(MATROSKA_PGS_CODEC_ID));
        let timeline = if is_pgs {
            build_pgs_timeline(&pts)
        } else {
            build_default_timeline(&pts)
        };
        out.insert(trk, timeline);
    }
    out
}

fn build_default_timeline(pts: &[(i64, i64)]) -> (Vec<CueInterval>, HashSet<i64>) {
    let mut cues = Vec::with_capacity(pts.len());
    let mut estimated = HashSet::new();
    for (i, &(start_ms, explicit_dur)) in pts.iter().enumerate() {
        let dur_ms = if explicit_dur > 0 {
            explicit_dur
        } else {
            estimated.insert(start_ms);
            if let Some(&(next_start, _)) = pts.get(i + 1)
                && next_start > start_ms
            {
                next_start
                    .saturating_sub(start_ms)
                    .clamp(1, MAX_MKV_INTER_CUE_ESTIMATED_MS)
            } else {
                LAST_MKV_CUE_ESTIMATED_MS
            }
        };
        cues.push(CueInterval::new(start_ms, start_ms.saturating_add(dur_ms), ""));
    }
    (cues, estimated)
}

fn build_pgs_timeline(pts: &[(i64, i64)]) -> (Vec<CueInterval>, HashSet<i64>) {
    if pts.len() < 2 {
        return (Vec::new(), HashSet::new());
    }
    let explicit_count = pts
        .iter()
        .filter(|&&(_, d)| d >= PGS_MIN_EXPLICIT_DIALOGUE_MS)
        .count();
    if explicit_count.saturating_mul(4) >= pts.len().saturating_mul(3) {
        return build_default_timeline(pts);
    }
    let mut cues = Vec::with_capacity(pts.len() / 2 + 4);
    let mut estimated = HashSet::new();
    let mut run_start = 0usize;
    while run_start < pts.len() {
        let mut run_end = run_start;
        while run_end + 1 < pts.len()
            && pts[run_end + 1].0.saturating_sub(pts[run_end].0) <= PGS_SILENCE_BOUNDARY_MS
        {
            run_end += 1;
        }
        if let Some(run) = pts.get(run_start..=run_end) {
            emit_pgs_run(run, &mut cues, &mut estimated);
        }
        run_start = run_end + 1;
    }
    (cues, estimated)
}

fn emit_pgs_run(run: &[(i64, i64)], out: &mut Vec<CueInterval>, estimated: &mut HashSet<i64>) {
    let len = run.len();
    if len == 1 {
        let (s, d) = run[0];
        let dur = if d >= PGS_MIN_EXPLICIT_DIALOGUE_MS {
            d
        } else {
            estimated.insert(s);
            LAST_MKV_CUE_ESTIMATED_MS
        };
        out.push(CueInterval::new(s, s.saturating_add(dur), ""));
        return;
    }
    if len.is_multiple_of(2)
        && run.chunks_exact(2).all(|pair| {
            (PGS_MIN_DISPLAY_MS..=PGS_MAX_DISPLAY_MS).contains(&pair[1].0.saturating_sub(pair[0].0))
        })
    {
        for pair in run.chunks_exact(2) {
            let s = pair[0].0;
            let clear = pair[1].0;
            let end = if pair[0].1 >= PGS_MIN_EXPLICIT_DIALOGUE_MS {
                s.saturating_add(pair[0].1).min(clear)
            } else {
                clear
            };
            if end > s {
                out.push(CueInterval::new(s, end, ""));
            }
        }
        return;
    }
    // 2-state DP fallback (OFF / ON) preventing phase inversion on unpaired display sets.
    let mut cost_off = vec![f64::INFINITY; len];
    let mut cost_on = vec![f64::INFINITY; len];
    let mut prev_off = vec![usize::MAX; len];
    let mut prev_on_replace = vec![false; len];
    cost_on[0] = 0.0;
    for k in 1..len {
        let dt = run[k].0.saturating_sub(run[k - 1].0);
        let penalty = pgs_duration_penalty(dt);
        if cost_on[k - 1].is_finite() && dt <= PGS_MAX_DISPLAY_MS {
            let c = cost_on[k - 1] + penalty;
            if c < cost_off[k] {
                cost_off[k] = c;
                prev_off[k] = k - 1;
            }
        }
        if k >= 2 && cost_on[k - 2].is_finite() {
            let dt_update = run[k - 1].0.saturating_sub(run[k - 2].0);
            let dt_total = run[k].0.saturating_sub(run[k - 2].0);
            if dt_update < 300 && (PGS_MIN_DISPLAY_MS..=PGS_MAX_DISPLAY_MS).contains(&dt_total) {
                let c = cost_on[k - 2] + 0.6 + pgs_duration_penalty(dt_total);
                if c < cost_off[k] {
                    cost_off[k] = c;
                    prev_off[k] = k - 2;
                }
            }
        }
        if k < len - 1 {
            if cost_off[k - 1].is_finite() {
                let c = cost_off[k - 1] + if dt < 40 { 0.4 } else { 0.0 };
                if c < cost_on[k] {
                    cost_on[k] = c;
                    prev_on_replace[k] = false;
                }
            }
            if cost_on[k - 1].is_finite() && dt <= PGS_MAX_DISPLAY_MS {
                let c = cost_on[k - 1] + 1.15 + penalty;
                if c < cost_on[k] {
                    cost_on[k] = c;
                    prev_on_replace[k] = true;
                }
            }
        }
    }
    if !cost_off[len - 1].is_finite() {
        for k in 0..len - 1 {
            let s = run[k].0;
            let e = run[k + 1]
                .0
                .min(s.saturating_add(MAX_MKV_INTER_CUE_ESTIMATED_MS));
            if e > s {
                out.push(CueInterval::new(s, e, ""));
            }
        }
        return;
    }
    let mut run_cues = Vec::new();
    let mut k = len - 1;
    let mut state_off = true;
    while k > 0 {
        if state_off {
            let disp = prev_off[k];
            if disp == usize::MAX {
                break;
            }
            if run[k].0 > run[disp].0 {
                run_cues.push(CueInterval::new(run[disp].0, run[k].0, ""));
            }
            k = disp;
            state_off = false;
        } else if prev_on_replace[k] {
            if run[k].0 > run[k - 1].0 {
                run_cues.push(CueInterval::new(run[k - 1].0, run[k].0, ""));
            }
            k -= 1;
        } else {
            k -= 1;
            state_off = true;
        }
    }
    run_cues.reverse();
    out.extend(run_cues);
}

fn pgs_duration_penalty(ms: i64) -> f64 {
    match ms {
        ..150 => 2.5,
        150..350 => 0.5,
        350..=6_500 => 0.0,
        6_501..=8_500 => 0.35,
        _ => 1.0,
    }
}

fn find_segment(bytes: &[u8]) -> Option<EbmlElement> {
    let mut pos = 0usize;
    for _ in 0..32 {
        let elem = read_ebml_element(bytes, pos, bytes.len())?;
        if elem.id == ID_SEGMENT {
            return Some(elem);
        }
        if elem.id == ID_EBML {
            pos = elem.end_within(bytes.len())?;
            continue;
        }
        pos = elem.end_within(bytes.len())?;
    }
    None
}

fn find_initial_top_level_positions(bytes: &[u8], segment: EbmlElement) -> HashMap<u64, u64> {
    let mut map = HashMap::new();
    let mut pos = segment.data_start;
    for _ in 0..128 {
        let Some(elem) = read_ebml_element(bytes, pos, bytes.len()) else {
            break;
        };
        match elem.id {
            ID_SEEK_HEAD | ID_INFO | ID_TRACKS | ID_CUES => {
                map.entry(elem.id).or_insert(pos as u64);
            }
            ID_CLUSTER => break,
            _ => {}
        }
        match elem.end_within(bytes.len()) {
            Some(end) if end > pos => pos = end,
            _ => break,
        }
    }
    map
}

fn extract_from_initial(
    initial: &[u8],
    abs_pos: u64,
    expected_id: u64,
    max_bytes: usize,
) -> Option<Vec<u8>> {
    let start = usize::try_from(abs_pos).ok()?;
    if start >= initial.len() {
        return None;
    }
    let header = read_ebml_element(initial, start, initial.len())?;
    if header.id != expected_id {
        return None;
    }
    let content = header.size?;
    let total = (header.header_size() as u64).checked_add(content)?;
    if total == 0 || total > max_bytes as u64 {
        return None;
    }
    let end = start.checked_add(total as usize)?;
    if end > initial.len() {
        return None;
    }
    initial.get(start..end).map(|s| s.to_vec())
}

async fn fetch_element_at<S: RangeSource>(
    source: &BudgetedRangeSource<S>,
    abs_pos: u64,
    expected_id: u64,
    max_bytes: usize,
    total_length: Option<u64>,
) -> Result<Option<Vec<u8>>, AutoSyncError> {
    let rem_budget = source.remaining_bytes().min(usize::MAX as u64) as usize;
    if rem_budget == 0 {
        return Ok(None);
    }
    let rem_eof = total_length.and_then(|t| t.checked_sub(abs_pos)).filter(|&v| v > 0);
    let probe_len = if expected_id == ID_CUES
        && let Some(rem) = rem_eof
        && rem <= MAX_CUES_DIRECT_FETCH_BYTES as u64
    {
        (rem as usize).min(max_bytes).min(rem_budget)
    } else if expected_id == ID_CUES {
        CUES_FALLBACK_PROBE_BYTES.min(max_bytes).min(rem_budget)
    } else if let Some(rem) = rem_eof
        && rem <= METADATA_PROBE_BYTES as u64
    {
        (rem as usize).min(max_bytes).min(rem_budget)
    } else {
        METADATA_PROBE_BYTES.min(max_bytes).min(rem_budget)
    }
    .max(HEADER_PROBE_BYTES.min(rem_budget));

    let probe = source.fetch_range(abs_pos, probe_len).await?;
    let Some(header) = read_ebml_element(&probe.bytes, 0, probe.bytes.len()) else {
        return Ok(None);
    };
    if header.id != expected_id {
        return Ok(None);
    }
    let Some(content_size) = header.size else {
        return Ok(None);
    };
    let Some(total_size) = (header.header_size() as u64).checked_add(content_size) else {
        return Ok(None);
    };
    if total_size == 0 || total_size > max_bytes as u64 {
        return Ok(None);
    }
    let total_usize = total_size as usize;
    if total_usize <= probe.bytes.len() {
        return Ok(probe.bytes.get(..total_usize).map(|s| s.to_vec()));
    }
    let needed = (total_usize - probe.bytes.len()) as u64;
    if needed > source.remaining_bytes() {
        return Ok(None);
    }
    let mut combined = Vec::with_capacity(total_usize);
    combined.extend_from_slice(&probe.bytes);
    while combined.len() < total_usize {
        let want = total_usize - combined.len();
        let Some(next_pos) = abs_pos.checked_add(combined.len() as u64) else {
            return Ok(None);
        };
        let chunk = source.fetch_range(next_pos, want).await?;
        if chunk.bytes.is_empty() {
            return Ok(None);
        }
        let take = chunk.bytes.len().min(want);
        if let Some(slice) = chunk.bytes.get(..take) {
            combined.extend_from_slice(slice);
        }
    }
    Ok(Some(combined))
}

async fn find_cues_near_eof<S: RangeSource>(
    source: &BudgetedRangeSource<S>,
    total_length: Option<u64>,
    subtitle_tracks: &[MkvSubtitleTrack],
    timestamp_scale_ns: u64,
) -> Result<Option<HashMap<u64, (Vec<CueInterval>, HashSet<i64>)>>, AutoSyncError> {
    let Some(file_len) = total_length.filter(|&l| l > HEAD_BYTES as u64) else {
        return Ok(None);
    };
    let start = (HEAD_BYTES as u64).max(file_len.saturating_sub(TAIL_BYTES as u64));
    let tail_len = file_len
        .saturating_sub(start)
        .min(TAIL_BYTES as u64)
        .min(source.remaining_bytes()) as usize;
    if tail_len == 0 {
        return Ok(None);
    }
    let tail = source.fetch_range(start, tail_len).await?;
    let cues_sig = [0x1Cu8, 0x53, 0xBB, 0x6B];
    for idx in (0..=tail.bytes.len().saturating_sub(cues_sig.len())).rev() {
        if tail.bytes.get(idx..idx + 4) != Some(cues_sig.as_slice()) {
            continue;
        }
        let Some(elem) = read_ebml_element(&tail.bytes, idx, tail.bytes.len()) else {
            continue;
        };
        if elem.id != ID_CUES || elem.size.is_none() {
            continue;
        }
        let Some(abs) = start.checked_add(idx as u64) else {
            continue;
        };
        let bytes = match extract_from_initial(&tail.bytes, idx as u64, ID_CUES, MAX_CUES_BYTES) {
            Some(b) => Some(b),
            None => fetch_element_at(source, abs, ID_CUES, MAX_CUES_BYTES, total_length).await?,
        };
        if let Some(cues_bytes) = bytes {
            let parsed = parse_subtitle_cue_timelines(&cues_bytes, subtitle_tracks, timestamp_scale_ns);
            if parsed.values().any(|(c, _)| c.len() >= MIN_INDEXED_CUES) {
                return Ok(Some(parsed));
            }
        }
    }
    Ok(None)
}

fn for_each_child<F: FnMut(EbmlElement)>(bytes: &[u8], start: usize, end: usize, mut f: F) {
    let mut pos = start;
    let mut count = 0usize;
    while pos < end && count < 1_000_000 {
        count += 1;
        let Some(child) = read_ebml_element(bytes, pos, end) else {
            break;
        };
        let Some(child_end) = child.end_within(end) else {
            break;
        };
        f(child);
        if child_end <= pos {
            break;
        }
        pos = child_end;
    }
}

fn read_unsigned(bytes: &[u8], elem: EbmlElement) -> Option<u64> {
    let size = elem.size?;
    if size == 0 {
        return (elem.data_start <= bytes.len()).then_some(0);
    }
    if !(1..=8).contains(&size) {
        return None;
    }
    let end = elem.data_start.checked_add(size as usize)?;
    if end > bytes.len() {
        return None;
    }
    let mut val = 0u64;
    for &b in bytes.get(elem.data_start..end)? {
        val = (val << 8) | u64::from(b);
    }
    Some(val)
}

fn read_binary_id(bytes: &[u8], elem: EbmlElement) -> Option<u64> {
    let size = elem.size?;
    if !(1..=4).contains(&size) {
        return None;
    }
    read_unsigned(bytes, elem)
}

fn read_utf8(bytes: &[u8], elem: EbmlElement) -> Option<String> {
    let size = elem.size?;
    let len = usize::try_from(size).ok()?;
    let end = elem.data_start.checked_add(len)?;
    if end > bytes.len() {
        return None;
    }
    let s = std::str::from_utf8(bytes.get(elem.data_start..end)?).ok()?;
    Some(s.trim_end_matches('\0').to_owned())
}

fn ticks_to_ms(ticks: u64, scale_ns: u64) -> Option<u64> {
    if scale_ns == 0 {
        return None;
    }
    let ns = (ticks as u128).checked_mul(scale_ns as u128)?;
    u64::try_from(ns / 1_000_000u128).ok()
}

fn fallback_track_label(track: &MkvSubtitleTrack) -> String {
    let lang = track
        .language_ietf
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| track.language.as_deref().filter(|s| !s.trim().is_empty()))
        .unwrap_or("Subtitle");
    let suffix = if track.commentary {
        " [Commentary]"
    } else if track.forced {
        " [Forced]"
    } else if track.hearing_impaired {
        " [SDH]"
    } else {
        " [Full]"
    };
    format!("{lang}{suffix}")
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{
        MkvSubtitleTrack, decode_block, parse_subtitle_cue_timelines, read_ebml_element,
        ticks_to_ms,
    };

    #[test]
    fn mkv_handles_u64_max_timecodes_and_truncated_slices() {
        assert_eq!(ticks_to_ms(u64::MAX, u64::MAX), None);
        assert_eq!(ticks_to_ms(u64::MAX, 1_000_000), Some(u64::MAX));
        assert!(read_ebml_element(&[0x1A], 0, 1).is_none());
        assert!(read_ebml_element(&[0x1A, 0x45], 0, 5).is_none());

        let track = MkvSubtitleTrack {
            number: 1,
            name: None,
            language: Some("eng".to_owned()),
            language_ietf: None,
            codec_id: None,
            is_default: true,
            forced: false,
            hearing_impaired: false,
            visual_impaired: false,
            text_descriptions: false,
            commentary: false,
            compression: None,
        };
        let mut tracks = HashMap::new();
        tracks.insert(1u64, &track);

        // Track 1 (0x81), positive relative offset +10 ticks, flags 0x00, payload "hi".
        let raw_block = [0x81u8, 0x00, 0x0A, 0x00, b'h', b'i'];
        let blk = decode_block(&raw_block, u64::MAX, Some(u64::MAX), 1_000_000, &tracks)
            .unwrap()
            .unwrap();
        assert_eq!(blk.cue.start_ms, i64::MAX);
        assert_eq!(blk.cue.end_ms, i64::MAX);

        // Build Cues -> CuePoint -> CueTime(u64::MAX) + CueTrackPositions -> CueTrack(1).
        let cue_time = [0xB3u8, 0x88, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];
        let cue_track = [0xF7u8, 0x81, 0x01];
        let mut cue_tp = vec![0xB7u8, 0x80 | cue_track.len() as u8];
        cue_tp.extend_from_slice(&cue_track);
        let mut cp_body = Vec::new();
        cp_body.extend_from_slice(&cue_time);
        cp_body.extend_from_slice(&cue_tp);
        let mut cp = vec![0xBBu8, 0x80 | cp_body.len() as u8];
        cp.extend_from_slice(&cp_body);
        let mut cues = vec![0x1Cu8, 0x53, 0xBB, 0x6B, 0x80 | cp.len() as u8];
        cues.extend_from_slice(&cp);

        let parsed = parse_subtitle_cue_timelines(&cues, &[track], 1_000_000);
        let (list, _) = parsed.get(&1).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].start_ms, i64::MAX);
    }
}
