pub const SUBTITLE_DELAY_MIN_MS: i32 = -60_000;
pub const SUBTITLE_DELAY_MAX_MS: i32 = 60_000;
pub const SUBTITLE_DELAY_STEP_MS: i32 = 100;
pub const SUBTITLE_AUTO_SYNC_REACTION_COMPENSATION_MS: i64 = 300;

/// Result of any manual subtitle delay adjustment.
/// Every manual adjustment sets `cancels_autosync = true` matching `PlayerScreenRuntimeSubtitleActions.kt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubtitleDelayUpdate {
    pub delay_ms: i32,
    pub cancels_autosync: bool,
}

impl SubtitleDelayUpdate {
    pub fn mpv_sub_delay_secs(self) -> f64 {
        f64::from(self.delay_ms) / 1_000.0
    }
}

/// Manual subtitle delay controller with `±100ms` steps clamped to `[-60_000, +60_000]` ms.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SubtitleDelayController {
    current_ms: i32,
}

impl SubtitleDelayController {
    pub fn new(initial_ms: i32) -> Self {
        Self {
            current_ms: clamp_delay_ms(initial_ms),
        }
    }

    pub fn current_ms(self) -> i32 {
        self.current_ms
    }

    pub fn step_forward(&mut self) -> SubtitleDelayUpdate {
        self.adjust_by(SUBTITLE_DELAY_STEP_MS)
    }

    pub fn step_backward(&mut self) -> SubtitleDelayUpdate {
        self.adjust_by(-SUBTITLE_DELAY_STEP_MS)
    }

    pub fn adjust_by(&mut self, delta_ms: i32) -> SubtitleDelayUpdate {
        self.set_ms(self.current_ms.saturating_add(delta_ms))
    }

    pub fn set_ms(&mut self, delay_ms: i32) -> SubtitleDelayUpdate {
        self.current_ms = clamp_delay_ms(delay_ms);
        SubtitleDelayUpdate {
            delay_ms: self.current_ms,
            cancels_autosync: true,
        }
    }

    pub fn reset(&mut self) -> SubtitleDelayUpdate {
        self.set_ms(0)
    }

    pub fn apply_cue_capture(
        &mut self,
        subtitle_cue_ms: i64,
        playback_pos_ms: i64,
    ) -> SubtitleDelayUpdate {
        let update = capture_cue_offset(subtitle_cue_ms, playback_pos_ms);
        self.current_ms = update.delay_ms;
        update
    }
}

/// Computes the manual cue-capture delay matching `PlayerScreenRuntimeSubtitleActions.kt`:
/// `(playback_pos_ms - subtitle_cue_ms - 300ms).clamp(-60_000, +60_000)`.
pub fn capture_cue_offset(subtitle_cue_ms: i64, playback_pos_ms: i64) -> SubtitleDelayUpdate {
    let raw = playback_pos_ms
        .saturating_sub(subtitle_cue_ms)
        .saturating_sub(SUBTITLE_AUTO_SYNC_REACTION_COMPENSATION_MS)
        .clamp(i64::from(SUBTITLE_DELAY_MIN_MS), i64::from(SUBTITLE_DELAY_MAX_MS));
    SubtitleDelayUpdate {
        delay_ms: raw as i32,
        cancels_autosync: true,
    }
}

fn clamp_delay_ms(delay_ms: i32) -> i32 {
    delay_ms.clamp(SUBTITLE_DELAY_MIN_MS, SUBTITLE_DELAY_MAX_MS)
}
