//! Golden verification suite for `nuvio-autosync` (Track 7A).

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use flate2::Compression;
use flate2::write::ZlibEncoder;
use nuvio_autosync::*;
use nuvio_core::LazyBinaryManager;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

// ---------------------------------------------------------------------------
// Local HTTP mock Range server
// ---------------------------------------------------------------------------

async fn spawn_range_server(
    data: Vec<u8>,
    force_200: bool,
    etag: &'static str,
    mutate_etag_after_first: bool,
) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("addr");
    let data = Arc::new(data);
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_bg = Arc::clone(&hits);

    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let data = Arc::clone(&data);
            let hits = Arc::clone(&hits_bg);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = match sock.read(&mut buf).await {
                    Ok(n) if n > 0 => n,
                    _ => return,
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                let hit = hits.fetch_add(1, Ordering::SeqCst);
                let active_etag = if mutate_etag_after_first && hit >= 1 {
                    "\"changed-etag\""
                } else {
                    etag
                };
                if force_200 {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: {active_etag}\r\nConnection: close\r\n\r\n",
                        data.len()
                    );
                    let _ = sock.write_all(head.as_bytes()).await;
                    let _ = sock.write_all(&data).await;
                    return;
                }
                let range_line = req
                    .lines()
                    .find(|l| l.len() >= 6 && l[..6].eq_ignore_ascii_case("range:"))
                    .unwrap_or("");
                let spec = range_line
                    .split_once("bytes=")
                    .map(|(_, r)| r.trim())
                    .unwrap_or("0-0");
                let (s_str, e_str) = spec.split_once('-').unwrap_or(("0", "0"));
                let start: usize = s_str.parse().unwrap_or(0);
                let req_end: usize = e_str.parse().unwrap_or(data.len().saturating_sub(1));
                if start >= data.len() {
                    let _ = sock
                        .write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nConnection: close\r\n\r\n")
                        .await;
                    return;
                }
                let end = req_end.min(data.len() - 1);
                let slice = &data[start..=end];
                let head = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nETag: {active_etag}\r\nConnection: close\r\n\r\n",
                    data.len(),
                    slice.len()
                );
                let _ = sock.write_all(head.as_bytes()).await;
                let _ = sock.write_all(slice).await;
            });
        }
    });

    (format!("http://{addr}/media.bin"), hits)
}

// ---------------------------------------------------------------------------
// Synthetic EBML/MKV builders
// ---------------------------------------------------------------------------

fn encode_vint_size(val: u64) -> Vec<u8> {
    if val < 0x7F {
        vec![0x80 | val as u8]
    } else if val < 0x3FFF {
        vec![0x40 | (val >> 8) as u8, val as u8]
    } else if val < 0x1F_FFFF {
        vec![0x20 | (val >> 16) as u8, (val >> 8) as u8, val as u8]
    } else {
        vec![
            0x10 | (val >> 24) as u8,
            (val >> 16) as u8,
            (val >> 8) as u8,
            val as u8,
        ]
    }
}

fn ebml_id_bytes(id: u64) -> Vec<u8> {
    if id <= 0xFF {
        vec![id as u8]
    } else if id <= 0xFFFF {
        vec![(id >> 8) as u8, id as u8]
    } else if id <= 0xFF_FFFF {
        vec![(id >> 16) as u8, (id >> 8) as u8, id as u8]
    } else {
        vec![
            (id >> 24) as u8,
            (id >> 16) as u8,
            (id >> 8) as u8,
            id as u8,
        ]
    }
}

fn ebml_elem(id: u64, payload: &[u8]) -> Vec<u8> {
    let mut out = ebml_id_bytes(id);
    out.extend_from_slice(&encode_vint_size(payload.len() as u64));
    out.extend_from_slice(payload);
    out
}

fn ebml_uint(id: u64, val: u64) -> Vec<u8> {
    let be = val.to_be_bytes();
    let first = be.iter().position(|&b| b != 0).unwrap_or(7);
    ebml_elem(id, &be[first..])
}

fn build_seek_entry(target_id: u64, rel_pos: u64) -> Vec<u8> {
    let mut body = ebml_elem(0x53AB, &ebml_id_bytes(target_id));
    body.extend_from_slice(&ebml_uint(0x53AC, rel_pos));
    ebml_elem(0x4DBB, &body)
}

fn build_zlib_bytes(raw: &[u8]) -> Vec<u8> {
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(raw).expect("zlib write");
    enc.finish().expect("zlib finish")
}

fn build_synthetic_mkv(cues_count: usize) -> (Vec<u8>, Vec<u8>) {
    let header = ebml_elem(0x1A45_DFA3, &ebml_uint(0x4286, 1));
    let info = ebml_elem(0x1549_A966, &ebml_uint(0x2AD7_B1, 1_000_000));

    // Subtitle track #2 with zlib ContentEncodings (algo 0).
    let comp = ebml_elem(0x5034, &ebml_uint(0x4254, 0));
    let enc = ebml_elem(0x6240, &{
        let mut p = ebml_uint(0x5033, 0);
        p.extend_from_slice(&comp);
        p
    });
    let encodings = ebml_elem(0x6D80, &enc);
    let mut te = Vec::new();
    te.extend_from_slice(&ebml_uint(0xD7, 2));
    te.extend_from_slice(&ebml_uint(0x83, 17)); // subtitle
    te.extend_from_slice(&ebml_elem(0x22B5_9C, b"eng"));
    te.extend_from_slice(&ebml_elem(0x86, b"S_TEXT/UTF8"));
    te.extend_from_slice(&encodings);
    let tracks = ebml_elem(0x1654_AE6B, &ebml_elem(0xAE, &te));

    let mut cues_body = Vec::new();
    for i in 0..cues_count {
        let t_ms = 1_000 + i as u64 * 5_000;
        let mut tp = ebml_uint(0xF7, 2);
        tp.extend_from_slice(&ebml_uint(0xB2, 2_000));
        let mut cp = ebml_uint(0xB3, t_ms);
        cp.extend_from_slice(&ebml_elem(0xB7, &tp));
        cues_body.extend_from_slice(&ebml_elem(0xBB, &cp));
    }
    let cues = ebml_elem(0x1C53_BB6B, &cues_body);

    // Build SeekHead with fixed-size relative positions pointing to Info, Tracks, Cues.
    let seek_placeholder_len = 64usize;
    let info_rel = seek_placeholder_len as u64;
    let tracks_rel = info_rel + info.len() as u64;
    // Put 640 KiB filler before Cues so Cues MUST be resolved via SeekHead range fetch (outside initial 512 KiB head).
    let filler = vec![0xECu8; 640 * 1024];
    let void_elem = ebml_elem(0xEC, &filler);
    let cues_rel = tracks_rel + tracks.len() as u64 + void_elem.len() as u64;

    let mut sh_body = Vec::new();
    sh_body.extend_from_slice(&build_seek_entry(0x1549_A966, info_rel));
    sh_body.extend_from_slice(&build_seek_entry(0x1654_AE6B, tracks_rel));
    sh_body.extend_from_slice(&build_seek_entry(0x1C53_BB6B, cues_rel));
    let mut seek_head = ebml_elem(0x114D_9B74, &sh_body);
    assert!(seek_head.len() <= seek_placeholder_len);
    let pad = seek_placeholder_len - seek_head.len();
    if pad >= 2 {
        let mut v = vec![0xECu8];
        v.extend_from_slice(&encode_vint_size((pad - 2) as u64));
        v.resize(pad, 0);
        seek_head.extend_from_slice(&v);
    }

    let mut seg_payload = Vec::new();
    seg_payload.extend_from_slice(&seek_head);
    seg_payload.extend_from_slice(&info);
    seg_payload.extend_from_slice(&tracks);
    seg_payload.extend_from_slice(&void_elem);
    seg_payload.extend_from_slice(&cues);

    let mut mkv = header;
    mkv.extend_from_slice(&ebml_elem(0x1853_8067, &seg_payload));

    // Also craft a Cluster containing a zlib-compressed BlockGroup for track #2.
    let sub_text = b"Hello world from zlib MKV block!";
    let compressed = build_zlib_bytes(sub_text);
    let mut raw_block = vec![0x82u8, 0x00, 0xFA, 0x00]; // track 2 VINT, rel_ts=+250ms, flags=0
    raw_block.extend_from_slice(&compressed);
    let mut bg_body = ebml_elem(0xA1, &raw_block);
    bg_body.extend_from_slice(&ebml_uint(0x9B, 1_800));
    let mut cluster_body = ebml_uint(0xE7, 5_000);
    cluster_body.extend_from_slice(&ebml_elem(0xA0, &bg_body));
    let cluster = ebml_elem(0x1F43_B675, &cluster_body);

    (mkv, cluster)
}

#[tokio::test]
async fn golden_1_mkv_ebml_range_zlib_cycles_and_security() {
    // 1a. Strict VINT edge cases & unknown-size sentinel without overflow.
    assert_eq!(vint_length(0x00), None);
    assert_eq!(vint_length(0x80), Some(1));
    assert_eq!(vint_length(0x01), Some(8));
    let unknown_elem = [0x18u8, 0x53, 0x80, 0x67, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];
    let parsed_seg = read_ebml_element(&unknown_elem, 0, unknown_elem.len()).expect("unknown seg");
    assert_eq!(parsed_seg.id, 0x1853_8067);
    assert_eq!(parsed_seg.size, None);

    // 1b. Mock 206 HTTP Range server: SeekHead resolves Tracks + distant Cues past 512 KiB.
    let (mkv, cluster) = build_synthetic_mkv(12);
    let (url, hits) = spawn_range_server(mkv.clone(), false, "\"mkv-v1\"", false).await;
    let http = HttpRangeSource::new(&url, HashMap::new(), true).expect("http source");
    let index = load_container_index(http)
        .await
        .expect("mkv load ok")
        .expect("mkv index present");
    assert_eq!(index.source, "matroska-cues");
    assert_eq!(index.tracks.len(), 1);
    assert_eq!(index.tracks[0].cues.len(), 12);
    assert_eq!(index.tracks[0].language.as_deref(), Some("eng"));
    assert!(hits.load(Ordering::SeqCst) >= 2, "expected Range fetch for distant Cues");

    // 1c. Zlib subtitle decompression from Cluster BlockGroup.
    let tracks_vec = vec![MkvSubtitleTrack {
        number: 2,
        name: None,
        language: Some("eng".to_owned()),
        language_ietf: None,
        codec_id: Some("S_TEXT/UTF8".to_owned()),
        is_default: true,
        forced: false,
        hearing_impaired: false,
        visual_impaired: false,
        text_descriptions: false,
        commentary: false,
        compression: Some(MkvCompression::Zlib),
    }];
    let blocks = extract_subtitle_blocks_from_cluster(&cluster, &tracks_vec, 1_000_000)
        .expect("cluster decode");
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].cue.start_ms, 5_250);
    assert_eq!(blocks[0].cue.duration_ms(), 1_800);
    assert_eq!(blocks[0].cue.text, "Hello world from zlib MKV block!");

    // 1d. >1 MiB zlib bomb MUST be rejected cleanly.
    let bomb_raw = vec![b'A'; MAX_DECOMPRESSED_SUBTITLE_BYTES + 4096];
    let bomb_zlib = build_zlib_bytes(&bomb_raw);
    let bomb_err = decompress_subtitle_payload(&bomb_zlib, Some(&MkvCompression::Zlib)).unwrap_err();
    assert!(matches!(bomb_err, AutoSyncError::DecompressionLimit { .. }));

    // 1e. HTTP 200 OK MUST abort immediately (never download whole multi-GB video).
    let (url_200, _) = spawn_range_server(mkv.clone(), true, "\"mkv-v1\"", false).await;
    let http_200 = HttpRangeSource::new(&url_200, HashMap::new(), true).expect("http 200");
    let err_200 = load_container_index(http_200).await.unwrap_err();
    assert!(matches!(err_200, AutoSyncError::RangeNotSupported { status: 200 }));

    // 1f. ETag change mid-read MUST abort.
    let (url_etag, _) = spawn_range_server(mkv, false, "\"v1\"", true).await;
    let http_etag = HttpRangeSource::new(&url_etag, HashMap::new(), true).expect("http etag");
    let err_etag = load_container_index(http_etag).await.unwrap_err();
    assert!(matches!(err_etag, AutoSyncError::ResourceChanged(_)));

    // 1g. >4-hop SeekHead chain rejection.
    let slot = 32usize;
    let mut chain = Vec::new();
    for hop in 0..6u64 {
        let next_rel = (hop + 1) * slot as u64;
        let mut sh = ebml_elem(0x114D_9B74, &build_seek_entry(0x114D_9B74, next_rel));
        while sh.len() < slot {
            sh.push(0x00); // trailing zero padding inside slot boundary won't be read because jump hits exact slot
        }
        chain.extend_from_slice(&sh);
    }
    let mut cyclic_mkv = ebml_elem(0x1A45_DFA3, &ebml_uint(0x4286, 1));
    cyclic_mkv.extend_from_slice(&ebml_elem(0x1853_8067, &chain));
    let err_hops = load_container_index(MemoryRangeSource::new(cyclic_mkv))
        .await
        .unwrap_err();
    assert!(matches!(err_hops, AutoSyncError::SeekHeadLimit { max_hops: 4 }));
}

// ---------------------------------------------------------------------------
// Synthetic MP4 builder
// ---------------------------------------------------------------------------

fn mp4_box(fourcc: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let total = (8 + body.len()) as u32;
    let mut out = Vec::with_capacity(total as usize);
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(fourcc);
    out.extend_from_slice(body);
    out
}

fn mp4_fullbox(fourcc: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(4 + body.len());
    payload.push(version);
    payload.extend_from_slice(&flags.to_be_bytes()[1..]);
    payload.extend_from_slice(body);
    mp4_box(fourcc, &payload)
}

fn pack_iso639(lang: &str) -> u16 {
    let b = lang.as_bytes();
    (((b[0] - 0x60) as u16) << 10) | (((b[1] - 0x60) as u16) << 5) | ((b[2] - 0x60) as u16)
}

fn build_synthetic_mp4(subtitle_stsz_bomb: bool) -> Vec<u8> {
    // ftyp
    let ftyp = mp4_box(b"ftyp", b"isom\x00\x00\x02\x00isomiso2");
    // Extended 64-bit size==1 mdat (640 KiB) so moov lives at EOF past initial 512 KiB head.
    let mdat_payload = vec![0u8; 640 * 1024];
    let mut mdat = Vec::with_capacity(16 + mdat_payload.len());
    mdat.extend_from_slice(&1u32.to_be_bytes()); // size == 1 -> 64-bit extended size
    mdat.extend_from_slice(b"mdat");
    mdat.extend_from_slice(&((16 + mdat_payload.len()) as u64).to_be_bytes());
    mdat.extend_from_slice(&mdat_payload);

    // mvhd (v0, timescale = 1000)
    let mut mvhd_body = vec![0u8; 8];
    mvhd_body.extend_from_slice(&1_000u32.to_be_bytes());
    mvhd_body.extend_from_slice(&60_000u32.to_be_bytes());
    let mvhd = mp4_fullbox(b"mvhd", 0, 0, &mvhd_body);

    // Video track with intentionally corrupted OOM stsz entry_count: MUST be skipped after hdlr!
    let mut vide_hdlr = vec![0u8; 4];
    vide_hdlr.extend_from_slice(b"vide");
    vide_hdlr.extend_from_slice(&[0u8; 12]);
    let mut bad_stsz = 0u32.to_be_bytes().to_vec();
    bad_stsz.extend_from_slice(&u32::MAX.to_be_bytes()); // OOM bomb on video track
    let vide_stbl = mp4_box(b"stbl", &mp4_fullbox(b"stsz", 0, 0, &bad_stsz));
    let vide_minf = mp4_box(b"minf", &vide_stbl);
    let mut vide_mdia_body = mp4_fullbox(b"hdlr", 0, 0, &vide_hdlr);
    vide_mdia_body.extend_from_slice(&vide_minf);
    let vide_trak = mp4_box(b"trak", &mp4_box(b"mdia", &vide_mdia_body));

    // Subtitle text track (tx3g, 10 samples spaced 5s apart = 45s span).
    let mut tkhd_body = vec![0u8; 8];
    tkhd_body.extend_from_slice(&2u32.to_be_bytes()); // track id = 2
    tkhd_body.extend_from_slice(&[0u8; 4]);
    let tkhd = mp4_fullbox(b"tkhd", 0, 0, &tkhd_body);

    let mut mdhd_body = vec![0u8; 8];
    mdhd_body.extend_from_slice(&1_000u32.to_be_bytes()); // timescale = 1000
    mdhd_body.extend_from_slice(&50_000u32.to_be_bytes());
    mdhd_body.extend_from_slice(&pack_iso639("eng").to_be_bytes());
    mdhd_body.extend_from_slice(&0u16.to_be_bytes());
    let mdhd = mp4_fullbox(b"mdhd", 0, 0, &mdhd_body);

    let mut sub_hdlr = vec![0u8; 4];
    sub_hdlr.extend_from_slice(b"sbtl");
    sub_hdlr.extend_from_slice(&[0u8; 12]);
    let hdlr = mp4_fullbox(b"hdlr", 0, 0, &sub_hdlr);

    let tx3g_entry = mp4_box(b"tx3g", &[0u8; 8]);
    let mut stsd_body = 1u32.to_be_bytes().to_vec();
    stsd_body.extend_from_slice(&tx3g_entry);
    let stsd = mp4_fullbox(b"stsd", 0, 0, &stsd_body);

    let mut stts_body = 1u32.to_be_bytes().to_vec();
    stts_body.extend_from_slice(&10u32.to_be_bytes());
    stts_body.extend_from_slice(&5_000u32.to_be_bytes());
    let stts = mp4_fullbox(b"stts", 0, 0, &stts_body);

    let mut stsc_body = 1u32.to_be_bytes().to_vec();
    stsc_body.extend_from_slice(&1u32.to_be_bytes());
    stsc_body.extend_from_slice(&10u32.to_be_bytes());
    stsc_body.extend_from_slice(&1u32.to_be_bytes());
    let stsc = mp4_fullbox(b"stsc", 0, 0, &stsc_body);

    let mut stco_body = 1u32.to_be_bytes().to_vec();
    stco_body.extend_from_slice(&100u32.to_be_bytes());
    let stco = mp4_fullbox(b"stco", 0, 0, &stco_body);

    let mut stsz_body = 0u32.to_be_bytes().to_vec();
    if subtitle_stsz_bomb {
        stsz_body.extend_from_slice(&500_000u32.to_be_bytes()); // exceeds remaining box bytes!
    } else {
        stsz_body.extend_from_slice(&10u32.to_be_bytes());
        for _ in 0..10 {
            stsz_body.extend_from_slice(&20u32.to_be_bytes());
        }
    }
    let stsz = mp4_fullbox(b"stsz", 0, 0, &stsz_body);

    let mut stbl_body = Vec::new();
    stbl_body.extend_from_slice(&stsd);
    stbl_body.extend_from_slice(&stts);
    stbl_body.extend_from_slice(&stsc);
    stbl_body.extend_from_slice(&stco);
    stbl_body.extend_from_slice(&stsz);
    let minf = mp4_box(b"minf", &mp4_box(b"stbl", &stbl_body));

    let mut mdia_body = Vec::new();
    mdia_body.extend_from_slice(&mdhd);
    mdia_body.extend_from_slice(&hdlr);
    mdia_body.extend_from_slice(&minf);
    let mut sub_trak_body = tkhd;
    sub_trak_body.extend_from_slice(&mp4_box(b"mdia", &mdia_body));
    let sub_trak = mp4_box(b"trak", &sub_trak_body);

    let mut moov_body = mvhd;
    moov_body.extend_from_slice(&vide_trak);
    moov_body.extend_from_slice(&sub_trak);
    let moov = mp4_box(b"moov", &moov_body);

    let mut mp4 = ftyp;
    mp4.extend_from_slice(&mdat);
    mp4.extend_from_slice(&moov);
    mp4
}

#[tokio::test]
async fn golden_2_mp4_eof_moov_tx3g_video_skip_and_oom_reject() {
    let mp4 = build_synthetic_mp4(false);
    let (url, hits) = spawn_range_server(mp4, false, "\"mp4-v1\"", false).await;
    let http = HttpRangeSource::new(&url, HashMap::new(), true).expect("http mp4");
    let index = load_container_index(http)
        .await
        .expect("mp4 load ok")
        .expect("mp4 index");
    assert_eq!(index.source, "mp4-sample-table");
    assert_eq!(index.tracks.len(), 1);
    assert_eq!(index.tracks[0].codec_id.as_deref(), Some("tx3g"));
    assert_eq!(index.tracks[0].language.as_deref(), Some("eng"));
    assert_eq!(index.tracks[0].cues.len(), 10);
    assert_eq!(index.tracks[0].cues[0].start_ms, 0);
    assert_eq!(index.tracks[0].cues[1].start_ms, 5_000);
    assert!(hits.load(Ordering::SeqCst) >= 2, "must jump over 640 KiB mdat");

    // Subtitle OOM entry_count bomb MUST be rejected before allocation.
    let bomb_mp4 = build_synthetic_mp4(true);
    let err = load_container_index(MemoryRangeSource::new(bomb_mp4))
        .await
        .unwrap_err();
    assert!(matches!(err, AutoSyncError::AllocationRejected(_)));
}

// ---------------------------------------------------------------------------
// AutoSync V2 alignment, retimer, cache, and additive delay model
// ---------------------------------------------------------------------------

fn make_dialogue(count: usize, step_ms: i64, dur_ms: i64) -> Vec<CueInterval> {
    let mut rng = 0x9E37_79B9_7F4A_7C15u64;
    let mut t = 30_000i64;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let gap = step_ms + ((rng >> 33) % 7_500) as i64;
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let d = dur_ms + ((rng >> 33) % 2_200) as i64;
        out.push(CueInterval::new(t, t + d, format!("Line {i}")));
        t += d + gap;
    }
    out
}

#[tokio::test]
async fn golden_3_autosync_v2_suite_retimer_cache_and_additive_delay() {
    let reference = make_dialogue(60, 5_000, 1_800);
    let est = HashSet::new();

    // 3a. Constant offset (+12_500ms).
    let target_const: Vec<CueInterval> = reference
        .iter()
        .map(|c| CueInterval::new(c.start_ms - 12_500, c.end_ms - 12_500, c.text.clone()))
        .collect();
    let res_const = align_subtitles_v2(&reference, &target_const, &est, false, None)
        .expect("v2 ok")
        .expect("const lock");
    assert!(res_const.confident);
    assert!((res_const.alignment_intercept_ms - 12_500.0).abs() <= 150.0);
    assert!((res_const.alignment_scale - 1.0).abs() < 0.002);

    // 3b. 23.976 <-> 25 fps drift across a full dialogue timeline.
    let drift_ref = make_dialogue(120, 8_000, 2_000);
    let ratio = 25.0 / 23.976;
    let target_fps: Vec<CueInterval> = drift_ref
        .iter()
        .map(|c| {
            let ts = ((c.start_ms as f64 - 4_000.0) / ratio).round() as i64;
            let te = ((c.end_ms as f64 - 4_000.0) / ratio).round() as i64;
            CueInterval::new(ts.max(0), te.max(ts + 100), c.text.clone())
        })
        .collect();
    let res_fps = align_subtitles_v2(&drift_ref, &target_fps, &est, false, None)
        .expect("fps ok")
        .expect("fps lock");
    assert!(res_fps.confident);
    assert!((res_fps.alignment_scale - ratio).abs() < 0.005);

    // 3c. Intro-cut piecewise drift (first 12 cues at 0ms, 15s gap, rest shifted +25_000ms).
    let mut target_cut = Vec::new();
    for (i, c) in reference.iter().enumerate() {
        if i < 12 {
            target_cut.push(c.clone());
        } else {
            let s = c.start_ms - 25_000;
            if s > target_cut[11].end_ms + 6_000 {
                target_cut.push(CueInterval::new(s, s + c.duration_ms(), c.text.clone()));
            }
        }
    }
    let res_cut = align_subtitles_v2(&reference, &target_cut, &est, false, None)
        .expect("cut ok")
        .expect("piecewise lock");
    assert!(res_cut.confident);
    assert_eq!(
        res_cut.alignment_source, "piecewise-cut",
        "unexpected source={} scale={} intercept={} cov={} skip={} avg_cost={} med_res={} c0={} r0={} groups_head={:?}",
        res_cut.alignment_source,
        res_cut.alignment_scale,
        res_cut.alignment_intercept_ms,
        res_cut.target_coverage,
        res_cut.skipped_target_cues,
        res_cut.average_group_cost,
        res_cut.median_group_residual_ms,
        res_cut.cues[0].start_ms,
        reference[0].start_ms,
        &res_cut.groups[..res_cut.groups.len().min(15)]
            .iter()
            .map(|g| (g.reference_start_index, g.reference_count, g.target_start_index, g.target_count, (g.cost * 100.0).round() / 100.0))
            .collect::<Vec<_>>()
    );
    assert!(res_cut.cues[0].start_ms.abs_diff(reference[0].start_ms) <= 200);
    let last_orig = res_cut.cues.last().unwrap().original_start_ms;
    assert_eq!(res_cut.cues.last().unwrap().start_ms, last_orig + 25_000);

    // 3d. Sparse forced track (10 cues from 60-cue full dialogue reference, shifted +9_000ms).
    let target_sparse: Vec<CueInterval> = (0..10)
        .map(|k| {
            let c = &reference[k * 6];
            CueInterval::new(c.start_ms - 9_000, c.end_ms - 9_000, format!("Forced {k}"))
        })
        .collect();
    let res_sparse = align_subtitles_v2(&reference, &target_sparse, &est, false, None)
        .expect("sparse ok")
        .expect("sparse lock");
    assert!(res_sparse.confident);
    assert!((res_sparse.alignment_intercept_ms - 9_000.0).abs() <= 200.0);

    // 3e. Negative cache on failure (skips re-fetching) vs timeout (NOT negative-cached).
    let cache = ContainerIndexCache::new(2, Duration::from_secs(120));
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_1 = Arc::clone(&calls);
    let r1 = cache
        .load_or_fetch("broken-url", move || async move {
            calls_1.fetch_add(1, Ordering::SeqCst);
            Ok(None)
        })
        .await
        .expect("neg ok");
    assert!(r1.is_none());
    let calls_2 = Arc::clone(&calls);
    let r2 = cache
        .load_or_fetch("broken-url", move || async move {
            calls_2.fetch_add(1, Ordering::SeqCst);
            Ok(None)
        })
        .await
        .expect("neg cached");
    assert!(r2.is_none());
    assert_eq!(calls.load(Ordering::SeqCst), 1, "negative cache must skip refetch");

    let timeout_calls = Arc::new(AtomicUsize::new(0));
    let tc1 = Arc::clone(&timeout_calls);
    let _ = cache
        .load_or_fetch("slow-url", move || async move {
            tc1.fetch_add(1, Ordering::SeqCst);
            Err(AutoSyncError::Timeout(Duration::from_secs(7)))
        })
        .await;
    assert!(cache.get("slow-url").is_none(), "timeouts must not be negative-cached");

    // 3f. ASS [Fonts] and [Graphics] byte-for-byte preservation (including CRLF & bracket noise).
    let fonts_block = "[Fonts]\r\nfontname: CoolFont_0.ttf\r\nABC123[not-a-section]XYZ==\r\n\x20\x20rawline\r\n";
    let graphics_block = "[Graphics]\r\nfilename: logo.png\r\n998877665544332211\r\n";
    let styles_block = "[Script Info]\r\nTitle: Preservation Test\r\n\r\n[V4+ Styles]\r\nFormat: Name, Fontname\r\nStyle: Default,Arial\r\n\r\n";
    let ass = format!(
        "{styles_block}{fonts_block}{graphics_block}[Events]\r\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\r\nDialogue: 0,0:00:10.00,0:00:12.50,Default,,0,0,0,,Hello ASS!\r\n"
    );
    let retimed_ass = AutoSyncSubtitleTextRetimer::retime(&ass, &ConstantDelayMapping { offset_ms: 2_500 })
        .expect("ass retime");
    assert!(retimed_ass.starts_with(styles_block));
    assert!(retimed_ass.contains(fonts_block), "[Fonts] must be byte-for-byte preserved");
    assert!(retimed_ass.contains(graphics_block), "[Graphics] must be byte-for-byte preserved");
    assert!(retimed_ass.contains("Dialogue: 0,0:00:12.50,0:00:15.00,Default,,0,0,0,,Hello ASS!\r\n"));

    // WebVTT NOTE/STYLE preserved.
    let vtt = "WEBVTT\n\nNOTE header comment\n\nSTYLE\n::cue { color: yellow; }\n\n00:01.000 --> 00:03.000 align:start\nHello VTT\n";
    let retimed_vtt = AutoSyncSubtitleTextRetimer::retime(vtt, &ConstantDelayMapping { offset_ms: 500 })
        .expect("vtt retime");
    assert!(retimed_vtt.contains("NOTE header comment"));
    assert!(retimed_vtt.contains("STYLE\n::cue { color: yellow; }"));
    assert!(retimed_vtt.contains("00:01.500 --> 00:03.500 align:start"));

    // 3g. Additive delay model + CancellationToken + content-hash cache key guard.
    assert!(AutoSyncCacheKey::new("mediahash", "nuvio-sub://1234-uuid").is_err());
    let key = AutoSyncCacheKey::new(
        content_sha256_hex(b"movie-a"),
        content_sha256_hex(b"sub-content"),
    )
    .expect("valid key");
    let res_cache = AutoSyncResultCache::new(4);
    res_cache.insert(key.clone(), res_const);
    assert!(res_cache.get(&key).is_some());

    let mut delay = SubtitleDelayState::new();
    let tok = delay.begin_autosync();
    assert!(!tok.is_cancelled());
    assert_eq!(delay.set_autosync_offset_ms(1_500), 1_500);
    assert_eq!(delay.nudge_user_delay_ms(-200), 1_300);
    assert!(tok.is_cancelled(), "manual delay must cancel active AutoSync");
    assert_eq!(delay.autosync_offset_ms(), 1_500);
    assert_eq!(delay.user_nudge_ms(), -200);
    assert_eq!(delay.effective_delay_ms(), 1_300);
    assert_eq!(delay.reset_user_nudge(), 1_500);
    delay.cancel_for_track_change_or_dispose();
    assert_eq!(delay.effective_delay_ms(), 0);
}

// ---------------------------------------------------------------------------
// Golden Test 4: Pure-Rust Silero VAD v5 + independent f64 reference parity
// ---------------------------------------------------------------------------

fn ref_f64_silero_step(
    w: &SileroVadWeights,
    ctx: &mut [f64; 64],
    h_prev: &mut [f64; 128],
    cell: &mut [f64; 128],
    chunk: &[f32],
) -> f64 {
    let mut padded = [0.0f64; 640];
    padded[..64].copy_from_slice(ctx);
    for i in 0..512 {
        padded[64 + i] = f64::from(chunk[i]);
    }
    for j in 0..64 {
        padded[576 + j] = padded[574 - j];
    }
    for i in 0..64 {
        ctx[i] = f64::from(chunk[448 + i]);
    }
    // Independent naive DFT with f64 Hann window matching SileroVad.kt.
    let mut mag = vec![0.0f64; 129 * 4];
    for frame in 0..4 {
        let start = frame * 128;
        let mut x = [0.0f64; 256];
        for i in 0..256 {
            let win = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / 256.0).cos();
            x[i] = padded[start + i] * win;
        }
        for bin in 0..129 {
            let mut re = 0.0f64;
            let mut im = 0.0f64;
            for n in 0..256 {
                let angle = -2.0 * std::f64::consts::PI * (bin * n) as f64 / 256.0;
                re += x[n] * angle.cos();
                im += x[n] * angle.sin();
            }
            mag[bin * 4 + frame] = (re * re + im * im).sqrt();
        }
    }
    let conv = |inp: &[f64], ic: usize, il: usize, wt: &[f32], bi: &[f32], oc: usize, st: usize| {
        let ol = (il - 1) / st + 1;
        let mut out = vec![0.0f64; oc * ol];
        for o in 0..oc {
            for t in 0..ol {
                let c = t * st;
                let mut acc = f64::from(bi[o]);
                for ch in 0..ic {
                    for k in 0..3 {
                        let idx = c as isize + k as isize - 1;
                        if idx >= 0 && (idx as usize) < il {
                            acc += inp[ch * il + idx as usize]
                                * f64::from(wt[(o * ic + ch) * 3 + k]);
                        }
                    }
                }
                out[o * ol + t] = acc.max(0.0);
            }
        }
        out
    };
    let e0 = conv(&mag, 129, 4, &w.enc0_weight, &w.enc0_bias, 128, 1);
    let e1 = conv(&e0, 128, 4, &w.enc1_weight, &w.enc1_bias, 64, 2);
    let e2 = conv(&e1, 64, 2, &w.enc2_weight, &w.enc2_bias, 64, 2);
    let e3 = conv(&e2, 64, 1, &w.enc3_weight, &w.enc3_bias, 128, 1);

    let mut inp = [0.0f64; 256];
    inp[..128].copy_from_slice(&e3);
    inp[128..].copy_from_slice(h_prev);
    let mut gates = [0.0f64; 512];
    for g in 0..512 {
        let mut s = f64::from(w.lstm_bias[g]);
        for j in 0..256 {
            s += f64::from(w.lstm_weight[g * 256 + j]) * inp[j];
        }
        gates[g] = s;
    }
    let sig = |x: f64| 1.0 / (1.0 + (-x).exp());
    let mut logit = f64::from(w.decoder_bias);
    for j in 0..128 {
        let i = sig(gates[j]);
        let f = sig(gates[128 + j]);
        let g = gates[256 + j].tanh();
        let o = sig(gates[384 + j]);
        cell[j] = f * cell[j] + i * g;
        let h = o * cell[j].tanh();
        h_prev[j] = h;
        if h > 0.0 {
            logit += f64::from(w.decoder_weight[j]) * h;
        }
    }
    sig(logit)
}

#[test]
fn golden_4_silero_vad_v5_weights_parity_and_reset() {
    assert_eq!(SILERO_VAD_WEIGHTS_BYTES.len(), 487_238);
    assert_eq!(&SILERO_VAD_WEIGHTS_BYTES[..8], b"NSVAD16\0");

    // f16 -> f32 edge cases.
    assert_eq!(f16_to_f32(0x0000).to_bits(), 0.0f32.to_bits());
    assert_eq!(f16_to_f32(0x8000).to_bits(), (-0.0f32).to_bits());
    assert!((f16_to_f32(0x0001) - 5.960_464_5e-8_f32).abs() < 1e-12);
    assert!((f16_to_f32(0x8001) + 5.960_464_5e-8_f32).abs() < 1e-12);
    assert_eq!(f16_to_f32(0x7C00), f32::INFINITY);
    assert_eq!(f16_to_f32(0xFC00), f32::NEG_INFINITY);
    assert!(f16_to_f32(0x7E00).is_nan());

    let weights = SileroVadWeights::embedded().expect("embedded weights parse");
    let mut vad = SileroVad::new(Arc::clone(&weights));
    let mut ref_ctx = [0.0f64; 64];
    let mut ref_h = [0.0f64; 128];
    let mut ref_cell = [0.0f64; 128];

    // Feed 8 chunks: 4 silence + 4 modulated harmonic speech-like signal; assert < 1e-3 parity.
    let silence = [0.0f32; CHUNK_SAMPLES];
    let mut max_diff = 0.0f64;
    let mut first_silence_prob = 0.0f32;
    let mut speech_probs = Vec::new();
    for step in 0..8usize {
        let mut buf = [0.0f32; CHUNK_SAMPLES];
        if step >= 4 {
            for (i, slot) in buf.iter_mut().enumerate() {
                let t = ((step * CHUNK_SAMPLES + i) as f64) / SAMPLE_RATE as f64;
                let env = (2.0 * std::f64::consts::PI * 4.0 * t).sin().abs();
                *slot = (env
                    * (0.45 * (2.0 * std::f64::consts::PI * 190.0 * t).sin()
                        + 0.30 * (2.0 * std::f64::consts::PI * 380.0 * t).sin()
                        + 0.15 * (2.0 * std::f64::consts::PI * 760.0 * t).sin()))
                    as f32;
            }
        }
        let got = vad.process(&buf).expect("vad process");
        let want = ref_f64_silero_step(&weights, &mut ref_ctx, &mut ref_h, &mut ref_cell, &buf);
        assert!((0.0..=1.0).contains(&got));
        let diff = (f64::from(got) - want).abs();
        if diff > max_diff {
            max_diff = diff;
        }
        if step == 3 {
            first_silence_prob = got;
        } else if step >= 4 {
            speech_probs.push(got);
        }
    }
    assert!(
        max_diff < 1e-3,
        "Silero VAD parity diff {max_diff} exceeded 1e-3"
    );
    // Reset determinism check.
    vad.reset();
    let replay_silence = vad.process(&silence).expect("replay");
    let mut fresh = SileroVad::new(weights);
    let fresh_silence = fresh.process(&silence).expect("fresh");
    assert_eq!(replay_silence.to_bits(), fresh_silence.to_bits());
    // Ensure signal moved probabilities measurably relative to pure silence.
    let max_speech = speech_probs.into_iter().fold(0.0f32, f32::max);
    assert_ne!(first_silence_prob, max_speech, "VAD must respond to audio energy/formants");
}

// ---------------------------------------------------------------------------
// Golden Test 5: rustfft f32 masked Pearson across all 7 FPS ratios
// ---------------------------------------------------------------------------

#[test]
fn golden_5_rustfft_f32_pearson_all_7_fps_ratios() {
    assert_eq!(CANDIDATE_FPS_SCALES.len(), 7);
    let cues: Vec<CueInterval> = (0..45)
        .map(|i| {
            let jitter = ((i * 11) % 7) as i64 * 450;
            let s = 15_000 + i as i64 * 6_000 + jitter;
            CueInterval::new(s, s + 2_100 + ((i % 3) as i64 * 500), format!("Dialogue {i}"))
        })
        .collect();
    let track = SubtitleSpeechTrack::from_cues(&cues);
    assert_eq!(track.len(), 45);

    let true_shift_ms = 4_200.0;
    let total_frames = 10_000usize;
    let mut rendered = vec![0.0f32; total_frames];

    for (idx, &ratio) in CANDIDATE_FPS_SCALES.iter().enumerate() {
        track.render_into_f32(&mut rendered, 0, ratio);
        let lag_frames = ((true_shift_ms + DETECTOR_BIAS_MS) / FRAME_DURATION_MS).round() as usize;
        let mut probs = vec![0.0f32; total_frames + lag_frames];
        for (i, &v) in rendered.iter().enumerate() {
            probs[i + lag_frames] = v;
        }
        // Punch an unknown NaN gap to exercise masking.
        for slot in &mut probs[2_000..2_200] {
            *slot = f32::NAN;
        }
        let seg = SpeechSegment {
            from_frame: 0,
            probabilities: probs,
        };
        let est = SubtitleAudioAligner::estimate(
            &[seg],
            &track,
            &CANDIDATE_FPS_SCALES,
            -12_000.0,
            12_000.0,
            DETECTOR_BIAS_MS,
        )
        .unwrap_or_else(|| panic!("no estimate for ratio {idx}: {ratio}"));
        assert!(
            (est.scale - ratio).abs() < 1e-6,
            "ratio {idx}: expected {ratio}, got {}",
            est.scale
        );
        assert!(
            (est.shift_ms - true_shift_ms).abs() <= 64.0,
            "ratio {idx}: expected shift {true_shift_ms}ms, got {}ms",
            est.shift_ms
        );
        assert!(est.peak > 0.90, "ratio {idx}: weak peak {}", est.peak);
    }

    // Spot planner, playlist rejection, seek miss guard, and 5m timeout tracker.
    let spots = DialogueSpotPlanner::plan(&[track], 90 * 60_000, 3, SPOT_MS, 0);
    assert_eq!(spots.len(), 3);
    for &s in &spots {
        assert!(s >= 3 * 60_000 && s <= 90 * 60_000 - 6 * 60_000 - SPOT_MS);
    }
    assert!(is_playlist_url("https://cdn.example/live/master.m3u8?token=abc"));
    assert!(is_playlist_url("https://cdn.example/dash/manifest.mpd"));
    assert!(!is_playlist_url("https://cdn.example/movie.mkv"));
    assert!(validate_spot_seek(60_000, 95_000).is_err());
    assert!(validate_spot_seek(60_000, 70_000).is_ok());

    let mut tracker = AudioSyncTracker::new(ProvisionalPolicy::default());
    let mut saw_timeout = false;
    for _ in 0..((UNMATCHED_REPORT_MS / RETIMER_TICK_MS) + 2) {
        if tracker.tick_playback(true) == Some(TrackerOutcome::TimedOutFailed) {
            saw_timeout = true;
        }
    }
    assert!(saw_timeout);
}

// ---------------------------------------------------------------------------
// Golden Test 6: WordAnchorMatcher + SubtitleBridge + Lazy sherpa-onnx pack spec
// ---------------------------------------------------------------------------

#[tokio::test]
async fn golden_6_word_anchor_subtitle_bridge_and_lazy_pack_specs() {
    let en_cues = vec![
        CueInterval::new(10_000, 13_000, "Commander Shepard report to the bridge immediately"),
        CueInterval::new(22_000, 25_000, "Atmospheric shields are holding steady tonight"),
        CueInterval::new(35_000, 38_000, "Launch sequence initiated across sector seven"),
        CueInterval::new(50_000, 53_000, "Everyone brace for hyperdrive jump coordinates"),
    ];
    let matcher = WordAnchorMatcher::from_cues(&en_cues);
    // Transcript shifted +4.5s relative to English subtitle cues.
    let heard = vec![
        HeardWord::new(14.5, "commander", 0),
        HeardWord::new(15.1, "shepard", 0),
        HeardWord::new(15.8, "report", 0),
        HeardWord::new(26.5, "atmospheric", 1),
        HeardWord::new(27.2, "shields", 1),
        HeardWord::new(28.0, "holding", 1),
        HeardWord::new(39.5, "launch", 2),
        HeardWord::new(40.1, "sequence", 2),
        HeardWord::new(40.7, "initiated", 2),
    ];
    let anchor = matcher.fit(&heard, 60.0).expect("anchor fit");
    assert!(anchor.is_confident(), "fit should be confident: {anchor:?}");
    assert!((anchor.shift_sec - 4.5).abs() <= 0.35, "got shift {}", anchor.shift_sec);

    // Bridge a translated subtitle (shifted -3.0s relative to English ref) through English ref.
    let en_full = make_dialogue(30, 3_000, 1_500);
    let tr_shifted: Vec<CueInterval> = en_full
        .iter()
        .map(|c| CueInterval::new(c.start_ms - 3_000, c.end_ms - 3_000, "Translated line"))
        .collect();
    let en_track = SubtitleSpeechTrack::from_cues(&en_full);
    let tr_track = SubtitleSpeechTrack::from_cues(&tr_shifted);
    let bridge = SubtitleBridge::align(&tr_track, &en_track).expect("bridge fit");
    assert!((bridge.shift_sec - 3.0).abs() <= 0.08);
    let composed = SubtitleBridge::compose_media_model(&bridge, &anchor);
    // ref = target + 3.0s, media = ref + 4.5s => media = target + 7.5s
    assert!((composed.segments[0].shift_ms - 7_500.0).abs() <= 400.0);
    assert_eq!(
        SubtitleBridge::opensubtitles_fallback_url("movie", "tt0133093"),
        "https://opensubtitles-v3.strem.io/subtitles/movie/tt0133093.json"
    );

    // Token merging check.
    let merged = merge_asr_tokens(
        &["▁com".to_owned(), "man".to_owned(), "der".to_owned(), "▁shep".to_owned(), "ard".to_owned()],
        &[1.0, 1.1, 1.2, 1.5, 1.7],
    );
    assert_eq!(merged, vec![(1.0, "commander".to_owned()), (1.5, "shepard".to_owned())]);

    // Pinned model specs & single-arch runner spec verified via LazyBinaryManager.
    let model_specs = asr_ort_pack_specs(None, None, false);
    assert_eq!(model_specs.len(), 4);
    assert_eq!(model_specs[0].filename, "encoder.int8.ort");
    assert_eq!(
        model_specs[0].expected_sha256_hex,
        "c35d7f458e9c0dd87e3d0b4399cc19c5345549d0b8bc9947aec902b82afb5bb2"
    );

    let payload = b"mock-sherpa-onnx-offline-binary".to_vec();
    let sha = hex::encode(Sha256::digest(&payload));
    let (pack_url, _) = spawn_range_server(payload, true, "\"bin\"", false).await;
    let runner_spec = sherpa_runner_pack_spec(
        "windows",
        "x64",
        &pack_url,
        &sha,
        None,
        None,
        1024 * 1024,
        true,
    );
    assert_eq!(runner_spec.version, SHERPA_ONNX_VERSION);
    assert_eq!(runner_spec.filename, "sherpa-onnx-offline-windows-x64.exe");

    let tmp_dir = std::env::temp_dir().join(format!("nuvio-autosync-pack-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let mgr = LazyBinaryManager::new(&tmp_dir);
    let installed = mgr.ensure_installed(&runner_spec, |_| {}).await.expect("install pack");
    assert!(installed.binary_path.is_file());
    mgr.remove_pack(&runner_spec.pack_name).expect("remove pack");
    let _ = std::fs::remove_dir_all(&tmp_dir);
}
