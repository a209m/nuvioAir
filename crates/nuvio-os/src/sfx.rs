use std::f32::consts::TAU;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use nuvio_core::AppError;
use rodio::{OutputStream, Sink, buffer::SamplesBuffer};
use serde::{Deserialize, Serialize};

pub const SFX_GAIN_DB: f32 = -15.0;
/// Linear amplitude for `-15.0 dB` (`10^(-15/20)`).
pub const SFX_GAIN_LINEAR: f32 = 0.17782794;
pub const NAVIGATE_DEBOUNCE: Duration = Duration::from_millis(60);
pub const SYNTH_SAMPLE_RATE: u32 = 44_100;

const NAVIGATE_WAV: &[u8] = include_bytes!("../../../assets/sfx/navigate.wav");
const SELECT_WAV: &[u8] = include_bytes!("../../../assets/sfx/select.wav");
const BACK_WAV: &[u8] = include_bytes!("../../../assets/sfx/back.wav");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SfxKind {
    Navigate,
    Select,
    Back,
}

impl SfxKind {
    pub const fn wav_bytes(self) -> &'static [u8] {
        match self {
            Self::Navigate => NAVIGATE_WAV,
            Self::Select => SELECT_WAV,
            Self::Back => BACK_WAV,
        }
    }
}

/// Parses a standard mono 16-bit PCM RIFF/WAVE payload into `(sample_rate, samples)`.
pub fn parse_wav_pcm_mono_i16(bytes: &[u8]) -> Result<(u32, Vec<i16>), AppError> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(AppError::InvalidArgument("invalid RIFF/WAVE header".into()));
    }

    let mut pos = 12;
    let mut sample_rate: Option<u32> = None;
    let mut data_slice: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let chunk_id = &bytes[pos..pos + 4];
        let chunk_len = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        pos += 8;
        let end = pos
            .checked_add(chunk_len)
            .filter(|&e| e <= bytes.len())
            .ok_or_else(|| AppError::InvalidArgument("truncated WAV chunk".into()))?;
        let chunk = &bytes[pos..end];

        match chunk_id {
            b"fmt " => {
                if chunk.len() < 16 {
                    return Err(AppError::InvalidArgument("truncated WAV fmt chunk".into()));
                }
                let audio_format = u16::from_le_bytes([chunk[0], chunk[1]]);
                let channels = u16::from_le_bytes([chunk[2], chunk[3]]);
                let sr = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
                let bits_per_sample = u16::from_le_bytes([chunk[14], chunk[15]]);
                if audio_format != 1 || channels != 1 || bits_per_sample != 16 || sr == 0 {
                    return Err(AppError::InvalidArgument(format!(
                        "unsupported WAV format: fmt={audio_format} ch={channels} sr={sr} bps={bits_per_sample}"
                    )));
                }
                sample_rate = Some(sr);
            }
            b"data" => {
                data_slice = Some(chunk);
            }
            _ => {}
        }

        // RIFF chunks are word-aligned (pad byte when length is odd).
        pos = end + (chunk_len & 1);
    }

    let sr = sample_rate.ok_or_else(|| AppError::InvalidArgument("missing WAV fmt chunk".into()))?;
    let raw = data_slice.ok_or_else(|| AppError::InvalidArgument("missing WAV data chunk".into()))?;
    if raw.len() % 2 != 0 {
        return Err(AppError::InvalidArgument("odd byte count in 16-bit PCM data".into()));
    }

    let samples = raw
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]))
        .collect();
    Ok((sr, samples))
}

/// Procedural 44.1 kHz mono PCM chirp fallback matching `a1` §4.4 formulas.
pub fn synthesize_chirp_pcm(kind: SfxKind) -> Vec<i16> {
    let sr = SYNTH_SAMPLE_RATE as f32;
    match kind {
        SfxKind::Navigate => {
            let count = (sr * 0.032) as usize;
            (0..count)
                .map(|i| {
                    let t = i as f32 / sr;
                    let s = (TAU * 1800.0 * t).sin() * (-t / 0.005).exp() * 0.12
                        + (TAU * 130.0 * t).sin() * (-t / 0.012).exp() * 0.14;
                    float_to_i16(s)
                })
                .collect()
        }
        SfxKind::Select => {
            let count = (sr * 0.090) as usize;
            let mut phase = 0.0f32;
            (0..count)
                .map(|i| {
                    let t = i as f32 / sr;
                    let frac = (t / 0.050).min(1.0);
                    let freq = 440.0 + (960.0 - 440.0) * frac;
                    phase += TAU * freq / sr;
                    let env = (t / 0.006).min(1.0) * (-t / 0.035).exp();
                    let s = (phase.sin() + 0.5 * (phase * 1.5).sin()) * env * 0.35;
                    float_to_i16(s)
                })
                .collect()
        }
        SfxKind::Back => {
            let count = (sr * 0.080) as usize;
            let mut phase = 0.0f32;
            (0..count)
                .map(|i| {
                    let t = i as f32 / sr;
                    let frac = (t / 0.060).min(1.0);
                    let freq = 580.0 + (290.0 - 580.0) * frac;
                    phase += TAU * freq / sr;
                    let env = (t / 0.005).min(1.0) * (-t / 0.028).exp();
                    let s = phase.sin() * env * 0.35;
                    float_to_i16(s)
                })
                .collect()
        }
    }
}

fn float_to_i16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16
}

/// Scales 16-bit PCM samples by a linear gain factor (e.g. [`SFX_GAIN_LINEAR`]).
pub fn apply_gain_i16(samples: &[i16], gain_linear: f32) -> Vec<i16> {
    samples
        .iter()
        .map(|&s| (f32::from(s) * gain_linear).clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16)
        .collect()
}

/// Loads bundled WAV bytes for `kind`, falling back to procedural PCM synth if decoding fails.
pub fn load_sfx_pcm(kind: SfxKind) -> (u32, Vec<i16>) {
    match parse_wav_pcm_mono_i16(kind.wav_bytes()) {
        Ok(decoded) => decoded,
        Err(err) => {
            tracing::warn!(?kind, %err, "bundled SFX WAV decode failed; using PCM synth fallback");
            (SYNTH_SAMPLE_RATE, synthesize_chirp_pcm(kind))
        }
    }
}

/// Debounces strictly `SfxKind::Navigate` by [`NAVIGATE_DEBOUNCE`] (`60 ms`).
#[derive(Debug, Default)]
pub struct SfxDebouncer {
    last_navigate_at: Option<Instant>,
}

impl SfxDebouncer {
    pub fn should_play(&mut self, kind: SfxKind, now: Instant) -> bool {
        if kind != SfxKind::Navigate {
            return true;
        }
        if let Some(prev) = self.last_navigate_at
            && now.duration_since(prev) < NAVIGATE_DEBOUNCE
        {
            return false;
        }
        self.last_navigate_at = Some(now);
        true
    }
}

/// Dedicated lazy `rodio` SFX worker playing bundled WAVs at `-15.0 dB` with graceful no-op
/// degradation when no audio output device is available. Spawns no worker and opens no OS audio
/// stream until the first sound is played; releases the stream after 30s idle.
const SFX_IDLE_DROP_TIMEOUT: Duration = Duration::from_secs(30);

struct SfxWorker {
    tx: mpsc::SyncSender<SfxKind>,
    handle: JoinHandle<()>,
}

pub struct SfxPlayer {
    worker: Mutex<Option<SfxWorker>>,
    enabled: Arc<AtomicBool>,
    debouncer: Mutex<SfxDebouncer>,
}

impl SfxPlayer {
    pub fn new(enabled: bool) -> Self {
        Self {
            worker: Mutex::new(None),
            enabled: Arc::new(AtomicBool::new(enabled)),
            debouncer: Mutex::new(SfxDebouncer::default()),
        }
    }

    #[cfg(test)]
    fn has_worker(&self) -> bool {
        self.worker.lock().map(|g| g.is_some()).unwrap_or(false)
    }

    fn spawn_worker() -> Option<SfxWorker> {
        let (tx, rx) = mpsc::sync_channel::<SfxKind>(16);
        let handle = thread::Builder::new()
            .name("nuvio-sfx".into())
            .spawn(move || {
                let nav = load_sfx_pcm(SfxKind::Navigate);
                let sel = load_sfx_pcm(SfxKind::Select);
                let back = load_sfx_pcm(SfxKind::Back);

                let mut stream: Option<(OutputStream, rodio::OutputStreamHandle)> = None;
                let mut active_sinks: Vec<Sink> = Vec::new();
                let mut no_device_logged = false;
                let mut next_device_probe: Option<std::time::Instant> = None;
                loop {
                    let next_kind = if stream.is_some() {
                        match rx.recv_timeout(SFX_IDLE_DROP_TIMEOUT) {
                            Ok(kind) => kind,
                            Err(mpsc::RecvTimeoutError::Timeout) => {
                                active_sinks.retain(|s| !s.empty());
                                if active_sinks.is_empty() {
                                    // Drop OutputStream to release WASAPI audio client buffers when idle.
                                    stream = None;
                                }
                                continue;
                            }
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    } else {
                        match rx.recv() {
                            Ok(kind) => kind,
                            Err(_) => break,
                        }
                    };

                    if stream.is_none() {
                        let cooling_down = next_device_probe
                            .is_some_and(|until| std::time::Instant::now() < until);
                        if cooling_down {
                            continue;
                        }
                        stream = match OutputStream::try_default() {
                            Ok(pair) => {
                                no_device_logged = false;
                                next_device_probe = None;
                                Some(pair)
                            }
                            Err(err) => {
                                if !no_device_logged {
                                    tracing::info!(%err, "no audio output device; SFX running as no-op sink");
                                    no_device_logged = true;
                                }
                                next_device_probe =
                                    Some(std::time::Instant::now() + SFX_IDLE_DROP_TIMEOUT);
                                None
                            }
                        };
                    }
                    active_sinks.retain(|s| !s.empty());
                    let Some((_, ref handle)) = stream else {
                        continue;
                    };
                    let (sr, samples) = match next_kind {
                        SfxKind::Navigate => (&nav.0, &nav.1),
                        SfxKind::Select => (&sel.0, &sel.1),
                        SfxKind::Back => (&back.0, &back.1),
                    };
                    let Ok(sink) = Sink::try_new(handle) else {
                        continue;
                    };
                    sink.set_volume(SFX_GAIN_LINEAR);
                    sink.append(SamplesBuffer::new(1, *sr, samples.clone()));
                    active_sinks.push(sink);
                }
            })
            .ok()?;
        Some(SfxWorker { tx, handle })
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Release);
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }

    pub fn play(&self, kind: SfxKind) {
        if !self.is_enabled() {
            return;
        }
        let allowed = self
            .debouncer
            .lock()
            .map(|mut d| d.should_play(kind, Instant::now()))
            .unwrap_or(false);
        if !allowed {
            return;
        }
        if let Ok(mut guard) = self.worker.lock() {
            if guard.is_none() {
                *guard = Self::spawn_worker();
            }
            if let Some(ref worker) = *guard {
                let _ = worker.tx.try_send(kind);
            }
        }
    }
}

impl Drop for SfxPlayer {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.worker.lock()
            && let Some(worker) = guard.take()
        {
            drop(worker.tx);
            let _ = worker.handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gain_constant_matches_minus_15_db() {
        let computed = 10.0f32.powf(SFX_GAIN_DB / 20.0);
        assert!((computed - SFX_GAIN_LINEAR).abs() < 1e-6);

        let scaled = apply_gain_i16(&[10_000, -10_000, 0], SFX_GAIN_LINEAR);
        assert_eq!(scaled, vec![1778, -1778, 0]);
    }

    #[test]
    fn navigate_debounced_60ms_while_select_and_back_are_not() {
        let t0 = Instant::now();
        let mut debouncer = SfxDebouncer::default();
        assert!(debouncer.should_play(SfxKind::Navigate, t0));
        assert!(!debouncer.should_play(SfxKind::Navigate, t0 + Duration::from_millis(59)));
        assert!(debouncer.should_play(SfxKind::Select, t0 + Duration::from_millis(10)));
        assert!(debouncer.should_play(SfxKind::Back, t0 + Duration::from_millis(10)));
        assert!(debouncer.should_play(SfxKind::Navigate, t0 + Duration::from_millis(60)));
    }

    #[test]
    fn bundled_wavs_parse_cleanly_at_44100_mono_pcm() {
        for kind in [SfxKind::Navigate, SfxKind::Select, SfxKind::Back] {
            let (sr, samples) = parse_wav_pcm_mono_i16(kind.wav_bytes()).unwrap();
            assert_eq!(sr, 44_100);
            assert!(!samples.is_empty());
        }
        assert!(parse_wav_pcm_mono_i16(b"not a wav").is_err());
    }

    #[test]
    fn pcm_synth_fallback_produces_exact_durations_and_nonzero_energy() {
        let nav = synthesize_chirp_pcm(SfxKind::Navigate);
        let sel = synthesize_chirp_pcm(SfxKind::Select);
        let back = synthesize_chirp_pcm(SfxKind::Back);

        assert_eq!(nav.len(), (44_100.0 * 0.032) as usize);
        assert_eq!(sel.len(), (44_100.0 * 0.090) as usize);
        assert_eq!(back.len(), (44_100.0 * 0.080) as usize);
        assert!(nav.iter().any(|&s| s != 0));
        assert!(sel.iter().any(|&s| s != 0));
        assert!(back.iter().any(|&s| s != 0));
    }

    #[test]
    fn sfx_player_does_not_spawn_worker_before_play() {
        let player = SfxPlayer::new(true);
        assert!(!player.has_worker());
        let disabled = SfxPlayer::new(false);
        disabled.play(SfxKind::Select);
        assert!(!disabled.has_worker());
    }
}
