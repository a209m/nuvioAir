//! AudioSync Layer 2: lazy single-arch `sherpa-onnx` v1.13.8 subprocess runner +
//! Zipformer int8 model specs (`nuvio_core::LazyBinaryManager`), `WordAnchorMatcher`,
//! and English `SubtitleBridge` (`opensubtitles-v3.strem.io` fallback).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::Duration;

use nuvio_core::PackDownloadSpec;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use crate::audio_sync::{SubtitleAudioAligner, SubtitleSpeechTrack, SubtitleSyncModel};
use crate::types::{AutoSyncError, CueInterval};

pub const SHERPA_ONNX_VERSION: &str = "1.13.8";
pub const ASR_ONNX_VERSION: &str = "gigaspeech-2023-12-12";
pub const ASR_ORT_VERSION: &str = "gigaspeech-2023-12-12-ort-v1";
pub const ASR_DOWNLOAD_MB: u64 = 74;
pub const OPENSUBTITLES_FALLBACK_URL: &str = "https://opensubtitles-v3.strem.io";
pub const MAX_FALLBACK_REFERENCES: usize = 6;
const MAX_ASR_PIPE_BYTES: u64 = 16 * 1024 * 1024;

pub const ORT_RELEASE_BASE_URL: &str =
    "https://github.com/NuvioMedia/speech-models/releases/download/gigaspeech-2023-12-12-ort-v1/";
pub const ONNX_RELEASE_BASE_URL: &str =
    "https://huggingface.co/k2-fsa/sherpa-onnx-zipformer-gigaspeech-2023-12-12/resolve/f7515a672ffb69232794aaaa44a0a360f7f25cd1/";

/// Pinned model asset metadata verbatim from `AsrModelFiles.kt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AsrModelAsset {
    pub name: &'static str,
    pub size_bytes: usize,
    pub sha256_hex: &'static str,
}

pub const OPTIMIZED_ORT_ASSETS: [AsrModelAsset; 4] = [
    AsrModelAsset {
        name: "encoder.int8.ort",
        size_bytes: 72_881_256,
        sha256_hex: "c35d7f458e9c0dd87e3d0b4399cc19c5345549d0b8bc9947aec902b82afb5bb2",
    },
    AsrModelAsset {
        name: "decoder.int8.ort",
        size_bytes: 547_512,
        sha256_hex: "ec8ef35b880d1dfaf665bd790ce80b416e5334a78d45527f2049ee30a65cd60b",
    },
    AsrModelAsset {
        name: "joiner.int8.ort",
        size_bytes: 262_152,
        sha256_hex: "e02f89cd9a95afc7d02bcadf466cc9003ca5b2b1fd88ee7e6ffd14c35e713639",
    },
    AsrModelAsset {
        name: "tokens.txt",
        size_bytes: 5_020,
        sha256_hex: "0ef7d736bf4de3ef947292e4b119ef13f6808cd5f3aec225a843a7135ac1c2ce",
    },
];

pub const LEGACY_ONNX_ASSETS: [AsrModelAsset; 4] = [
    AsrModelAsset {
        name: "encoder.int8.onnx",
        size_bytes: 72_850_738,
        sha256_hex: "d3eff4b1bd747bd781a47966795988539227d05638524b0313f26d3a166962d7",
    },
    AsrModelAsset {
        name: "decoder.int8.onnx",
        size_bytes: 540_688,
        sha256_hex: "2b0580feb757696fa929922670b7126aaee609630349a1809fd5a2aee926d56e",
    },
    AsrModelAsset {
        name: "joiner.int8.onnx",
        size_bytes: 259_417,
        sha256_hex: "80160e45cca71dd52f6b0a6d3d12be18126f5308b2d4ba03f001300fea377c64",
    },
    OPTIMIZED_ORT_ASSETS[3],
];

/// Builds `PackDownloadSpec` entries for the 4 pinned int8 Zipformer ORT assets
/// managed by `nuvio_core::LazyBinaryManager` (fail-closed SHA-256 + optional Ed25519).
pub fn asr_ort_pack_specs(
    verifying_key_hex: Option<&str>,
    signatures_hex: Option<[&str; 4]>,
    allow_private_network: bool,
) -> Vec<PackDownloadSpec> {
    OPTIMIZED_ORT_ASSETS
        .iter()
        .enumerate()
        .map(|(idx, asset)| PackDownloadSpec {
            pack_name: format!("sherpa-model-{ASR_ORT_VERSION}"),
            version: ASR_ORT_VERSION.to_owned(),
            filename: asset.name.to_owned(),
            download_url: format!("{ORT_RELEASE_BASE_URL}{}", asset.name),
            expected_sha256_hex: asset.sha256_hex.to_owned(),
            expected_ed25519_sig_hex: signatures_hex.map(|s| s[idx].to_owned()),
            verifying_key_hex: verifying_key_hex.map(str::to_owned),
            max_bytes: asset.size_bytes,
            allow_private_network,
        })
        .collect()
}

/// Builds a single-arch `sherpa-onnx` v1.13.8 subprocess runner `PackDownloadSpec`.
/// Never bundles universal fat binaries; verifies SHA-256 + Ed25519 before atomic rename.
pub fn sherpa_runner_pack_spec(
    target_os: &str,
    target_arch: &str,
    download_url: &str,
    expected_sha256_hex: &str,
    expected_ed25519_sig_hex: Option<&str>,
    verifying_key_hex: Option<&str>,
    max_bytes: usize,
    allow_private_network: bool,
) -> PackDownloadSpec {
    let ext = if target_os.eq_ignore_ascii_case("windows") {
        ".exe"
    } else {
        ""
    };
    PackDownloadSpec {
        pack_name: format!("sherpa-onnx-{target_os}-{target_arch}"),
        version: SHERPA_ONNX_VERSION.to_owned(),
        filename: format!("sherpa-onnx-offline-{target_os}-{target_arch}{ext}"),
        download_url: download_url.to_owned(),
        expected_sha256_hex: expected_sha256_hex.to_owned(),
        expected_ed25519_sig_hex: expected_ed25519_sig_hex.map(str::to_owned),
        verifying_key_hex: verifying_key_hex.map(str::to_owned),
        max_bytes,
        allow_private_network,
    }
}

/// One ASR-transcribed word with media timestamp in seconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeardWord {
    pub time_sec: f64,
    pub text: String,
    pub segment: usize,
    pub key: String,
}

impl HeardWord {
    pub fn new(time_sec: f64, text: impl Into<String>, segment: usize) -> Self {
        let raw = text.into();
        let key = WordAnchorMatcher::normalize(&raw);
        Self {
            time_sec,
            text: raw,
            segment,
            key,
        }
    }
}

/// Injectable async ASR backend trait (implemented by `SherpaSubprocessBackend` and mocks).
pub trait AsrBackend: Send + Sync {
    fn transcribe(
        &self,
        samples_16k_mono: &[f32],
        segment_id: usize,
        segment_start_sec: f64,
    ) -> impl Future<Output = Result<Vec<HeardWord>, AutoSyncError>> + Send;
}

/// Subprocess wrapper invoking lazy-installed `sherpa-onnx` v1.13.8 offline recognizer binary.
#[derive(Debug, Clone)]
pub struct SherpaSubprocessBackend {
    pub runner_binary: PathBuf,
    pub encoder_path: PathBuf,
    pub decoder_path: PathBuf,
    pub joiner_path: PathBuf,
    pub tokens_path: PathBuf,
    pub temp_dir: PathBuf,
    pub num_threads: usize,
    pub timeout: Duration,
}

#[derive(Debug, Deserialize)]
struct SherpaJsonOutput {
    #[serde(default)]
    tokens: Vec<String>,
    #[serde(default)]
    timestamps: Vec<f64>,
}

impl SherpaSubprocessBackend {
    pub fn build_command_args(&self, wav_path: &std::path::Path) -> Vec<String> {
        vec![
            format!("--encoder={}", self.encoder_path.display()),
            format!("--decoder={}", self.decoder_path.display()),
            format!("--joiner={}", self.joiner_path.display()),
            format!("--tokens={}", self.tokens_path.display()),
            format!("--num-threads={}", self.num_threads.clamp(1, 4)),
            "--decoding-method=greedy_search".to_owned(),
            wav_path.display().to_string(),
        ]
    }
}

struct TempWavGuard(PathBuf);

impl Drop for TempWavGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            const ERROR_SHARING_VIOLATION: i32 = 32;
            for attempt in 0..5 {
                match std::fs::remove_file(&self.0) {
                    Ok(()) => return,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
                    Err(err)
                        if (err.kind() == std::io::ErrorKind::PermissionDenied
                            || err.raw_os_error() == Some(ERROR_SHARING_VIOLATION))
                            && attempt < 4 =>
                    {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => return,
                }
            }
        }
        #[cfg(not(windows))]
        {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

impl AsrBackend for SherpaSubprocessBackend {
    async fn transcribe(
        &self,
        samples_16k_mono: &[f32],
        segment_id: usize,
        segment_start_sec: f64,
    ) -> Result<Vec<HeardWord>, AutoSyncError> {
        if samples_16k_mono.is_empty() {
            return Ok(Vec::new());
        }
        tokio::fs::create_dir_all(&self.temp_dir).await?;
        let wav_path = create_and_write_unique_wav(&self.temp_dir, segment_id, samples_16k_mono)?;
        let wav_guard = TempWavGuard(wav_path.clone());

        let mut cmd = Command::new(&self.runner_binary);
        cmd.args(self.build_command_args(&wav_path))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| AutoSyncError::Asr(format!("failed to spawn sherpa-onnx: {e}")))?;
        let stdout_pipe = child
            .stdout
            .take()
            .ok_or_else(|| AutoSyncError::Asr("sherpa-onnx stdout pipe missing".to_owned()))?;
        let stderr_pipe = child
            .stderr
            .take()
            .ok_or_else(|| AutoSyncError::Asr("sherpa-onnx stderr pipe missing".to_owned()))?;

        let read_bounded = |pipe: tokio::process::ChildStdout| async move {
            let mut buf = Vec::new();
            pipe.take(MAX_ASR_PIPE_BYTES + 1).read_to_end(&mut buf).await?;
            if buf.len() as u64 > MAX_ASR_PIPE_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "sherpa-onnx stdout exceeded maximum allowed size",
                ));
            }
            Ok::<_, std::io::Error>(buf)
        };
        let read_bounded_err = |pipe: tokio::process::ChildStderr| async move {
            let mut buf = Vec::new();
            pipe.take(MAX_ASR_PIPE_BYTES + 1).read_to_end(&mut buf).await?;
            if buf.len() as u64 > MAX_ASR_PIPE_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "sherpa-onnx stderr exceeded maximum allowed size",
                ));
            }
            Ok::<_, std::io::Error>(buf)
        };

        let wait_future = async {
            let (status, stdout_buf, stderr_buf) = tokio::try_join!(
                child.wait(),
                read_bounded(stdout_pipe),
                read_bounded_err(stderr_pipe),
            )?;
            Ok::<_, std::io::Error>((status, stdout_buf, stderr_buf))
        };
        let outcome = tokio::time::timeout(self.timeout, wait_future).await;
        let (status, stdout_buf, _stderr_buf) = match outcome {
            Ok(Ok(res)) => res,
            Ok(Err(e)) => {
                let _ = child.kill().await;
                drop(wav_guard);
                return Err(AutoSyncError::Asr(format!("failed to run sherpa-onnx: {e}")));
            }
            Err(_) => {
                // Explicitly terminate and reap before releasing the WAV file on Windows.
                let _ = child.kill().await;
                drop(wav_guard);
                return Err(AutoSyncError::Timeout(self.timeout));
            }
        };
        drop(wav_guard);
        if !status.success() {
            return Err(AutoSyncError::Asr(format!(
                "sherpa-onnx exited with {status}"
            )));
        }
        let stdout = String::from_utf8_lossy(&stdout_buf);
        let json_line = stdout
            .lines()
            .rev()
            .find(|l| l.trim_start().starts_with('{'))
            .ok_or_else(|| AutoSyncError::Asr("missing JSON result line from sherpa-onnx".to_owned()))?;
        let parsed: SherpaJsonOutput = serde_json::from_str(json_line)
            .map_err(|e| AutoSyncError::Asr(format!("invalid sherpa-onnx JSON: {e}")))?;
        Ok(merge_asr_tokens(&parsed.tokens, &parsed.timestamps)
            .into_iter()
            .map(|(t, w)| HeardWord::new(segment_start_sec + t, w, segment_id))
            .collect())
    }
}

/// Merges SentencePiece subword tokens (`▁` or leading space) into word timestamps.
pub fn merge_asr_tokens(tokens: &[String], timestamps: &[f64]) -> Vec<(f64, String)> {
    let mut words = Vec::new();
    let mut cur_word = String::new();
    let mut cur_time = 0.0f64;
    for (tok, &ts) in tokens.iter().zip(timestamps.iter()) {
        let starts_new = tok.starts_with(' ') || tok.starts_with('\u{2581}');
        let piece = tok.trim_start_matches([' ', '\u{2581}']);
        if piece.is_empty() {
            continue;
        }
        if starts_new && !cur_word.is_empty() {
            words.push((cur_time, std::mem::take(&mut cur_word)));
        }
        if cur_word.is_empty() {
            cur_time = ts;
        }
        cur_word.push_str(piece);
    }
    if !cur_word.is_empty() {
        words.push((cur_time, cur_word));
    }
    words
}

fn create_and_write_unique_wav(
    temp_dir: &std::path::Path,
    segment_id: usize,
    samples: &[f32],
) -> Result<PathBuf, AutoSyncError> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static ASR_WAV_NONCE: AtomicU64 = AtomicU64::new(0);
    let buf = encode_wav_16k_mono_pcm16(samples)?;
    let pid = std::process::id();
    for _ in 0..16 {
        let seq = ASR_WAV_NONCE.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = temp_dir.join(format!("nuvio_asr_{pid}_{nanos}_{seq}_{segment_id}.wav"));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&path) {
            Ok(mut file) => {
                if let Err(err) = file.write_all(&buf).and_then(|()| file.flush()) {
                    drop(file);
                    let _ = std::fs::remove_file(&path);
                    return Err(AutoSyncError::Io(err));
                }
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(AutoSyncError::Io(e)),
        }
    }
    Err(AutoSyncError::Asr(
        "failed to allocate unique temp WAV file".to_owned(),
    ))
}

fn encode_wav_16k_mono_pcm16(samples: &[f32]) -> Result<Vec<u8>, AutoSyncError> {
    let byte_len = samples
        .len()
        .checked_mul(2)
        .ok_or_else(|| AutoSyncError::Asr("WAV sample buffer size overflow".to_owned()))?;
    let data_len = u32::try_from(byte_len)
        .map_err(|_| AutoSyncError::Asr("WAV data length exceeds u32::MAX".to_owned()))?;
    let riff_size = data_len
        .checked_add(36)
        .ok_or_else(|| AutoSyncError::Asr("WAV RIFF size exceeds u32::MAX".to_owned()))?;
    let total_cap = 44usize
        .checked_add(byte_len)
        .ok_or_else(|| AutoSyncError::Asr("WAV buffer capacity overflow".to_owned()))?;
    let mut buf = Vec::with_capacity(total_cap);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&riff_size.to_le_bytes());
    buf.extend_from_slice(b"WAVEfmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
    buf.extend_from_slice(&1u16.to_le_bytes()); // mono
    buf.extend_from_slice(&16_000u32.to_le_bytes());
    buf.extend_from_slice(&32_000u32.to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_len.to_le_bytes());
    for &s in samples {
        let q = (s.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
        buf.extend_from_slice(&q.to_le_bytes());
    }
    Ok(buf)
}

/// Result of aligning ASR word timestamps against a subtitle file.
#[derive(Debug, Clone, PartialEq)]
pub struct AnchorFit {
    pub scale: f64,
    pub shift_sec: f64,
    pub score: f64,
    pub segments: usize,
    pub runner_up: f64,
    pub span_sec: f64,
    pub anchor_sec: f64,
    pub first_sec: f64,
    pub last_sec: f64,
}

impl AnchorFit {
    pub const MIN_SEGMENTS: usize = 3;
    pub const MIN_SCORE: f64 = 3.0;
    pub const RATIO: f64 = 2.5;

    pub fn is_confident(&self) -> bool {
        self.segments >= Self::MIN_SEGMENTS
            && self.score >= Self::MIN_SCORE
            && self.score >= Self::RATIO * self.runner_up.max(0.5)
    }

    pub fn to_sync_model(&self) -> SubtitleSyncModel {
        SubtitleSyncModel::single(self.scale, self.shift_sec * 1_000.0)
    }
}

const MAX_SHIFT_SEC: f64 = 60.0;
const WINDOW_SEC: f64 = 0.7;
const MAX_OCCURRENCES: usize = 6;
const MIN_RATE_SPAN_SEC: f64 = 180.0;
const MIN_RATE_SEGMENTS: usize = 5;
const LOCAL_WINDOW_SEC: f64 = 120.0;
const RATE_MARGIN: f64 = 1.3;
const WEIGHT_UNITS: i64 = 60;
const PLACE_CAP_UNITS: i64 = 90;
const RATE_CANDIDATES: [f64; 6] = [
    24_000.0 / 23_976.0,
    23_976.0 / 24_000.0,
    25.0 / 23.976,
    23.976 / 25.0,
    25.0 / 24.0,
    24.0 / 25.0,
];

static STOP_WORDS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    "the a an and or but to of in on at for is it i you he she we they me my your our his her its \
     be are was were am do did not no yes so that this with as what who how why oh uh um"
        .split(' ')
        .collect()
});

struct SubWord {
    time_sec: f64,
    word: String,
    first_in_cue: bool,
}

struct Vote {
    media_sec: f64,
    sub_sec: f64,
    units: i64,
    segment: usize,
    place: usize,
    first: bool,
}

/// Exact Rust port of `WordAnchorMatcher.kt`.
pub struct WordAnchorMatcher {
    words: Vec<SubWord>,
    index: HashMap<String, Vec<usize>>,
}

impl WordAnchorMatcher {
    pub fn from_cues(cues: &[CueInterval]) -> Self {
        let mut sorted = cues.to_vec();
        sorted.sort_by_key(|c| c.start_ms);
        let mut words = Vec::new();
        let mut index: HashMap<String, Vec<usize>> = HashMap::new();
        for cue in sorted {
            let tokens = Self::tokenize(&cue.text);
            if tokens.is_empty() {
                continue;
            }
            let dur_ms = (cue.end_ms - cue.start_ms).max(1) as f64;
            let t_len = tokens.len() as f64;
            for (k, word) in tokens.into_iter().enumerate() {
                let time_sec = (cue.start_ms as f64 + dur_ms * k as f64 / t_len) / 1_000.0;
                let pos = words.len();
                index.entry(word.clone()).or_default().push(pos);
                words.push(SubWord {
                    time_sec,
                    word,
                    first_in_cue: k == 0,
                });
            }
        }
        Self { words, index }
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    pub fn normalize(word: &str) -> String {
        word.chars()
            .filter(|c| c.is_alphanumeric() || *c == '\'')
            .flat_map(char::to_lowercase)
            .collect::<String>()
            .trim_matches('\'')
            .to_owned()
    }

    pub fn tokenize(text: &str) -> Vec<String> {
        let stripped = strip_markup_tags(text);
        stripped
            .split_whitespace()
            .map(Self::normalize)
            .filter(|w| !w.is_empty())
            .collect()
    }

    pub fn fit(&self, heard: &[HeardWord], max_shift_sec: f64) -> Option<AnchorFit> {
        let (votes, seg_count, place_count) = self.build_votes(heard);
        if votes.is_empty() {
            return None;
        }
        let unit = cluster(&votes, seg_count, place_count, 1.0, max_shift_sec, None);
        let min_m = votes.iter().map(|v| v.media_sec).fold(f64::INFINITY, f64::min);
        let max_m = votes
            .iter()
            .map(|v| v.media_sec)
            .fold(f64::NEG_INFINITY, f64::max);
        if max_m - min_m < MIN_RATE_SPAN_SEC {
            return unit;
        }
        let unit_score = unit.as_ref().map(|u| u.score).unwrap_or(0.0);
        let mut best = unit.clone();
        for &scale in &RATE_CANDIDATES {
            if let Some(fit) = cluster(&votes, seg_count, place_count, scale, max_shift_sec, None)
                && fit.segments >= MIN_RATE_SEGMENTS
                && fit.score > best.as_ref().map(|b| b.score).unwrap_or(0.0) * RATE_MARGIN
                && fit.score > unit_score * RATE_MARGIN
            {
                best = Some(fit);
            }
        }
        if best != unit {
            return best;
        }
        let unit_by_place = cluster(
            &votes,
            seg_count,
            place_count,
            1.0,
            max_shift_sec,
            Some(PLACE_CAP_UNITS),
        );
        let u_place_score = unit_by_place.as_ref().map(|u| u.score).unwrap_or(0.0);
        let mut by_place: Option<AnchorFit> = None;
        for &scale in &RATE_CANDIDATES {
            if let Some(fit) = cluster(
                &votes,
                seg_count,
                place_count,
                scale,
                max_shift_sec,
                Some(PLACE_CAP_UNITS),
            ) && fit.segments >= MIN_RATE_SEGMENTS
                && fit.span_sec >= MIN_RATE_SPAN_SEC
                && fit.is_confident()
                && fit.score > by_place.as_ref().map(|b| b.score).unwrap_or(0.0) * RATE_MARGIN
                && fit.score > u_place_score * RATE_MARGIN
            {
                by_place = Some(fit);
            }
        }
        by_place.or(unit)
    }

    fn build_votes(&self, heard: &[HeardWord]) -> (Vec<Vote>, usize, usize) {
        let mut votes = Vec::new();
        let mut seg_map: HashMap<usize, usize> = HashMap::new();
        let mut place_map: HashMap<i64, usize> = HashMap::new();

        for (i, h) in heard.iter().enumerate() {
            if h.key.chars().count() < 3 || STOP_WORDS.contains(h.key.as_str()) {
                continue;
            }
            let Some(occurrences) = self.index.get(&h.key) else {
                continue;
            };
            if occurrences.len() > MAX_OCCURRENCES {
                continue;
            }
            let next = heard.get(i + 1);
            let prev = i.checked_sub(1).and_then(|pi| heard.get(pi));
            let next_seg = seg_map.len();
            let seg_idx = *seg_map.entry(h.segment).or_insert(next_seg);
            let next_place = place_map.len();
            let place_idx = *place_map
                .entry((h.time_sec / LOCAL_WINDOW_SEC) as i64)
                .or_insert(next_place);

            for &j in occurrences {
                let mut weight = WEIGHT_UNITS / occurrences.len() as i64;
                if let Some(n) = next
                    && n.segment == h.segment
                    && self.words.get(j + 1).is_some_and(|w| w.word == n.key)
                {
                    weight += WEIGHT_UNITS;
                }
                if let Some(p) = prev
                    && p.segment == h.segment
                    && j > 0
                    && self.words.get(j - 1).is_some_and(|w| w.word == p.key)
                {
                    weight += WEIGHT_UNITS;
                }
                votes.push(Vote {
                    media_sec: h.time_sec,
                    sub_sec: self.words[j].time_sec,
                    units: weight,
                    segment: seg_idx,
                    place: place_idx,
                    first: self.words[j].first_in_cue,
                });
            }
        }
        (votes, seg_map.len(), place_map.len())
    }
}

struct Tally {
    per_seg: Vec<usize>,
    per_place: Vec<i64>,
    cap: Option<i64>,
    segments: usize,
    units: i64,
}

impl Tally {
    fn new(seg_count: usize, place_count: usize, cap: Option<i64>) -> Self {
        Self {
            per_seg: vec![0; seg_count],
            per_place: if cap.is_some() {
                vec![0; place_count]
            } else {
                Vec::new()
            },
            cap,
            segments: 0,
            units: 0,
        }
    }

    fn add(&mut self, v: &Vote) {
        if self.per_seg[v.segment] == 0 {
            self.segments += 1;
        }
        self.per_seg[v.segment] += 1;
        if let Some(cap) = self.cap {
            let old = self.per_place[v.place];
            let new = old + v.units;
            self.per_place[v.place] = new;
            self.units += new.min(cap) - old.min(cap);
        } else {
            self.units += v.units;
        }
    }

    fn remove(&mut self, v: &Vote) {
        self.per_seg[v.segment] -= 1;
        if self.per_seg[v.segment] == 0 {
            self.segments -= 1;
        }
        if let Some(cap) = self.cap {
            let old = self.per_place[v.place];
            let new = old - v.units;
            self.per_place[v.place] = new;
            self.units += new.min(cap) - old.min(cap);
        } else {
            self.units -= v.units;
        }
    }
}

fn cluster(
    votes: &[Vote],
    seg_count: usize,
    place_count: usize,
    scale: f64,
    max_shift_sec: f64,
    place_cap: Option<i64>,
) -> Option<AnchorFit> {
    let mut kept: Vec<(usize, f64)> = votes
        .iter()
        .enumerate()
        .filter_map(|(i, v)| {
            let shift = v.media_sec - scale * v.sub_sec;
            (shift.abs() <= max_shift_sec).then_some((i, shift))
        })
        .collect();
    if kept.is_empty() {
        return None;
    }
    kept.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));

    let mut tally = Tally::new(seg_count, place_count, place_cap);
    let mut best_score = -1i64;
    let mut best_from = 0usize;
    let mut best_to = 0usize;
    let mut best_segs = 0usize;
    let mut from = 0usize;

    for to in 0..kept.len() {
        tally.add(&votes[kept[to].0]);
        while kept[to].1 - kept[from].1 > WINDOW_SEC {
            tally.remove(&votes[kept[from].0]);
            from += 1;
        }
        let score = tally.units * (tally.segments.min(6) as i64);
        if score > best_score {
            best_score = score;
            best_from = from;
            best_to = to;
            best_segs = tally.segments;
        }
    }

    let mut firsts = Vec::new();
    let mut all_shifts = Vec::with_capacity(best_to - best_from + 1);
    let mut times = Vec::with_capacity(best_to - best_from + 1);
    for &(vi, shift) in &kept[best_from..=best_to] {
        all_shifts.push(shift);
        times.push(votes[vi].media_sec);
        if votes[vi].first {
            firsts.push(shift);
        }
    }
    let center = if firsts.len() >= 2 {
        median_f64(&mut firsts)
    } else {
        median_f64(&mut all_shifts)
    };

    let far: Vec<(usize, f64)> = kept
        .iter()
        .copied()
        .filter(|&(_, s)| (s - center).abs() > 2.0)
        .collect();
    let mut far_tally = Tally::new(seg_count, place_count, place_cap);
    let mut runner_up_units = 0i64;
    let mut f = 0usize;
    for t in 0..far.len() {
        far_tally.add(&votes[far[t].0]);
        while far[t].1 - far[f].1 > WINDOW_SEC {
            far_tally.remove(&votes[far[f].0]);
            f += 1;
        }
        if far_tally.units > runner_up_units {
            runner_up_units = far_tally.units;
        }
    }
    let min_t = times.iter().copied().fold(f64::INFINITY, f64::min);
    let max_t = times.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let anchor = median_f64(&mut times);

    Some(AnchorFit {
        scale,
        shift_sec: center,
        score: best_score as f64 / (WEIGHT_UNITS * 6) as f64,
        segments: best_segs,
        runner_up: runner_up_units as f64 / WEIGHT_UNITS as f64,
        span_sec: max_t - min_t,
        anchor_sec: anchor,
        first_sec: min_t,
        last_sec: max_t,
    })
}

fn strip_markup_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '<' || ch == '{' {
            let close = if ch == '<' { '>' } else { '}' };
            for inner in chars.by_ref() {
                if inner == close {
                    break;
                }
            }
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out
}

fn median_f64(vals: &mut [f64]) -> f64 {
    vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = vals.len();
    if n.is_multiple_of(2) {
        (vals[n / 2 - 1] + vals[n / 2]) * 0.5
    } else {
        vals[n / 2]
    }
}

/// Bridge transform mapping target subtitle time -> English reference subtitle time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BridgeFit {
    pub scale: f64,
    pub shift_sec: f64,
    pub peak: f64,
    pub prominence: f64,
}

/// Timing-only subtitle bridge enabling non-English subtitles to lock via an English reference
/// (`opensubtitles-v3.strem.io` fallback up to 6 references).
pub struct SubtitleBridge;

impl SubtitleBridge {
    pub const MIN_PROMINENCE: f64 = 0.15;
    pub const MIN_PEAK: f64 = 0.35;

    pub fn align(
        target: &SubtitleSpeechTrack,
        reference: &SubtitleSpeechTrack,
    ) -> Option<BridgeFit> {
        if target.is_empty() || reference.is_empty() {
            return None;
        }
        let end_ms = *reference.ends_ms.iter().max()?;
        if end_ms <= 0 {
            return None;
        }
        let frame_f64 = end_ms as f64 / crate::audio_sync::FRAME_DURATION_MS;
        if !frame_f64.is_finite()
            || frame_f64 < 0.0
            || frame_f64 >= crate::audio_sync::MAX_TIMELINE_FRAMES as f64
        {
            return None;
        }
        let frames = frame_f64 as usize + 1;
        if frames > crate::audio_sync::MAX_TIMELINE_FRAMES {
            return None;
        }
        let mut coverage = vec![0.0f32; frames];
        reference.render_into_f32(&mut coverage, 0, 1.0);
        let seg = crate::audio_sync::SpeechSegment {
            from_frame: 0,
            probabilities: coverage,
        };
        let est = SubtitleAudioAligner::estimate(
            &[seg],
            target,
            &crate::audio_sync::CANDIDATE_FPS_SCALES,
            -MAX_SHIFT_SEC * 1_000.0,
            MAX_SHIFT_SEC * 1_000.0,
            0.0,
        )?;
        if est.at_search_edge || est.peak < Self::MIN_PEAK || est.prominence < Self::MIN_PROMINENCE
        {
            return None;
        }
        Some(BridgeFit {
            scale: est.scale,
            shift_sec: est.shift_ms / 1_000.0,
            peak: est.peak,
            prominence: est.prominence,
        })
    }

    /// Composes `ref = target * bridge.scale + bridge.shift` with
    /// `media = ref * anchor.scale + anchor.shift` into a single `SubtitleSyncModel`.
    pub fn compose_media_model(bridge: &BridgeFit, anchor: &AnchorFit) -> SubtitleSyncModel {
        let scale = bridge.scale * anchor.scale;
        let shift_ms = (bridge.shift_sec * anchor.scale + anchor.shift_sec) * 1_000.0;
        SubtitleSyncModel::single(scale, shift_ms)
    }

    /// Builds the `opensubtitles-v3.strem.io` subtitle fallback URL for a movie or episode.
    pub fn opensubtitles_fallback_url(content_type: &str, video_id: &str) -> String {
        format!("{OPENSUBTITLES_FALLBACK_URL}/subtitles/{content_type}/{video_id}.json")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct StopDirGuard {
        stop_file: PathBuf,
        dir: PathBuf,
    }

    impl Drop for StopDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::write(&self.stop_file, b"stop");
            for _ in 0..5 {
                if std::fs::remove_dir_all(&self.dir).is_ok() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    fn make_wait_runner(dir: &std::path::Path) -> (PathBuf, PathBuf) {
        let stop_file = dir.join("stop");
        #[cfg(windows)]
        let runner_binary = {
            // Pure cmd.exe loop with zero grandchild processes (no orphaned ping.exe).
            let script = dir.join("wait.cmd");
            std::fs::write(
                &script,
                "@echo off\r\n:loop\r\nif exist \"%~dp0stop\" exit /b 0\r\ngoto loop\r\n",
            )
            .unwrap();
            script
        };
        #[cfg(not(windows))]
        let runner_binary = {
            use std::os::unix::fs::PermissionsExt;
            let script = dir.join("wait.sh");
            std::fs::write(&script, "#!/bin/sh\nsleep 30\n").unwrap();
            let mut perms = std::fs::metadata(&script).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&script, perms).unwrap();
            script
        };
        (runner_binary, stop_file)
    }

    #[tokio::test]
    async fn dropped_transcribe_future_removes_temp_wav() {
        let dir = std::env::temp_dir().join(format!(
            "nuvio_asr_guard_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (runner_binary, stop_file) = make_wait_runner(&dir);
        let _cleanup = StopDirGuard {
            stop_file,
            dir: dir.clone(),
        };

        let backend = SherpaSubprocessBackend {
            runner_binary,
            encoder_path: dir.join("enc"),
            decoder_path: dir.join("dec"),
            joiner_path: dir.join("join"),
            tokens_path: dir.join("tok"),
            temp_dir: dir.clone(),
            num_threads: 1,
            timeout: Duration::from_secs(30),
        };
        let prefix = format!("nuvio_asr_{}_", std::process::id());
        let suffix = "_77.wav";
        let find_wav = || -> Option<PathBuf> {
            std::fs::read_dir(&dir).ok()?.flatten().find_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                (name.starts_with(&prefix) && name.ends_with(suffix)).then(|| e.path())
            })
        };

        let samples = vec![0.1f32; 1600];
        let mut fut = Box::pin(backend.transcribe(&samples, 77, 0.0));
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let wav_path = tokio::select! {
            res = &mut fut => panic!("wait runner exited unexpectedly: {res:?}"),
            found = async {
                loop {
                    if let Some(p) = find_wav() {
                        return p;
                    }
                    if tokio::time::Instant::now() >= deadline {
                        panic!("temp wav file was never created before deadline");
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            } => found,
        };
        assert!(wav_path.exists());
        drop(fut);
        assert!(
            !wav_path.exists(),
            "TempWavGuard must remove temp wav on future drop/cancel"
        );
    }

    #[tokio::test]
    async fn transcribe_timeout_kills_child_and_removes_temp_wav() {
        let dir = std::env::temp_dir().join(format!(
            "nuvio_asr_timeout_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (runner_binary, stop_file) = make_wait_runner(&dir);
        let _cleanup = StopDirGuard {
            stop_file,
            dir: dir.clone(),
        };

        let backend = SherpaSubprocessBackend {
            runner_binary,
            encoder_path: dir.join("enc"),
            decoder_path: dir.join("dec"),
            joiner_path: dir.join("join"),
            tokens_path: dir.join("tok"),
            temp_dir: dir.clone(),
            num_threads: 1,
            timeout: Duration::from_millis(150),
        };
        let samples = vec![0.1f32; 1600];
        let err = backend
            .transcribe(&samples, 88, 0.0)
            .await
            .expect_err("expected timeout error");
        assert!(
            matches!(err, AutoSyncError::Timeout(_)),
            "expected Timeout error, got {err:?}"
        );
        let prefix = format!("nuvio_asr_{}_", std::process::id());
        let leftover: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                name.starts_with(&prefix) && name.ends_with("_88.wav")
            })
            .collect();
        assert!(
            leftover.is_empty(),
            "temp wav must be removed after killing timed-out child: {leftover:?}"
        );
    }

    #[tokio::test]
    async fn concurrent_transcribe_same_segment_id_uses_distinct_temp_wavs() {
        let dir = std::env::temp_dir().join(format!(
            "nuvio_asr_concurrent_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (runner_binary, stop_file) = make_wait_runner(&dir);
        let _cleanup = StopDirGuard {
            stop_file,
            dir: dir.clone(),
        };

        let backend = SherpaSubprocessBackend {
            runner_binary,
            encoder_path: dir.join("enc"),
            decoder_path: dir.join("dec"),
            joiner_path: dir.join("join"),
            tokens_path: dir.join("tok"),
            temp_dir: dir.clone(),
            num_threads: 1,
            timeout: Duration::from_secs(30),
        };
        let prefix = format!("nuvio_asr_{}_", std::process::id());
        let count_wavs = || -> Vec<PathBuf> {
            std::fs::read_dir(&dir)
                .ok()
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    (name.starts_with(&prefix) && name.ends_with("_42.wav")).then(|| e.path())
                })
                .collect()
        };

        let samples = vec![0.2f32; 800];
        let mut f1 = Box::pin(backend.transcribe(&samples, 42, 0.0));
        let mut f2 = Box::pin(backend.transcribe(&samples, 42, 0.0));
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        tokio::select! {
            r = &mut f1 => panic!("f1 exited early: {r:?}"),
            r = &mut f2 => panic!("f2 exited early: {r:?}"),
            wavs = async {
                loop {
                    let found = count_wavs();
                    if found.len() == 2 {
                        return found;
                    }
                    if tokio::time::Instant::now() >= deadline {
                        panic!("expected 2 distinct wav files, saw {}", found.len());
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            } => {
                assert_ne!(wavs[0], wavs[1]);
            }
        }
        drop(f1);
        drop(f2);
        assert!(count_wavs().is_empty());
    }

    #[test]
    fn subtitle_bridge_rejects_non_positive_and_extreme_end_ms() {
        for bad_end in [i64::MIN, -5, 0, i64::MAX] {
            let track = SubtitleSpeechTrack {
                starts_ms: vec![0],
                ends_ms: vec![bad_end],
            };
            assert!(
                SubtitleBridge::align(&track, &track).is_none(),
                "must reject end_ms={bad_end}"
            );
        }
    }
}
