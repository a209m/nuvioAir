//! AutoSync V2 alignment engine: reference outlier consistency filter, Stage 1 delay-only
//! preflight (`500ms`/`100ms`), Stage 2 affine discovery (`0.94..=1.06`) + banded DP
//! (`BAND_RADIUS = 28`), `±3` median anchor filter, post-DP refinement, sparse forced fallback,
//! piecewise intro-cut fallback, additive delay model, and content-hash result cache.

use std::collections::HashSet;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};

use lru::LruCache;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::retimer::SubtitleTimeMapping;
use crate::types::{AutoSyncError, CueInterval, ReferenceTrack};

pub const MIN_FULL_DIALOGUE_CUES: usize = 8;
pub const MIN_CLASSIFICATION_SPAN_MS: i64 = 30_000;
pub const MIN_INDEXED_REFERENCE_SPAN_MS: i64 = 45_000;

pub const BAND_RADIUS_CUES: usize = 28;
const DP_MAX_GAP_BRIDGE_CUES: usize = 250;
const SKIP_REFERENCE_COST: f64 = 1.35;
const SKIP_TARGET_COST: f64 = 1.85;
const GROUP_COMPLEXITY_COST: f64 = 0.10;
const START_END_TOLERANCE_MS: f64 = 1_250.0;
const MIDPOINT_TOLERANCE_MS: f64 = 1_500.0;
const DURATION_TOLERANCE_MS: f64 = 2_000.0;
const INV_START_END_TOL: f64 = 1.0 / START_END_TOLERANCE_MS;
const INV_MIDPOINT_TOL: f64 = 1.0 / MIDPOINT_TOLERANCE_MS;
const INV_DURATION_TOL: f64 = 1.0 / DURATION_TOLERANCE_MS;
const MAX_GROUP_COST: f64 = 8.0;

const MIN_TARGET_COVERAGE: f64 = 0.84;
const MIN_MATCHED_TARGET_CUES: usize = 20;
const MAX_AVERAGE_GROUP_COST: f64 = 2.35;
const MAX_LONGEST_TARGET_SKIP_RUN: usize = 12;
const PARTIAL_TARGET_SPAN_RATIO: f64 = 0.75;

const LOCAL_SHIFT_RADIUS_GROUPS: usize = 3;
const LOCAL_SHIFT_MAX_DEVIATION_MS: i64 = 250;

pub const ACTIVITY_COARSE_BIN_MS: i64 = 500;
pub const ACTIVITY_FINE_BIN_MS: i64 = 100;
const ACTIVITY_MAX_OFFSET_MS: i64 = 180_000;
const ACTIVITY_WIDE_MAX_OFFSET_MS: i64 = 600_000;
const ACTIVITY_FINE_RADIUS_MS: i64 = 750;
const ACTIVITY_TIE_SCORE_EPSILON: f64 = 0.002;
const ACTIVITY_TIE_MAX_SPREAD_MS: i64 = 3_000;
const START_AGREEMENT_TOLERANCE_MS: i64 = 200;
const ACTIVITY_MAX_CUE_DURATION_MS: i64 = 20_000;
const ACTIVITY_MAX_TIMELINE_MS: i64 = 8 * 60 * 60 * 1_000;
const ACTIVITY_MIN_SCORE: f64 = 0.55;
const ACTIVITY_MIN_MARGIN: f64 = 0.02;
const ACTIVITY_DISTINCT_TRANSFORM_MS: f64 = 3_000.0;
pub const ACTIVITY_MIN_SCALE: f64 = 0.94;
pub const ACTIVITY_MAX_SCALE: f64 = 1.06;
const ACTIVITY_SCALE_DEDUP: f64 = 0.00035;

pub const DELAY_ONLY_MIN_SCORE: f64 = 0.78;
pub const DELAY_ONLY_MIN_MARGIN: f64 = 0.02;
pub const DELAY_ONLY_STABLE_OVERRIDE_MIN_MARGIN: f64 = 0.01;
pub const DELAY_ONLY_FAST_PATH_MIN_SCORE: f64 = 0.90;
pub const DELAY_ONLY_FAST_PATH_MIN_MARGIN: f64 = 0.04;
pub const DELAY_ONLY_FAST_PATH_REQUIRED_SEGMENTS: usize = 3;
const DELAY_ONLY_SCALE_TOLERANCE: f64 = 0.0015;
const DELAY_ONLY_MAX_DRIFT_MS: f64 = 600.0;
const DELAY_ONLY_MIN_SEGMENT_SCORE: f64 = 0.68;
const DELAY_ONLY_SEGMENT_SEARCH_RADIUS_MS: i64 = 1_000;
const DELAY_ONLY_MAX_SEGMENT_OFFSET_DELTA_MS: i64 = 500;
const DELAY_ONLY_DISTINCT_OFFSET_MS: i64 = 3_000;
const DELAY_REFINEMENT_MIN_GROUPS: usize = 8;
const DELAY_REFINEMENT_MAX_DELTA_MS: f64 = 500.0;

const DISCOVERED_MIN_TARGET_COVERAGE: f64 = 0.90;
const DISCOVERED_MAX_AVERAGE_GROUP_COST: f64 = 1.10;
const DISCOVERED_MIN_SIMPLE_GROUP_RATIO: f64 = 0.55;
const COVERAGE_SEGMENT_MIN_COVERAGE: f64 = 0.72;
const COVERAGE_SEGMENT_MAX_AVERAGE_COST: f64 = 1.35;
const COVERAGE_SEGMENT_MIN_GROUPS: usize = 4;

const AFFINE_REFINE_MIN_GROUPS: usize = 30;
const AFFINE_REFINE_TRIGGER_RESIDUAL_MS: f64 = 250.0;
const AFFINE_REFINE_MIN_SCALE_DELTA: f64 = 0.00015;
const AFFINE_REFINE_MIN_INTERCEPT_DELTA_MS: f64 = 150.0;

const SPARSE_TARGET_MIN_CUES: usize = 8;
const SPARSE_TARGET_SMALL_LIMIT: usize = 15;
const SPARSE_TARGET_MIN_REF_RATIO: usize = 3;
const SPARSE_TARGET_BIN_MS: i64 = 250;
const SPARSE_TARGET_MATCH_TOLERANCE_MS: i64 = 450;
const SPARSE_TARGET_MIN_MATCH_RATIO: f64 = 0.78;
const SPARSE_TARGET_SMALL_MIN_MATCH_RATIO: f64 = 0.88;
const SPARSE_TARGET_MIN_ACTIVITY_COVERAGE: f64 = 0.68;
const SPARSE_TARGET_SMALL_MIN_ACTIVITY_COVERAGE: f64 = 0.76;
const SPARSE_TARGET_MIN_MARGIN: f64 = 0.15;
const SPARSE_TARGET_SMALL_MIN_MARGIN: f64 = 0.20;
const SPARSE_TARGET_DISTINCT_OFFSET_MS: i64 = 3_000;
const SPARSE_TARGET_MAX_MEDIAN_RESIDUAL_MS: f64 = 220.0;
const SPARSE_TARGET_SMALL_MAX_MEDIAN_RESIDUAL_MS: f64 = 160.0;
const SPARSE_TARGET_SEGMENT_MIN_MATCH_RATIO: f64 = 0.65;
const SPARSE_TARGET_SEGMENT_MAX_OFFSET_DELTA_MS: f64 = 400.0;

const CONSISTENCY_MAX_CHECKED_REFS: usize = 8;
const CONSISTENCY_MAX_CHECKED_SOURCES: usize = 6;
const CONSISTENCY_SAME_SOURCE_OVERLAP: f64 = 0.90;
const CONSISTENCY_MAX_AGREEING_OFFSET_MS: f64 = 1_000.0;

const DP_CODE_START: u8 = 0;
const DP_CODE_SKIP_REF: u8 = 1;
const DP_CODE_SKIP_TGT: u8 = 2;
const DP_CODE_1_1: u8 = 3;
const DP_CODE_1_2: u8 = 4;
const DP_CODE_2_1: u8 = 5;
const DP_CODE_1_3: u8 = 6;
const DP_CODE_3_1: u8 = 7;
const DP_CODE_2_2: u8 = 8;

const STANDARD_SCALES: [f64; 7] = [
    1.0,
    25.0 / 23.976,
    23.976 / 25.0,
    25.0 / 24.0,
    24.0 / 25.0,
    24.0 / 23.976,
    23.976 / 24.0,
];

/// Matched group produced by the banded DP aligner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutoSyncCueGroup {
    pub reference_start_index: usize,
    pub reference_count: usize,
    pub target_start_index: usize,
    pub target_count: usize,
    pub cost: f64,
}

/// One retimed cue mapping original timestamps to aligned media timestamps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoSyncRetimedCue {
    pub original_start_ms: i64,
    pub original_end_ms: i64,
    pub start_ms: i64,
    pub end_ms: i64,
}

/// Stage 1 delay-only validated alignment result.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DelayOnlyAlignment {
    pub offset_ms: f64,
    pub score: f64,
    pub margin: f64,
    pub segments_passed: usize,
    pub fast_path_eligible: bool,
    pub stable_segment_margin_override: bool,
}

/// Final AutoSync V2 alignment output.
#[derive(Debug, Clone)]
pub struct AutoSyncAlignmentResult {
    pub cues: Vec<AutoSyncRetimedCue>,
    pub groups: Vec<AutoSyncCueGroup>,
    pub target_coverage: f64,
    pub reference_coverage: f64,
    pub skipped_target_cues: usize,
    pub skipped_reference_cues: usize,
    pub longest_target_skip_run: usize,
    pub average_group_cost: f64,
    pub confident: bool,
    pub alignment_source: &'static str,
    pub alignment_scale: f64,
    pub alignment_intercept_ms: f64,
    pub activity_score: f64,
    pub activity_margin: f64,
    pub coverage_segments_passed: usize,
    pub simple_group_ratio: f64,
    pub median_group_residual_ms: f64,
    pub reject_reason: Option<String>,
}

impl AutoSyncAlignmentResult {
    pub fn max_alignment_shift_ms(&self) -> i64 {
        self.cues
            .iter()
            .map(|c| (c.start_ms - c.original_start_ms).abs())
            .max()
            .unwrap_or_else(|| self.alignment_intercept_ms.round().abs() as i64)
    }
}

impl SubtitleTimeMapping for AutoSyncAlignmentResult {
    fn map_start_ms(&self, original_ms: i64) -> i64 {
        map_via_retimed_cues(self, original_ms, true)
    }

    fn map_end_ms(&self, original_ms: i64) -> i64 {
        map_via_retimed_cues(self, original_ms, false)
    }
}

fn map_via_retimed_cues(result: &AutoSyncAlignmentResult, original_ms: i64, is_start: bool) -> i64 {
    if result.cues.is_empty() {
        return ((original_ms as f64) * result.alignment_scale + result.alignment_intercept_ms)
            .round()
            .max(if is_start { 0.0 } else { 1.0 }) as i64;
    }
    let idx = result.cues.partition_point(|c| {
        if is_start {
            c.original_start_ms < original_ms
        } else {
            c.original_end_ms < original_ms
        }
    });
    if let Some(cue) = result.cues.get(idx) {
        let orig = if is_start {
            cue.original_start_ms
        } else {
            cue.original_end_ms
        };
        if orig == original_ms {
            return if is_start { cue.start_ms } else { cue.end_ms };
        }
    }
    let nearest = if idx == 0 {
        result.cues[0]
    } else if idx >= result.cues.len() {
        result.cues[result.cues.len() - 1]
    } else {
        let left = result.cues[idx - 1];
        let right = result.cues[idx];
        let dl = (original_ms - if is_start { left.original_start_ms } else { left.original_end_ms }).abs();
        let dr = (if is_start { right.original_start_ms } else { right.original_end_ms } - original_ms).abs();
        if dl <= dr { left } else { right }
    };
    let (no, nm) = if is_start {
        (nearest.original_start_ms, nearest.start_ms)
    } else {
        (nearest.original_end_ms, nearest.end_ms)
    };
    let delta = ((original_ms - no) as f64 * result.alignment_scale).round() as i64;
    nm.saturating_add(delta).max(if is_start { 0 } else { 1 })
}

/// Bit-packed binary activity timeline (`500ms` coarse or `100ms` fine bins).
#[derive(Debug, Clone)]
pub struct ActivityTimeline {
    pub bin_count: usize,
    pub packed: Vec<u64>,
    word_prefix: Vec<u32>,
    pub active_count: usize,
    pub first_active: usize,
    pub last_active: usize,
}

impl ActivityTimeline {
    pub fn build(cues: &[CueInterval], scale: f64, bin_ms: i64) -> Option<Self> {
        if !scale.is_finite() || !(ACTIVITY_MIN_SCALE..=ACTIVITY_MAX_SCALE).contains(&scale) {
            return None;
        }
        if cues.is_empty() || bin_ms <= 0 {
            return None;
        }
        let unit = (scale - 1.0).abs() < f64::EPSILON;
        let mut max_end = 0i64;
        for cue in cues {
            let s = cue.start_ms.max(0);
            let e = cue.end_ms.max(s + 1).min(s + ACTIVITY_MAX_CUE_DURATION_MS);
            let mapped_e = if unit {
                e
            } else {
                let ms = ((s as f64) * scale).round().max(0.0) as i64;
                (((e as f64) * scale).round() as i64).max(ms + 1)
            };
            if mapped_e > ACTIVITY_MAX_TIMELINE_MS {
                return None;
            }
            if mapped_e > max_end {
                max_end = mapped_e;
            }
        }
        let bin_count = ((max_end + bin_ms) / bin_ms).max(1) as usize;
        let word_count = bin_count.div_ceil(64);
        let mut packed = vec![0u64; word_count];
        let last_bin = bin_count - 1;

        for cue in cues {
            let s0 = cue.start_ms.max(0);
            let e0 = cue.end_ms.max(s0 + 1).min(s0 + ACTIVITY_MAX_CUE_DURATION_MS);
            let (s, e) = if unit {
                (s0, e0)
            } else {
                let ms = ((s0 as f64) * scale).round().max(0.0) as i64;
                (ms, (((e0 as f64) * scale).round() as i64).max(ms + 1))
            };
            let first = ((s / bin_ms) as usize).min(last_bin);
            let last_excl = (((e + bin_ms - 1) / bin_ms) as usize).clamp(first + 1, bin_count);
            let last_incl = last_excl - 1;
            let fw = first / 64;
            let lw = last_incl / 64;
            if fw == lw {
                packed[fw] |= range_mask(first & 63, last_incl & 63);
            } else {
                packed[fw] |= !0u64 << (first & 63);
                for word in &mut packed[fw + 1..lw] {
                    *word = !0u64;
                }
                let ub = last_incl & 63;
                packed[lw] |= if ub == 63 { !0u64 } else { (1u64 << (ub + 1)) - 1 };
            }
        }

        let mut word_prefix = vec![0u32; word_count + 1];
        let mut active_count = 0usize;
        let mut first_active = usize::MAX;
        let mut last_active = 0usize;
        for (w, &word) in packed.iter().enumerate() {
            if word != 0 {
                if first_active == usize::MAX {
                    first_active = w * 64 + word.trailing_zeros() as usize;
                }
                last_active = w * 64 + (63 - word.leading_zeros() as usize);
                active_count += word.count_ones() as usize;
            }
            word_prefix[w + 1] = active_count as u32;
        }
        if active_count == 0 {
            return None;
        }
        Some(Self {
            bin_count,
            packed,
            word_prefix,
            active_count,
            first_active,
            last_active,
        })
    }

    fn last_index(&self) -> usize {
        self.bin_count - 1
    }

    fn prefix_count(&self, exclusive_bin: usize) -> usize {
        let clamped = exclusive_bin.min(self.bin_count);
        let wi = clamped / 64;
        let bi = clamped & 63;
        let base = self.word_prefix[wi] as usize;
        if bi == 0 {
            base
        } else {
            base + (self.packed[wi] & ((1u64 << bi) - 1)).count_ones() as usize
        }
    }
}

/// Prepared coarse (`500ms`), fine (`100ms`), and sorted cue-start arrays for fast correlation.
#[derive(Debug, Clone)]
pub struct PreparedActivity {
    pub coarse: ActivityTimeline,
    pub fine: ActivityTimeline,
    pub starts: Vec<i64>,
}

impl PreparedActivity {
    pub fn build(cues: &[CueInterval]) -> Option<Self> {
        if cues.len() < 4 {
            return None;
        }
        let coarse = ActivityTimeline::build(cues, 1.0, ACTIVITY_COARSE_BIN_MS)?;
        let fine = ActivityTimeline::build(cues, 1.0, ACTIVITY_FINE_BIN_MS)?;
        let mut starts: Vec<i64> = cues.iter().map(|c| c.start_ms.max(0)).collect();
        starts.sort_unstable();
        Some(Self {
            coarse,
            fine,
            starts,
        })
    }
}

/// Identifies mistimed outlier reference tracks when `>= 3` independent sources exist.
pub fn find_reference_outliers(
    tracks: &[ReferenceTrack],
    cancel: Option<&CancellationToken>,
) -> HashSet<String> {
    let mut prepared_refs: Vec<(&str, PreparedActivity, usize)> = Vec::new();
    for track in tracks.iter().take(CONSISTENCY_MAX_CHECKED_REFS) {
        if let Some(act) = PreparedActivity::build(&track.cues) {
            prepared_refs.push((track.key.as_str(), act, track.cues.len()));
        }
    }
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (idx, (_, act, _)) in prepared_refs.iter().enumerate() {
        if let Some(g) = groups.iter_mut().find(|g| {
            fine_activity_overlap(&prepared_refs[g[0]].1, act) >= CONSISTENCY_SAME_SOURCE_OVERLAP
        }) {
            g.push(idx);
        } else {
            groups.push(vec![idx]);
        }
    }
    groups.truncate(CONSISTENCY_MAX_CHECKED_SOURCES);
    if groups.len() < 3 {
        return HashSet::new();
    }
    let m = groups.len();
    let mut agrees = vec![vec![false; m]; m];
    let mut has_peer = vec![false; m];
    for i in 0..m {
        for j in (i + 1)..m {
            if has_peer[i] && has_peer[j] {
                continue;
            }
            if cancel.is_some_and(CancellationToken::is_cancelled) {
                return HashSet::new();
            }
            let r = &prepared_refs[groups[i][0]];
            let t = &prepared_refs[groups[j][0]];
            if let Some(al) = find_delay_only_prepared(
                &r.1,
                &t.1,
                t.2,
                false,
                false,
                Some(CONSISTENCY_MAX_AGREEING_OFFSET_MS),
                cancel,
            ) && al.offset_ms.abs() <= CONSISTENCY_MAX_AGREEING_OFFSET_MS
            {
                agrees[i][j] = true;
                agrees[j][i] = true;
                has_peer[i] = true;
                has_peer[j] = true;
            }
        }
    }
    let mut outliers = HashSet::new();
    for cand in 0..m {
        if agrees[cand].iter().any(|&a| a) {
            continue;
        }
        let others_confirm = (0..m).any(|a| {
            a != cand && (0..m).any(|b| b != cand && b != a && agrees[a][b])
        });
        if others_confirm {
            for &idx in &groups[cand] {
                outliers.insert(prepared_refs[idx].0.to_owned());
            }
        }
    }
    outliers
}

/// Runs Stage 1 delay-only preflight (`500ms` coarse -> `100ms` fine) over a reference track.
pub fn delay_only_preflight(
    reference: &[CueInterval],
    target: &[CueInterval],
    relax_margin: bool,
    cancel: Option<&CancellationToken>,
) -> Result<Option<DelayOnlyAlignment>, AutoSyncError> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(AutoSyncError::Cancelled);
    }
    let (Some(ref_act), Some(tgt_act)) = (
        PreparedActivity::build(reference),
        PreparedActivity::build(target),
    ) else {
        return Ok(None);
    };
    Ok(find_delay_only_prepared(
        &ref_act,
        &tgt_act,
        target.len(),
        relax_margin,
        !relax_margin,
        None,
        cancel,
    ))
}

/// Runs the complete AutoSync V2 pipeline:
/// Stage 1 delay preflight -> Stage 2 affine discovery (`0.94..=1.06`) -> banded DP (`±28`) ->
/// post-DP affine refinement -> sparse forced fallback -> piecewise intro-cut fallback.
pub fn align_subtitles_v2(
    reference: &[CueInterval],
    target: &[CueInterval],
    estimated_end_starts_ms: &HashSet<i64>,
    allow_ambiguous_delay_margin: bool,
    cancel: Option<&CancellationToken>,
) -> Result<Option<AutoSyncAlignmentResult>, AutoSyncError> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(AutoSyncError::Cancelled);
    }
    let ref_norm = normalize_timeline(reference);
    let tgt_norm = normalize_timeline(target);
    if ref_norm.len() < MIN_FULL_DIALOGUE_CUES || tgt_norm.len() < MIN_FULL_DIALOGUE_CUES {
        return Ok(None);
    }
    let (Some(ref_first), Some(ref_last)) = (ref_norm.first(), ref_norm.last()) else {
        return Ok(None);
    };
    let ref_span = ref_last.start_ms.saturating_sub(ref_first.start_ms);
    if ref_span < MIN_CLASSIFICATION_SPAN_MS {
        return Ok(None);
    }
    let (Some(ref_act), Some(tgt_act)) = (
        PreparedActivity::build(&ref_norm),
        PreparedActivity::build(&tgt_norm),
    ) else {
        return Ok(None);
    };

    let relax_margin = allow_ambiguous_delay_margin
        || (ref_norm.len() * 2 >= tgt_norm.len() * 3 && tgt_norm.len() * 2 >= ref_norm.len());

    // Stage 1: Delay-only preflight fast path (0.90 / 0.04 / 3 segments).
    let preflight = find_delay_only_prepared(
        &ref_act,
        &tgt_act,
        tgt_norm.len(),
        relax_margin,
        !relax_margin,
        None,
        cancel,
    );
    if let Some(fast) = preflight.filter(|d| d.fast_path_eligible && !relax_margin)
        && let Some(dp_res) = retime_with_seed(
            &ref_norm,
            &tgt_norm,
            1.0,
            fast.offset_ms,
            estimated_end_starts_ms,
            cancel,
        )?
    {
        let fin = finalize_discovered(
            dp_res,
            ref_norm.len(),
            tgt_norm.len(),
            FinalizeCandidate {
                cand_scale: 1.0,
                cand_intercept: fast.offset_ms,
                cand_score: fast.score,
                cand_margin: fast.margin,
                delay_only: true,
                allow_ambiguous_margin: false,
            },
        );
        if fin.confident {
            let refined_offset =
                refine_validated_delay_offset(&ref_norm, &tgt_norm, &fin.groups, fast.offset_ms);
            return Ok(Some(with_uniform_delay_cues(fin, &ref_norm, &tgt_norm, refined_offset)));
        }
    }

    // Stage 2: Global affine discovery (0.94..=1.06) at ±180s, then ±600s if outer wing shows peak.
    let mut discovery = discover_activity_alignment(
        &ref_norm,
        &tgt_norm,
        &ref_act,
        &tgt_act,
        ACTIVITY_MAX_OFFSET_MS,
        cancel,
    )?;

    if discovery
        .as_ref()
        .is_none_or(|d| d.score < ACTIVITY_MIN_SCORE || d.margin < ACTIVITY_MIN_MARGIN)
        && ref_span >= ACTIVITY_WIDE_MAX_OFFSET_MS
        && let Some(wide) = discover_activity_alignment(
            &ref_norm,
            &tgt_norm,
            &ref_act,
            &tgt_act,
            ACTIVITY_WIDE_MAX_OFFSET_MS,
            cancel,
        )?
        && discovery
            .as_ref()
            .is_none_or(|cur| wide.score > cur.score)
    {
        discovery = Some(wide);
    }

    if let Some(aligned) = discovery {
        let tgt_span = match (tgt_norm.first(), tgt_norm.last()) {
            (Some(first), Some(last)) => last.start_ms.saturating_sub(first.start_ms).max(0) as f64,
            _ => 0.0,
        };
        let use_delay_only = if (aligned.scale - 1.0).abs() <= DELAY_ONLY_SCALE_TOLERANCE {
            let drift = (aligned.scale - 1.0).abs() * tgt_span;
            if drift <= DELAY_ONLY_MAX_DRIFT_MS {
                preflight
            } else {
                None
            }
        } else {
            None
        };

        let (cand_scale, cand_intercept, cand_score, cand_margin, delay_only_flag) =
            if let Some(d) = use_delay_only {
                (1.0, d.offset_ms, d.score, d.margin, true)
            } else {
                (aligned.scale, aligned.intercept_ms, aligned.score, aligned.margin, false)
            };

        let margin_ok = cand_margin >= ACTIVITY_MIN_MARGIN
            || (delay_only_flag && relax_margin);
        if cand_score >= ACTIVITY_MIN_SCORE
            && margin_ok
            && let Some(dp_res) = retime_with_seed(
                &ref_norm,
                &tgt_norm,
                cand_scale,
                cand_intercept,
                estimated_end_starts_ms,
                cancel,
            )?
        {
            let mut finalized = finalize_discovered(
                dp_res,
                ref_norm.len(),
                tgt_norm.len(),
                FinalizeCandidate {
                    cand_scale,
                    cand_intercept,
                    cand_score,
                    cand_margin,
                    delay_only: delay_only_flag,
                    allow_ambiguous_margin: relax_margin,
                },
            );

            // Single-pass post-DP affine slope/intercept refinement.
            if !delay_only_flag
                && (!finalized.confident
                    || finalized.median_group_residual_ms > AFFINE_REFINE_TRIGGER_RESIDUAL_MS)
                && finalized.groups.len() >= AFFINE_REFINE_MIN_GROUPS
                && let Some((ref_scale, ref_intercept)) =
                    estimate_refined_affine(&ref_norm, &tgt_norm, &finalized.groups)
                && ((ref_scale - cand_scale).abs() >= AFFINE_REFINE_MIN_SCALE_DELTA
                    || (ref_intercept - cand_intercept).abs()
                        >= AFFINE_REFINE_MIN_INTERCEPT_DELTA_MS)
                && let Some(raw_ref) = retime_with_seed(
                    &ref_norm,
                    &tgt_norm,
                    ref_scale,
                    ref_intercept,
                    estimated_end_starts_ms,
                    cancel,
                )?
            {
                let refined_fin = finalize_discovered(
                    raw_ref,
                    ref_norm.len(),
                    tgt_norm.len(),
                    FinalizeCandidate {
                        cand_scale: ref_scale,
                        cand_intercept: ref_intercept,
                        cand_score,
                        cand_margin,
                        delay_only: false,
                        allow_ambiguous_margin: relax_margin,
                    },
                );
                let upgrades = refined_fin.confident && !finalized.confident;
                let improves = refined_fin.confident
                    && finalized.confident
                    && (refined_fin.average_group_cost < finalized.average_group_cost - 0.02
                        || refined_fin.median_group_residual_ms
                            < finalized.median_group_residual_ms - 20.0);
                if upgrades || improves {
                    finalized = refined_fin;
                }
            }

            if finalized.confident {
                if delay_only_flag {
                    let refined_offset = refine_validated_delay_offset(
                        &ref_norm,
                        &tgt_norm,
                        &finalized.groups,
                        cand_intercept,
                    );
                    return Ok(Some(with_uniform_delay_cues(
                        finalized,
                        &ref_norm,
                        &tgt_norm,
                        refined_offset,
                    )));
                }
                return Ok(Some(finalized));
            }
        }
    }

    // Sparse forced-track fallback.
    if can_try_sparse_target(&ref_norm, &tgt_norm)
        && let Some(sparse) = find_sparse_target_alignment(&ref_norm, &tgt_norm, &ref_act.starts, cancel)?
    {
        return Ok(Some(sparse));
    }

    // Piecewise intro-cut / mid-film cut fallback when global transform fails.
    if let Some(piecewise) = try_piecewise_cut_alignment(&tgt_norm, &ref_act, cancel)? {
        return Ok(Some(piecewise));
    }

    Ok(None)
}

fn normalize_timeline(cues: &[CueInterval]) -> Vec<CueInterval> {
    let mut sorted = cues.to_vec();
    sorted.sort_by_key(|c| (c.start_ms, c.end_ms));
    sorted.dedup_by(|a, b| a.start_ms == b.start_ms && a.end_ms == b.end_ms && a.text == b.text);
    sorted
}

fn fine_activity_overlap(a: &PreparedActivity, b: &PreparedActivity) -> f64 {
    let len = a.fine.packed.len().max(b.fine.packed.len());
    let mut inter = 0u64;
    let mut union = 0u64;
    for i in 0..len {
        let l = a.fine.packed.get(i).copied().unwrap_or(0);
        let r = b.fine.packed.get(i).copied().unwrap_or(0);
        inter += u64::from((l & r).count_ones());
        union += u64::from((l | r).count_ones());
    }
    if union == 0 {
        0.0
    } else {
        inter as f64 / union as f64
    }
}

fn range_mask(first_bit: usize, last_bit: usize) -> u64 {
    let lower = !0u64 << first_bit;
    let upper = if last_bit == 63 {
        !0u64
    } else {
        (1u64 << (last_bit + 1)) - 1
    };
    lower & upper
}

fn count_shifted_intersection(
    reference: &ActivityTimeline,
    target: &ActivityTimeline,
    offset_bins: i64,
    source_start: usize,
    source_end: usize,
) -> usize {
    let ref_min = (reference.first_active as i64 - offset_bins).max(0) as usize;
    let ref_max_i64 = reference.last_active as i64 - offset_bins;
    if ref_max_i64 < 0 {
        return 0;
    }
    let clamped_start = source_start.max(target.first_active).max(ref_min);
    let clamped_end = source_end.min(target.last_active).min(ref_max_i64 as usize);
    if clamped_end < clamped_start {
        return 0;
    }
    let fw = clamped_start / 64;
    let lw = clamped_end / 64;
    if fw == lw {
        let aligned = packed_window(&reference.packed, (fw * 64) as i64 + offset_bins);
        let mask = range_mask(clamped_start & 63, clamped_end & 63);
        return (target.packed[fw] & aligned & mask).count_ones() as usize;
    }
    let mut inter = 0usize;
    let first_mask = !0u64 << (clamped_start & 63);
    inter += (target.packed[fw]
        & packed_window(&reference.packed, (fw * 64) as i64 + offset_bins)
        & first_mask)
        .count_ones() as usize;
    for w in (fw + 1)..lw {
        let aligned = packed_window(&reference.packed, (w * 64) as i64 + offset_bins);
        inter += (target.packed[w] & aligned).count_ones() as usize;
    }
    let lb = clamped_end & 63;
    let last_mask = if lb == 63 { !0u64 } else { (1u64 << (lb + 1)) - 1 };
    inter += (target.packed[lw]
        & packed_window(&reference.packed, (lw * 64) as i64 + offset_bins)
        & last_mask)
        .count_ones() as usize;
    inter
}

fn packed_window(packed: &[u64], start_bit: i64) -> u64 {
    let wi = start_bit.div_euclid(64);
    let bi = start_bit.rem_euclid(64) as u32;
    let low = usize::try_from(wi)
        .ok()
        .and_then(|i| packed.get(i).copied())
        .unwrap_or(0);
    if bi == 0 {
        return low;
    }
    let high = usize::try_from(wi + 1)
        .ok()
        .and_then(|i| packed.get(i).copied())
        .unwrap_or(0);
    (low >> bi) | (high << (64 - bi))
}

fn score_activity_offset(
    reference: &ActivityTimeline,
    target: &ActivityTimeline,
    offset_bins: i64,
) -> Option<f64> {
    let src_start = (-offset_bins).max(0) as usize;
    let src_end_i64 = reference.last_index() as i64 - offset_bins;
    if src_end_i64 < src_start as i64 {
        return None;
    }
    let src_end = target.last_index().min(src_end_i64 as usize);
    let full_visible = src_start <= target.first_active && src_end >= target.last_active;
    let visible_target = if full_visible {
        target.active_count
    } else {
        target.prefix_count(src_end + 1) - target.prefix_count(src_start)
    };
    if visible_target == 0 {
        return None;
    }
    let inter = count_shifted_intersection(reference, target, offset_bins, src_start, src_end);
    let rw_start = (target.first_active as i64 + offset_bins).max(0) as usize;
    let rw_end_i64 = (target.last_active as i64 + offset_bins).min(reference.last_index() as i64);
    if rw_end_i64 < rw_start as i64 {
        return None;
    }
    let ref_in_win = reference.prefix_count(rw_end_i64 as usize + 1) - reference.prefix_count(rw_start);
    if ref_in_win == 0 {
        return None;
    }
    let precision = inter as f64 / visible_target as f64;
    let recall = inter as f64 / ref_in_win as f64;
    let base = precision * 0.72 + recall * 0.28;
    if full_visible {
        Some(base)
    } else {
        let vis = (visible_target as f64 / target.active_count as f64).clamp(0.0, 1.0);
        Some(base * (0.85 + 0.15 * vis))
    }
}

fn coarse_offset_range(
    reference: &ActivityTimeline,
    target: &ActivityTimeline,
    max_offset_ms: i64,
) -> (i64, i64) {
    let base = max_offset_ms / ACTIVITY_COARSE_BIN_MS;
    let ref_span = reference.last_active.saturating_sub(reference.first_active) as f64;
    let tgt_span = target.last_active.saturating_sub(target.first_active) as f64;
    if tgt_span >= ref_span * PARTIAL_TARGET_SPAN_RATIO {
        return (-base, base);
    }
    let lo = (-base).min(reference.first_active as i64 - target.first_active as i64 - base);
    let hi = base.max(reference.last_active as i64 - target.last_active as i64 + base);
    (lo, hi)
}

fn score_segment_offset(
    reference: &ActivityTimeline,
    target: &ActivityTimeline,
    offset_bins: i64,
    segment: usize,
    coverage_only: bool,
) -> Option<f64> {
    let active_span = target.last_active.checked_sub(target.first_active)? + 1;
    let seg_start = target.first_active + active_span * segment / 3;
    let seg_end = if segment == 2 {
        target.last_active
    } else {
        target.first_active + active_span * (segment + 1) / 3 - 1
    };
    if seg_end < seg_start {
        return None;
    }
    let vis_target = target.prefix_count(seg_end + 1) - target.prefix_count(seg_start);
    if vis_target == 0 {
        return None;
    }
    let inter = count_shifted_intersection(reference, target, offset_bins, seg_start, seg_end);
    let precision = inter as f64 / vis_target as f64;
    if coverage_only {
        return Some(precision);
    }
    let rw_start = (seg_start as i64 + offset_bins).max(0) as usize;
    let rw_end_i64 = (seg_end as i64 + offset_bins).min(reference.last_index() as i64);
    if rw_end_i64 < rw_start as i64 {
        return None;
    }
    let ref_in_win = reference.prefix_count(rw_end_i64 as usize + 1) - reference.prefix_count(rw_start);
    if ref_in_win == 0 {
        return None;
    }
    Some(precision * 0.72 + (inter as f64 / ref_in_win as f64) * 0.28)
}

fn find_tie_range_ms(scores: &[f64], first_offset: i64, best_idx: usize, best_score: f64) -> (i64, i64) {
    let max_spread_bins = (ACTIVITY_TIE_MAX_SPREAD_MS / ACTIVITY_COARSE_BIN_MS) as usize;
    let thresh = best_score - ACTIVITY_TIE_SCORE_EPSILON;
    let mut s = best_idx;
    while s > 0 && best_idx - (s - 1) <= max_spread_bins && scores[s - 1] >= thresh {
        s -= 1;
    }
    let mut e = best_idx;
    while e + 1 < scores.len() && (e + 1) - best_idx <= max_spread_bins && scores[e + 1] >= thresh {
        e += 1;
    }
    (
        (first_offset + s as i64) * ACTIVITY_COARSE_BIN_MS,
        (first_offset + e as i64) * ACTIVITY_COARSE_BIN_MS,
    )
}

fn fine_activity_search(
    ref_fine: &ActivityTimeline,
    tgt_fine: &ActivityTimeline,
    scale: f64,
    coarse_intercept_ms: i64,
    tie_start_ms: i64,
    tie_end_ms: i64,
    ref_starts: &[i64],
    tgt_starts: &[i64],
    cancel: Option<&CancellationToken>,
) -> Option<(i64, f64)> {
    let from_ms = (tie_start_ms - ACTIVITY_FINE_RADIUS_MS)
        .max(coarse_intercept_ms - ACTIVITY_TIE_MAX_SPREAD_MS);
    let to_ms = (tie_end_ms + ACTIVITY_FINE_RADIUS_MS)
        .min(coarse_intercept_ms + ACTIVITY_TIE_MAX_SPREAD_MS);
    let mut scored = Vec::new();
    let mut off_ms = from_ms;
    while off_ms <= to_ms {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return None;
        }
        let bins = (off_ms as f64 / ACTIVITY_FINE_BIN_MS as f64).round() as i64;
        if let Some(score) = score_activity_offset(ref_fine, tgt_fine, bins) {
            scored.push((bins * ACTIVITY_FINE_BIN_MS, score));
        }
        off_ms += ACTIVITY_FINE_BIN_MS;
    }
    let &(best_off, best_score) = scored
        .iter()
        .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))?;
    if ref_starts.is_empty() || tgt_starts.is_empty() {
        return Some((best_off, best_score));
    }
    let mut chosen = (best_off, best_score);
    let mut chosen_agree = start_agreement(ref_starts, tgt_starts, scale, best_off);
    for &(off, score) in &scored {
        if score >= best_score - ACTIVITY_TIE_SCORE_EPSILON && off != best_off {
            let agree = start_agreement(ref_starts, tgt_starts, scale, off);
            if agree > chosen_agree {
                chosen = (off, score);
                chosen_agree = agree;
            }
        }
    }
    Some(chosen)
}

fn start_agreement(ref_starts: &[i64], tgt_starts: &[i64], scale: f64, intercept_ms: i64) -> f64 {
    let mut agree = 0.0;
    let mut low = 0usize;
    let inv_tol = 1.0 / (START_AGREEMENT_TOLERANCE_MS + 1) as f64;
    for &ts in tgt_starts {
        let mapped = ((ts as f64) * scale).round() as i64 + intercept_ms;
        while low < ref_starts.len() && ref_starts[low] < mapped {
            low += 1;
        }
        let mut nearest = i64::MAX;
        if low < ref_starts.len() {
            nearest = ref_starts[low] - mapped;
        }
        if low > 0 {
            nearest = nearest.min(mapped - ref_starts[low - 1]);
        }
        if nearest <= START_AGREEMENT_TOLERANCE_MS {
            agree += 1.0 - (nearest as f64) * inv_tol;
        }
    }
    agree / tgt_starts.len() as f64
}

fn find_delay_only_prepared(
    ref_act: &PreparedActivity,
    tgt_act: &PreparedActivity,
    target_size: usize,
    allow_ambiguous_margin: bool,
    allow_stable_override: bool,
    max_abs_offset_ms: Option<f64>,
    cancel: Option<&CancellationToken>,
) -> Option<DelayOnlyAlignment> {
    let (first_off, last_off) = coarse_offset_range(&ref_act.coarse, &tgt_act.coarse, ACTIVITY_MAX_OFFSET_MS);
    let count = (last_off - first_off + 1) as usize;
    let mut scores = vec![f64::NAN; count];
    let mut best_idx = usize::MAX;
    let mut best_score = f64::NEG_INFINITY;
    for i in 0..count {
        if (i & 63) == 0 && cancel.is_some_and(CancellationToken::is_cancelled) {
            return None;
        }
        if let Some(s) = score_activity_offset(&ref_act.coarse, &tgt_act.coarse, first_off + i as i64) {
            scores[i] = s;
            if s > best_score {
                best_score = s;
                best_idx = i;
            }
        }
    }
    if best_idx == usize::MAX {
        return None;
    }
    let coarse_ms = (first_off + best_idx as i64) * ACTIVITY_COARSE_BIN_MS;
    if let Some(cap) = max_abs_offset_ms
        && (coarse_ms.abs() as f64) > cap + ACTIVITY_TIE_MAX_SPREAD_MS as f64
    {
        return None;
    }

    let distinct_bins =
        ((DELAY_ONLY_DISTINCT_OFFSET_MS + ACTIVITY_COARSE_BIN_MS - 1) / ACTIVITY_COARSE_BIN_MS) as usize;
    let mut second_score = 0.0;
    let mut has_second = false;
    for (i, &s) in scores.iter().enumerate() {
        if !s.is_nan() && i.abs_diff(best_idx) >= distinct_bins && (!has_second || s > second_score) {
            second_score = s;
            has_second = true;
        }
    }
    let margin = best_score - if has_second { second_score } else { 0.0 };
    let margin_ok = allow_ambiguous_margin || margin >= DELAY_ONLY_MIN_MARGIN;
    let stable_override_ok = allow_stable_override
        && !allow_ambiguous_margin
        && margin >= DELAY_ONLY_STABLE_OVERRIDE_MIN_MARGIN;
    if !margin_ok && !stable_override_ok {
        return None;
    }

    let (tie_s, tie_e) = find_tie_range_ms(&scores, first_off, best_idx, best_score);
    let (fine_ms, fine_score) = fine_activity_search(
        &ref_act.fine,
        &tgt_act.fine,
        1.0,
        coarse_ms,
        tie_s,
        tie_e,
        &ref_act.starts,
        &tgt_act.starts,
        cancel,
    )
    .unwrap_or((coarse_ms, best_score));

    if fine_score < DELAY_ONLY_MIN_SCORE {
        return None;
    }
    if let Some(cap) = max_abs_offset_ms
        && (fine_ms.abs() as f64) > cap
    {
        return None;
    }

    let global_bins = (fine_ms as f64 / ACTIVITY_FINE_BIN_MS as f64).round() as i64;
    let radius_bins = DELAY_ONLY_SEGMENT_SEARCH_RADIUS_MS / ACTIVITY_FINE_BIN_MS;
    let max_delta_bins = DELAY_ONLY_MAX_SEGMENT_OFFSET_DELTA_MS / ACTIVITY_FINE_BIN_MS;
    let mut available = 0usize;
    let mut passed = 0usize;
    for seg in 0..3 {
        if allow_ambiguous_margin {
            if let Some(cov) =
                score_segment_offset(&ref_act.fine, &tgt_act.fine, global_bins, seg, true)
            {
                available += 1;
                if cov >= DELAY_ONLY_MIN_SEGMENT_SCORE {
                    passed += 1;
                }
            }
            continue;
        }
        let mut seg_best = f64::NEG_INFINITY;
        let mut seg_scores = Vec::with_capacity((2 * radius_bins + 1) as usize);
        for d in -radius_bins..=radius_bins {
            let s = score_segment_offset(&ref_act.fine, &tgt_act.fine, global_bins + d, seg, false);
            if let Some(val) = s {
                if val > seg_best {
                    seg_best = val;
                }
            }
            seg_scores.push((d, s));
        }
        if !seg_best.is_finite() {
            continue;
        }
        let mut best_delta = i64::MAX;
        for (d, s) in seg_scores {
            if let Some(val) = s
                && val >= seg_best - ACTIVITY_TIE_SCORE_EPSILON
                && d.abs() < best_delta.abs()
            {
                best_delta = d;
            }
        }
        available += 1;
        if seg_best >= DELAY_ONLY_MIN_SEGMENT_SCORE && best_delta.abs() <= max_delta_bins {
            passed += 1;
        }
    }
    let req_segs = if target_size < 8 { 2 } else { 3 };
    if available < req_segs || passed < req_segs {
        return None;
    }

    let fast_path_eligible = !allow_ambiguous_margin
        && fine_score >= DELAY_ONLY_FAST_PATH_MIN_SCORE
        && margin >= DELAY_ONLY_FAST_PATH_MIN_MARGIN
        && passed >= DELAY_ONLY_FAST_PATH_REQUIRED_SEGMENTS;

    Some(DelayOnlyAlignment {
        offset_ms: fine_ms as f64,
        score: fine_score,
        margin,
        segments_passed: passed,
        fast_path_eligible,
        stable_segment_margin_override: !margin_ok && stable_override_ok,
    })
}

struct DiscoveredAlignment {
    scale: f64,
    intercept_ms: f64,
    score: f64,
    margin: f64,
}

fn discover_activity_alignment(
    reference: &[CueInterval],
    target: &[CueInterval],
    ref_act: &PreparedActivity,
    tgt_act: &PreparedActivity,
    max_offset_ms: i64,
    cancel: Option<&CancellationToken>,
) -> Result<Option<DiscoveredAlignment>, AutoSyncError> {
    let scales = activity_scale_candidates(reference, target);
    let mut scores_per_scale: Vec<Option<(i64, Vec<f64>)>> = Vec::with_capacity(scales.len());
    let mut best_scale_idx = usize::MAX;
    let mut best_off_idx = 0usize;
    let mut best_score = f64::NEG_INFINITY;

    for (si, &scale) in scales.iter().enumerate() {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(AutoSyncError::Cancelled);
        }
        let tgt_coarse = if (scale - 1.0).abs() < f64::EPSILON {
            tgt_act.coarse.clone()
        } else {
            match ActivityTimeline::build(target, scale, ACTIVITY_COARSE_BIN_MS) {
                Some(t) => t,
                None => {
                    scores_per_scale.push(None);
                    continue;
                }
            }
        };
        let (first_off, last_off) = coarse_offset_range(&ref_act.coarse, &tgt_coarse, max_offset_ms);
        let count = (last_off - first_off + 1) as usize;
        let mut scores = vec![f64::NAN; count];
        for i in 0..count {
            if (i & 127) == 0 && cancel.is_some_and(CancellationToken::is_cancelled) {
                return Err(AutoSyncError::Cancelled);
            }
            if let Some(s) = score_activity_offset(&ref_act.coarse, &tgt_coarse, first_off + i as i64) {
                scores[i] = s;
                if s > best_score {
                    best_score = s;
                    best_scale_idx = si;
                    best_off_idx = i;
                }
            }
        }
        scores_per_scale.push(Some((first_off, scores)));
    }
    if best_scale_idx == usize::MAX {
        return Ok(None);
    }
    let best_scale = scales[best_scale_idx];
    let (best_first_off, best_scores) = scores_per_scale[best_scale_idx].as_ref().unwrap();
    let best_intercept_ms = (best_first_off + best_off_idx as i64) * ACTIVITY_COARSE_BIN_MS;

    let tgt_end_ms = target.iter().map(|c| c.end_ms).max().unwrap_or(0) as f64;
    let best_end_pos = tgt_end_ms * best_scale + best_intercept_ms as f64;
    let mut second_score = 0.0;
    let mut has_second = false;
    for (si, entry) in scores_per_scale.iter().enumerate() {
        let Some((first_off, scores)) = entry else {
            continue;
        };
        let sc = scales[si];
        let scaled_end = tgt_end_ms * sc;
        for (i, &s) in scores.iter().enumerate() {
            if (si == best_scale_idx && i == best_off_idx) || s.is_nan() {
                continue;
            }
            if has_second && s <= second_score {
                continue;
            }
            let ic = (first_off + i as i64) * ACTIVITY_COARSE_BIN_MS;
            let start_diff = (best_intercept_ms - ic).abs() as f64;
            let end_diff = (best_end_pos - (scaled_end + ic as f64)).abs();
            if start_diff.max(end_diff) >= ACTIVITY_DISTINCT_TRANSFORM_MS {
                second_score = s;
                has_second = true;
            }
        }
    }
    let margin = best_score - if has_second { second_score } else { 0.0 };

    let tgt_fine = if (best_scale - 1.0).abs() < f64::EPSILON {
        tgt_act.fine.clone()
    } else {
        match ActivityTimeline::build(target, best_scale, ACTIVITY_FINE_BIN_MS) {
            Some(t) => t,
            None => return Ok(None),
        }
    };
    let (tie_s, tie_e) = find_tie_range_ms(best_scores, *best_first_off, best_off_idx, best_score);
    let (fine_ms, fine_score) = fine_activity_search(
        &ref_act.fine,
        &tgt_fine,
        best_scale,
        best_intercept_ms,
        tie_s,
        tie_e,
        &ref_act.starts,
        &tgt_act.starts,
        cancel,
    )
    .unwrap_or((best_intercept_ms, best_score));

    Ok(Some(DiscoveredAlignment {
        scale: best_scale,
        intercept_ms: fine_ms as f64,
        score: fine_score,
        margin,
    }))
}

fn activity_scale_candidates(reference: &[CueInterval], target: &[CueInterval]) -> Vec<f64> {
    let mut cands = STANDARD_SCALES.to_vec();
    let ref_span = reference.last().unwrap().start_ms - reference.first().unwrap().start_ms;
    let tgt_span = target.last().unwrap().start_ms - target.first().unwrap().start_ms;
    if ref_span > 0 && tgt_span > 0 {
        let ratio = ref_span as f64 / tgt_span as f64;
        if (ACTIVITY_MIN_SCALE..=ACTIVITY_MAX_SCALE).contains(&ratio) {
            cands.push(ratio);
        }
    }
    if reference.len() >= 20 && target.len() >= 20 {
        let rt = reference[reference.len() * 9 / 10].start_ms
            - reference[reference.len() / 10].start_ms;
        let tt =
            target[target.len() * 9 / 10].start_ms - target[target.len() / 10].start_ms;
        if rt > 0 && tt > 0 {
            let trim = rt as f64 / tt as f64;
            if (ACTIVITY_MIN_SCALE..=ACTIVITY_MAX_SCALE).contains(&trim)
                && cands.iter().all(|&c| (c - trim).abs() >= 0.0012)
            {
                cands.push(trim);
            }
        }
    }
    cands.retain(|s| s.is_finite() && (ACTIVITY_MIN_SCALE..=ACTIVITY_MAX_SCALE).contains(s));
    cands.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut unique: Vec<f64> = Vec::new();
    for s in cands {
        if unique.iter().all(|&u| (u - s).abs() >= ACTIVITY_SCALE_DEDUP) {
            unique.push(s);
        }
    }
    unique
}

fn retime_with_seed(
    reference: &[CueInterval],
    target: &[CueInterval],
    coarse_scale: f64,
    coarse_intercept_ms: f64,
    estimated_end_starts_ms: &HashSet<i64>,
    cancel: Option<&CancellationToken>,
) -> Result<Option<AutoSyncAlignmentResult>, AutoSyncError> {
    let ref_n = reference.len();
    let tgt_n = target.len();
    if ref_n < 4 || tgt_n < 4 || !coarse_scale.is_finite() || !(0.85..=1.15).contains(&coarse_scale)
    {
        return Ok(None);
    }

    let ref_s: Vec<f64> = reference.iter().map(|c| c.start_ms as f64).collect();
    let ref_e: Vec<f64> = reference.iter().map(|c| c.end_ms as f64).collect();
    let has_est = !estimated_end_starts_ms.is_empty();
    let mut est_prefix = vec![0usize; ref_n + 1];
    if has_est {
        for (i, c) in reference.iter().enumerate() {
            est_prefix[i + 1] = est_prefix[i] + usize::from(estimated_end_starts_ms.contains(&c.start_ms));
        }
    }

    let tgt_s: Vec<f64> = target
        .iter()
        .map(|c| (c.start_ms as f64 * coarse_scale + coarse_intercept_ms).max(0.0))
        .collect();
    let tgt_e: Vec<f64> = target
        .iter()
        .enumerate()
        .map(|(i, c)| (c.end_ms as f64 * coarse_scale + coarse_intercept_ms).max(tgt_s[i] + 1.0))
        .collect();

    // Compute banded DP row centers.
    let mut centers = vec![0usize; tgt_n + 1];
    for t in 0..tgt_n {
        let pred = tgt_s[t].round().max(0.0) as i64;
        centers[t] = reference.partition_point(|c| c.start_ms < pred);
    }
    centers[tgt_n] = reference.partition_point(|c| c.start_ms < tgt_e[tgt_n - 1].round().max(0.0) as i64);

    let rows = tgt_n + 1;
    let mut row_starts = vec![0usize; rows];
    let mut row_ends = vec![0usize; rows];
    let mut row_offsets = vec![0usize; rows + 1];
    let mut total_cells = 0usize;
    for t in 0..=tgt_n {
        let mut s = if t == 0 {
            0
        } else {
            centers[t].saturating_sub(BAND_RADIUS_CUES)
        };
        let e = (centers[t] + BAND_RADIUS_CUES).min(ref_n);
        if t > 0 && centers[t] > centers[t - 1] {
            let gap = centers[t] - centers[t - 1];
            if (BAND_RADIUS_CUES + 1..=DP_MAX_GAP_BRIDGE_CUES).contains(&gap) {
                s = s.min(centers[t - 1].saturating_sub(BAND_RADIUS_CUES));
            }
        }
        row_starts[t] = s;
        row_ends[t] = e;
        row_offsets[t] = total_cells;
        total_cells += e.saturating_sub(s) + 1;
    }
    row_offsets[rows] = total_cells;

    let mut codes = vec![DP_CODE_START; total_cells];
    let row_w = |r: usize| -> usize {
        if r <= tgt_n {
            (row_ends[r] - row_starts[r] + 1).max(BAND_RADIUS_CUES * 2 + 1)
        } else {
            BAND_RADIUS_CUES * 2 + 1
        }
    };
    let mut c0 = vec![f64::INFINITY; row_w(0)];
    let mut c1 = vec![f64::INFINITY; row_w(1)];
    let mut c2 = vec![f64::INFINITY; row_w(2)];
    let mut c3 = vec![f64::INFINITY; row_w(3)];
    c0[0] = 0.0;

    for t in 0..=tgt_n {
        if (t & 15) == 0 && cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(AutoSyncError::Cancelled);
        }
        let rs = row_starts[t];
        let re = row_ends[t];
        let ro = row_offsets[t];
        for r in rs..=re {
            let cell = c0[r - rs];
            if !cell.is_finite() {
                continue;
            }
            if r < re {
                let cand = cell + SKIP_REFERENCE_COST;
                if cand + 1e-9 < c0[r + 1 - rs] {
                    c0[r + 1 - rs] = cand;
                    codes[ro + r + 1 - rs] = DP_CODE_SKIP_REF;
                }
            }
            if t < tgt_n && r >= row_starts[t + 1] && r <= row_ends[t + 1] {
                let cand = cell + SKIP_TARGET_COST;
                let di = r - row_starts[t + 1];
                if cand + 1e-9 < c1[di] {
                    c1[di] = cand;
                    codes[row_offsets[t + 1] + di] = DP_CODE_SKIP_TGT;
                }
            }
            if t < tgt_n && r < ref_n {
                for (rc, tc, comp, code) in [
                    (1usize, 1usize, 0.0, DP_CODE_1_1),
                    (1, 2, GROUP_COMPLEXITY_COST, DP_CODE_1_2),
                    (2, 1, GROUP_COMPLEXITY_COST, DP_CODE_2_1),
                    (1, 3, GROUP_COMPLEXITY_COST * 2.0, DP_CODE_1_3),
                    (3, 1, GROUP_COMPLEXITY_COST * 2.0, DP_CODE_3_1),
                    (2, 2, GROUP_COMPLEXITY_COST * 2.0, DP_CODE_2_2),
                ] {
                    let nr = r + rc;
                    let nt = t + tc;
                    if nr > ref_n || nt > tgt_n {
                        continue;
                    }
                    if nr < row_starts[nt] || nr > row_ends[nt] {
                        continue;
                    }
                    let est = has_est && est_prefix[nr] != est_prefix[r];
                    let gc = compute_group_cost(
                        ref_s[r],
                        ref_e[nr - 1],
                        tgt_s[t],
                        tgt_e[nt - 1],
                        est,
                    );
                    if gc > MAX_GROUP_COST {
                        continue;
                    }
                    let cand = cell + gc + comp;
                    let di = nr - row_starts[nt];
                    let dest = match tc {
                        1 => &mut c1,
                        2 => &mut c2,
                        _ => &mut c3,
                    };
                    if cand + 1e-9 < dest[di] {
                        dest[di] = cand;
                        codes[row_offsets[nt] + di] = code;
                    }
                }
            }
        }
        if t < tgt_n {
            let nw = row_w(t + 4);
            let mut recycled = c0;
            recycled.resize(nw, f64::INFINITY);
            recycled.fill(f64::INFINITY);
            c0 = c1;
            c1 = c2;
            c2 = c3;
            c3 = recycled;
        }
    }

    let final_s = row_starts[tgt_n];
    let final_e = row_ends[tgt_n];
    let mut best_final_ref = usize::MAX;
    let mut best_final_cost = f64::INFINITY;
    for r in final_s..=final_e {
        let v = c0[r - final_s];
        if v < best_final_cost {
            best_final_cost = v;
            best_final_ref = r;
        }
    }
    if best_final_ref == usize::MAX {
        return Ok(None);
    }

    // Backtrack DP groups.
    let mut groups = Vec::with_capacity(tgt_n);
    let mut bt_r = best_final_ref;
    let mut bt_t = tgt_n;
    let mut cost_sum = 0.0;
    let guard_limit = (tgt_n + 1) * 8 + best_final_ref * 2 + 32;
    let mut guard = 0usize;
    while bt_r != 0 || bt_t != 0 {
        guard += 1;
        if guard > guard_limit || bt_r < row_starts[bt_t] || bt_r > row_ends[bt_t] {
            return Ok(None);
        }
        let code = codes[row_offsets[bt_t] + (bt_r - row_starts[bt_t])];
        let (rc, tc) = match code {
            DP_CODE_SKIP_REF => {
                bt_r -= 1;
                continue;
            }
            DP_CODE_SKIP_TGT => {
                bt_t -= 1;
                continue;
            }
            DP_CODE_1_1 => (1, 1),
            DP_CODE_1_2 => (1, 2),
            DP_CODE_2_1 => (2, 1),
            DP_CODE_1_3 => (1, 3),
            DP_CODE_3_1 => (3, 1),
            DP_CODE_2_2 => (2, 2),
            _ => return Ok(None),
        };
        let pr = bt_r - rc;
        let pt = bt_t - tc;
        let est = has_est && est_prefix[bt_r] != est_prefix[pr];
        let gc = compute_group_cost(ref_s[pr], ref_e[bt_r - 1], tgt_s[pt], tgt_e[bt_t - 1], est);
        cost_sum += gc;
        groups.push(AutoSyncCueGroup {
            reference_start_index: pr,
            reference_count: rc,
            target_start_index: pt,
            target_count: tc,
            cost: gc,
        });
        bt_r = pr;
        bt_t = pt;
    }
    if groups.is_empty() {
        return Ok(None);
    }
    groups.reverse();

    let mut matched_t = vec![false; tgt_n];
    let mut matched_r = vec![false; ref_n];
    for g in &groups {
        for flag in &mut matched_t[g.target_start_index..g.target_start_index + g.target_count] {
            *flag = true;
        }
        for flag in &mut matched_r[g.reference_start_index..g.reference_start_index + g.reference_count] {
            *flag = true;
        }
    }
    let matched_t_count = matched_t.iter().filter(|&&b| b).count();
    let matched_r_count = matched_r.iter().filter(|&&b| b).count();

    // Build retimed cues with ±3-group median anchor outlier rejection.
    let mut retimed: Vec<AutoSyncRetimedCue> = (0..tgt_n)
        .map(|i| {
            let s = tgt_s[i].round().max(0.0) as i64;
            let e = tgt_e[i].round().max(s as f64 + 1.0) as i64;
            AutoSyncRetimedCue {
                original_start_ms: target[i].start_ms,
                original_end_ms: target[i].end_ms,
                start_ms: s,
                end_ms: e,
            }
        })
        .collect();
    let raw_shifts: Vec<i64> = groups
        .iter()
        .map(|g| {
            reference[g.reference_start_index].start_ms
                - retimed[g.target_start_index].start_ms
        })
        .collect();
    let filtered_shifts = reject_local_shift_outliers(&raw_shifts);
    for (g, &shift) in groups.iter().zip(filtered_shifts.iter()) {
        for cue in &mut retimed[g.target_start_index..g.target_start_index + g.target_count] {
            let s = cue.start_ms.saturating_add(shift).max(0);
            let e = cue.end_ms.saturating_add(shift).max(s + 1);
            cue.start_ms = s;
            cue.end_ms = e;
        }
    }
    // Enforce monotonicity and avoid introducing overlaps.
    let mut prev_start = i64::MIN;
    for cue in &mut retimed {
        if cue.start_ms < prev_start {
            cue.start_ms = prev_start;
        }
        if cue.end_ms <= cue.start_ms {
            cue.end_ms = cue.start_ms + 1;
        }
        prev_start = cue.start_ms;
    }
    for i in 0..retimed.len().saturating_sub(1) {
        if target[i].end_ms > target[i + 1].start_ms {
            continue;
        }
        let next_s = retimed[i + 1].start_ms;
        if retimed[i].end_ms > next_s && next_s > retimed[i].start_ms {
            retimed[i].end_ms = next_s;
        }
    }

    let target_cov = matched_t_count as f64 / tgt_n as f64;
    let ref_cov = matched_r_count as f64 / ref_n as f64;
    let skip_t = tgt_n - matched_t_count;
    let skip_r = ref_n - matched_r_count;
    let longest_skip = longest_false_run(&matched_t);
    let avg_cost = cost_sum / groups.len() as f64;
    let mut residuals: Vec<f64> = groups
        .iter()
        .map(|g| (ref_s[g.reference_start_index] - tgt_s[g.target_start_index]).abs())
        .collect();
    residuals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median_res = residuals[residuals.len() / 2];

    let mut reasons = Vec::new();
    let min_matched = MIN_MATCHED_TARGET_CUES.min(tgt_n);
    if matched_t_count < min_matched {
        reasons.push(format!("matchedTarget={matched_t_count}<{min_matched}"));
    }
    if target_cov < MIN_TARGET_COVERAGE {
        reasons.push(format!("targetCoverage={target_cov:.3}<{MIN_TARGET_COVERAGE}"));
    }
    if avg_cost > MAX_AVERAGE_GROUP_COST {
        reasons.push(format!("avgGroupCost={avg_cost:.3}>{MAX_AVERAGE_GROUP_COST}"));
    }
    if longest_skip > MAX_LONGEST_TARGET_SKIP_RUN {
        reasons.push(format!("targetSkipRun={longest_skip}>{MAX_LONGEST_TARGET_SKIP_RUN}"));
    }
    let confident = reasons.is_empty();

    Ok(Some(AutoSyncAlignmentResult {
        cues: retimed,
        groups,
        target_coverage: target_cov,
        reference_coverage: ref_cov,
        skipped_target_cues: skip_t,
        skipped_reference_cues: skip_r,
        longest_target_skip_run: longest_skip,
        average_group_cost: avg_cost,
        confident,
        alignment_source: "dp-seeded",
        alignment_scale: coarse_scale,
        alignment_intercept_ms: coarse_intercept_ms,
        activity_score: 0.0,
        activity_margin: 0.0,
        coverage_segments_passed: 0,
        simple_group_ratio: 0.0,
        median_group_residual_ms: median_res,
        reject_reason: (!reasons.is_empty()).then(|| reasons.join(",")),
    }))
}

/// Smooths mis-paired DP group shifts using a `±3` neighbor median filter.
fn reject_local_shift_outliers(raw_shifts: &[i64]) -> Vec<i64> {
    let n = raw_shifts.len();
    if n < 3 {
        return raw_shifts.to_vec();
    }
    let mut out = raw_shifts.to_vec();
    let mut buf = Vec::with_capacity(LOCAL_SHIFT_RADIUS_GROUPS * 2 + 1);
    for (i, slot) in out.iter_mut().enumerate() {
        let lo = i.saturating_sub(LOCAL_SHIFT_RADIUS_GROUPS);
        let hi = (i + LOCAL_SHIFT_RADIUS_GROUPS).min(n - 1);
        buf.clear();
        buf.extend_from_slice(&raw_shifts[lo..=hi]);
        buf.sort_unstable();
        let med = buf[buf.len() / 2];
        if (raw_shifts[i] - med).abs() > LOCAL_SHIFT_MAX_DEVIATION_MS {
            *slot = med;
        }
    }
    out
}

fn compute_group_cost(ref_s: f64, ref_e: f64, tgt_s: f64, tgt_e: f64, est_end: bool) -> f64 {
    let start_err = (ref_s - tgt_s).abs() * INV_START_END_TOL;
    let end_err = (ref_e - tgt_e).abs() * INV_START_END_TOL;
    let ref_dur = (ref_e - ref_s).max(1.0);
    let tgt_dur = (tgt_e - tgt_s).max(1.0);
    let mid_err = ((ref_s + ref_e) * 0.5 - (tgt_s + tgt_e) * 0.5).abs() * INV_MIDPOINT_TOL;
    let dur_err = (ref_dur - tgt_dur).abs() * INV_DURATION_TOL;
    if est_end {
        start_err * 0.58 + end_err * 0.16 + mid_err * 0.16 + dur_err * 0.10
    } else {
        start_err * 0.34 + end_err * 0.34 + mid_err * 0.18 + dur_err * 0.14
    }
}

struct FinalizeCandidate {
    cand_scale: f64,
    cand_intercept: f64,
    cand_score: f64,
    cand_margin: f64,
    delay_only: bool,
    allow_ambiguous_margin: bool,
}

fn finalize_discovered(
    mut res: AutoSyncAlignmentResult,
    ref_size: usize,
    tgt_size: usize,
    cand: FinalizeCandidate,
) -> AutoSyncAlignmentResult {
    let FinalizeCandidate {
        cand_scale,
        cand_intercept,
        cand_score,
        cand_margin,
        delay_only,
        allow_ambiguous_margin,
    } = cand;
    let segs = coverage_segments_passed(&res.groups, tgt_size);
    let simple_ratio = structural_group_ratio(&res, ref_size, tgt_size);
    let small = tgt_size < 8;
    let req_score = if small { 0.72 } else { ACTIVITY_MIN_SCORE };
    let req_margin = if small { 0.03 } else { ACTIVITY_MIN_MARGIN };
    let req_segs = if small { 2 } else { 3 };
    let margin_ok = cand_margin >= req_margin || (delay_only && allow_ambiguous_margin);

    let matched_t = tgt_size.saturating_sub(res.skipped_target_cues);
    let skip_only_ok = !res.confident
        && res.longest_target_skip_run > MAX_LONGEST_TARGET_SKIP_RUN
        && matched_t >= MIN_MATCHED_TARGET_CUES.min(tgt_size)
        && res.target_coverage >= MIN_TARGET_COVERAGE
        && res.average_group_cost <= MAX_AVERAGE_GROUP_COST;

    let mut reasons = Vec::new();
    if !skip_only_ok
        && let Some(r) = res.reject_reason.take()
    {
        reasons.push(r);
    }
    if cand_score < req_score {
        reasons.push(format!("activityScore={cand_score:.3}<{req_score}"));
    }
    if !margin_ok {
        reasons.push(format!("activityMargin={cand_margin:.3}<{req_margin}"));
    }
    if segs < req_segs {
        reasons.push(format!("coverageSegments={segs}<{req_segs}"));
    }
    if res.target_coverage < DISCOVERED_MIN_TARGET_COVERAGE {
        reasons.push(format!(
            "targetCoverage={:.3}<{DISCOVERED_MIN_TARGET_COVERAGE}",
            res.target_coverage
        ));
    }
    if res.average_group_cost > DISCOVERED_MAX_AVERAGE_GROUP_COST {
        reasons.push(format!(
            "avgGroupCost={:.3}>{DISCOVERED_MAX_AVERAGE_GROUP_COST}",
            res.average_group_cost
        ));
    }
    if simple_ratio < DISCOVERED_MIN_SIMPLE_GROUP_RATIO {
        reasons.push(format!(
            "simpleRatio={simple_ratio:.3}<{DISCOVERED_MIN_SIMPLE_GROUP_RATIO}"
        ));
    }

    res.confident = reasons.is_empty();
    res.reject_reason = (!reasons.is_empty()).then(|| reasons.join(","));
    res.alignment_source = if delay_only {
        "delay-only-validated"
    } else {
        "activity-correlation"
    };
    res.alignment_scale = cand_scale;
    res.alignment_intercept_ms = cand_intercept;
    res.activity_score = cand_score;
    res.activity_margin = cand_margin;
    res.coverage_segments_passed = segs;
    res.simple_group_ratio = simple_ratio;
    res
}

fn coverage_segments_passed(groups: &[AutoSyncCueGroup], size: usize) -> usize {
    if size < 4 || groups.is_empty() {
        return 0;
    }
    let mut matched = vec![false; size];
    let mut seg_costs: [Vec<f64>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for g in groups {
        let end = (g.target_start_index + g.target_count).min(size);
        for flag in &mut matched[g.target_start_index..end] {
            *flag = true;
        }
        let seg = ((g.target_start_index + g.target_count.saturating_sub(1) / 2) * 3 / size).min(2);
        for _ in g.target_start_index..end {
            seg_costs[seg].push(g.cost);
        }
    }
    let mut passed = 0usize;
    for seg in 0..3 {
        let s = seg * size / 3;
        let e = if seg == 2 { size } else { (seg + 1) * size / 3 };
        let len = (e - s).max(1);
        let m = matched[s..e].iter().filter(|&&b| b).count();
        let cnt = seg_costs[seg].len();
        let avg = if cnt == 0 {
            f64::INFINITY
        } else {
            seg_costs[seg].iter().sum::<f64>() / cnt as f64
        };
        let med = if cnt == 0 {
            f64::INFINITY
        } else {
            median_f64(&seg_costs[seg])
        };
        if m as f64 / len as f64 >= COVERAGE_SEGMENT_MIN_COVERAGE
            && avg <= COVERAGE_SEGMENT_MAX_AVERAGE_COST
            && med <= 0.85
            && cnt >= COVERAGE_SEGMENT_MIN_GROUPS.min(len)
        {
            passed += 1;
        }
    }
    passed
}

fn structural_group_ratio(res: &AutoSyncAlignmentResult, ref_size: usize, tgt_size: usize) -> f64 {
    if res.groups.is_empty() {
        return 0.0;
    }
    let mut compat = res
        .groups
        .iter()
        .filter(|g| g.reference_count <= 2 && g.target_count <= 2)
        .count();
    if res.target_coverage >= 0.80 && res.reference_coverage >= 0.80 {
        if ref_size as f64 / tgt_size.max(1) as f64 >= 1.60 {
            compat += res
                .groups
                .iter()
                .filter(|g| g.reference_count == 3 && g.target_count == 1)
                .count();
        }
        if tgt_size as f64 / ref_size.max(1) as f64 >= 1.60 {
            compat += res
                .groups
                .iter()
                .filter(|g| g.reference_count == 1 && g.target_count == 3)
                .count();
        }
    }
    compat as f64 / res.groups.len() as f64
}

fn refine_validated_delay_offset(
    reference: &[CueInterval],
    target: &[CueInterval],
    groups: &[AutoSyncCueGroup],
    current_offset_ms: f64,
) -> f64 {
    if groups.len() < DELAY_REFINEMENT_MIN_GROUPS {
        return current_offset_ms;
    }
    let one_to_one: Vec<&AutoSyncCueGroup> = groups
        .iter()
        .filter(|g| g.reference_count == 1 && g.target_count == 1)
        .collect();
    let chosen: Vec<f64> = if one_to_one.len() >= DELAY_REFINEMENT_MIN_GROUPS {
        one_to_one
            .iter()
            .map(|g| {
                (reference[g.reference_start_index].start_ms
                    - target[g.target_start_index].start_ms) as f64
            })
            .collect()
    } else {
        groups
            .iter()
            .map(|g| {
                (reference[g.reference_start_index].start_ms
                    - target[g.target_start_index].start_ms) as f64
            })
            .collect()
    };
    let med = median_f64(&chosen);
    if med.is_finite() && (med - current_offset_ms).abs() <= DELAY_REFINEMENT_MAX_DELTA_MS {
        med
    } else {
        current_offset_ms
    }
}

fn with_uniform_delay_cues(
    mut res: AutoSyncAlignmentResult,
    reference: &[CueInterval],
    target: &[CueInterval],
    offset_ms: f64,
) -> AutoSyncAlignmentResult {
    let off = offset_ms.round() as i64;
    res.cues = target
        .iter()
        .map(|c| {
            let s = c.start_ms.saturating_add(off).max(0);
            let e = c.end_ms.saturating_add(off).max(s + 1);
            AutoSyncRetimedCue {
                original_start_ms: c.start_ms,
                original_end_ms: c.end_ms,
                start_ms: s,
                end_ms: e,
            }
        })
        .collect();
    res.alignment_scale = 1.0;
    res.alignment_intercept_ms = offset_ms;
    if !res.groups.is_empty() {
        let mut residuals: Vec<f64> = res
            .groups
            .iter()
            .map(|g| {
                (reference[g.reference_start_index].start_ms as f64
                    - (target[g.target_start_index].start_ms as f64 + offset_ms))
                    .abs()
            })
            .collect();
        residuals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        res.median_group_residual_ms = residuals[residuals.len() / 2];
    }
    res
}

fn estimate_refined_affine(
    reference: &[CueInterval],
    target: &[CueInterval],
    groups: &[AutoSyncCueGroup],
) -> Option<(f64, f64)> {
    let one_to_one: Vec<AutoSyncCueGroup> = groups
        .iter()
        .copied()
        .filter(|g| g.reference_count == 1 && g.target_count == 1)
        .collect();
    let sel = if one_to_one.len() >= 24 {
        &one_to_one[..]
    } else {
        groups
    };
    if sel.len() < 18 {
        return None;
    }
    let third = sel.len() / 3;
    let mut slopes = Vec::with_capacity(third);
    for k in 0..third {
        let lo = sel[k];
        let hi = sel[sel.len() - third + k];
        let dt = (target[hi.target_start_index].start_ms - target[lo.target_start_index].start_ms) as f64;
        if dt < 60_000.0 {
            continue;
        }
        let s = (reference[hi.reference_start_index].start_ms
            - reference[lo.reference_start_index].start_ms) as f64
            / dt;
        if s.is_finite() && (ACTIVITY_MIN_SCALE..=ACTIVITY_MAX_SCALE).contains(&s) {
            slopes.push(s);
        }
    }
    if slopes.len() < 6 {
        return None;
    }
    let scale = median_f64(&slopes);
    let intercepts: Vec<f64> = sel
        .iter()
        .map(|g| {
            reference[g.reference_start_index].start_ms as f64
                - target[g.target_start_index].start_ms as f64 * scale
        })
        .collect();
    let intercept = median_f64(&intercepts);
    (scale.is_finite() && intercept.is_finite()).then_some((scale, intercept))
}

fn can_try_sparse_target(reference: &[CueInterval], target: &[CueInterval]) -> bool {
    target.len() >= SPARSE_TARGET_MIN_CUES
        && reference.len() >= target.len() * SPARSE_TARGET_MIN_REF_RATIO
}

fn find_sparse_target_alignment(
    reference: &[CueInterval],
    target: &[CueInterval],
    ref_starts: &[i64],
    cancel: Option<&CancellationToken>,
) -> Result<Option<AutoSyncAlignmentResult>, AutoSyncError> {
    if let Some(res) = search_sparse(reference, target, ref_starts, ACTIVITY_MAX_OFFSET_MS, cancel)? {
        return Ok(Some(res));
    }
    let (Some(first), Some(last)) = (reference.first(), reference.last()) else {
        return Ok(None);
    };
    let ref_span = last.start_ms.saturating_sub(first.start_ms);
    if ref_span < ACTIVITY_WIDE_MAX_OFFSET_MS {
        return Ok(None);
    }
    search_sparse(reference, target, ref_starts, ACTIVITY_WIDE_MAX_OFFSET_MS, cancel)
}

fn search_sparse(
    reference: &[CueInterval],
    target: &[CueInterval],
    ref_starts: &[i64],
    max_offset_ms: i64,
    cancel: Option<&CancellationToken>,
) -> Result<Option<AutoSyncAlignmentResult>, AutoSyncError> {
    let half_bins = (max_offset_ms / SPARSE_TARGET_BIN_MS) as usize;
    let bin_count = half_bins * 2 + 1;
    let distinct_bins =
        ((SPARSE_TARGET_DISTINCT_OFFSET_MS + SPARSE_TARGET_BIN_MS - 1) / SPARSE_TARGET_BIN_MS) as usize;
    let mut votes = vec![0i32; bin_count];
    let mut candidates = Vec::new();

    for &scale in &STANDARD_SCALES {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(AutoSyncError::Cancelled);
        }
        votes.fill(0);
        let scaled: Vec<i64> = target
            .iter()
            .map(|c| (c.start_ms as f64 * scale).round() as i64)
            .collect();
        for &ts in &scaled {
            let mut r = ref_starts.partition_point(|&rs| rs < ts - max_offset_ms);
            let mut last_bin = usize::MAX;
            while r < ref_starts.len() && ref_starts[r] <= ts + max_offset_ms {
                let b = ((ref_starts[r] - ts + max_offset_ms) / SPARSE_TARGET_BIN_MS)
                    .clamp(0, bin_count as i64 - 1) as usize;
                if b != last_bin {
                    votes[b] += 1;
                    last_bin = b;
                }
                r += 1;
            }
        }
        let mut peaks: Vec<usize> = Vec::new();
        while peaks.len() < 8 {
            let mut best_b = usize::MAX;
            let mut best_sum = 3i32;
            for b in 0..bin_count {
                let sum = votes[b]
                    + if b > 0 { votes[b - 1] } else { 0 }
                    + if b + 1 < bin_count { votes[b + 1] } else { 0 };
                if sum > best_sum && peaks.iter().all(|&p| b.abs_diff(p) >= distinct_bins) {
                    best_sum = sum;
                    best_b = b;
                }
            }
            if best_b == usize::MAX {
                break;
            }
            peaks.push(best_b);
        }
        for p in peaks {
            let approx = (p as i64 - half_bins as i64) * SPARSE_TARGET_BIN_MS;
            if let Some(c) = eval_sparse_peak(reference, target, ref_starts, &scaled, scale, approx) {
                candidates.push(c);
            }
        }
    }

    let Some(best_idx) = candidates
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.score.partial_cmp(&b.1.score).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(i, _)| i)
    else {
        return Ok(None);
    };
    let best = &candidates[best_idx];
    let tgt_end = target.iter().map(|c| c.end_ms).max().unwrap_or(0) as f64;
    let best_end = tgt_end * best.scale + best.offset_ms;
    let mut second = 0.0;
    for (i, other) in candidates.iter().enumerate() {
        if i == best_idx {
            continue;
        }
        let diff = (best.offset_ms - other.offset_ms)
            .abs()
            .max((best_end - (tgt_end * other.scale + other.offset_ms)).abs());
        if diff >= SPARSE_TARGET_DISTINCT_OFFSET_MS as f64 && other.score > second {
            second = other.score;
        }
    }
    let margin = best.score - second;
    let is_small = target.len() < SPARSE_TARGET_SMALL_LIMIT;
    let req_segs = if target.len() < 12 { 2 } else { 3 };
    if best.matched < SPARSE_TARGET_MIN_CUES
        || best.match_ratio
            < if is_small {
                SPARSE_TARGET_SMALL_MIN_MATCH_RATIO
            } else {
                SPARSE_TARGET_MIN_MATCH_RATIO
            }
        || best.activity_cov
            < if is_small {
                SPARSE_TARGET_SMALL_MIN_ACTIVITY_COVERAGE
            } else {
                SPARSE_TARGET_MIN_ACTIVITY_COVERAGE
            }
        || margin
            < if is_small {
                SPARSE_TARGET_SMALL_MIN_MARGIN
            } else {
                SPARSE_TARGET_MIN_MARGIN
            }
        || best.median_res
            > if is_small {
                SPARSE_TARGET_SMALL_MAX_MEDIAN_RESIDUAL_MS
            } else {
                SPARSE_TARGET_MAX_MEDIAN_RESIDUAL_MS
            }
        || best.segments_passed < req_segs
    {
        return Ok(None);
    }

    let cues = target
        .iter()
        .map(|c| {
            let s = ((c.start_ms as f64) * best.scale + best.offset_ms)
                .round()
                .max(0.0) as i64;
            let e = ((c.end_ms as f64) * best.scale + best.offset_ms)
                .round()
                .max(s as f64 + 1.0) as i64;
            AutoSyncRetimedCue {
                original_start_ms: c.start_ms,
                original_end_ms: c.end_ms,
                start_ms: s,
                end_ms: e,
            }
        })
        .collect();
    Ok(Some(AutoSyncAlignmentResult {
        cues,
        groups: Vec::new(),
        target_coverage: best.match_ratio,
        reference_coverage: best.matched as f64 / reference.len() as f64,
        skipped_target_cues: target.len() - best.matched,
        skipped_reference_cues: reference.len().saturating_sub(best.matched),
        longest_target_skip_run: best.longest_skip,
        average_group_cost: best.median_res / START_END_TOLERANCE_MS,
        confident: true,
        alignment_source: if (best.scale - 1.0).abs() < f64::EPSILON {
            "sparse-target-delay"
        } else {
            "sparse-target-affine"
        },
        alignment_scale: best.scale,
        alignment_intercept_ms: best.offset_ms,
        activity_score: best.score,
        activity_margin: margin,
        coverage_segments_passed: best.segments_passed,
        simple_group_ratio: 1.0,
        median_group_residual_ms: best.median_res,
        reject_reason: None,
    }))
}

struct SparseCand {
    scale: f64,
    offset_ms: f64,
    score: f64,
    match_ratio: f64,
    activity_cov: f64,
    matched: usize,
    median_res: f64,
    segments_passed: usize,
    longest_skip: usize,
}

fn eval_sparse_peak(
    reference: &[CueInterval],
    target: &[CueInterval],
    ref_starts: &[i64],
    scaled: &[i64],
    scale: f64,
    approx_offset_ms: i64,
) -> Option<SparseCand> {
    let mut coarse_diffs = Vec::new();
    for &ts in scaled {
        if let Some(idx) = nearest_ref_idx(ref_starts, ts + approx_offset_ms, None, 1_000) {
            coarse_diffs.push((ref_starts[idx] - ts) as f64);
        }
    }
    if coarse_diffs.len() < 4 {
        return None;
    }
    let refined = median_f64(&coarse_diffs);
    let rounded = refined.round() as i64;
    let mut matched = vec![false; target.len()];
    let mut abs_res = Vec::new();
    let mut signed = vec![0.0f64; target.len()];
    let mut last_ref: Option<usize> = None;
    for (t, &ts) in scaled.iter().enumerate() {
        if let Some(idx) = nearest_ref_idx(
            ref_starts,
            ts.saturating_add(rounded),
            last_ref,
            SPARSE_TARGET_MATCH_TOLERANCE_MS,
        ) {
            last_ref = Some(idx);
            matched[t] = true;
            let diff = ref_starts[idx].saturating_sub(ts) as f64;
            signed[t] = diff;
            abs_res.push((diff - refined).abs());
        }
    }
    if abs_res.is_empty() {
        return None;
    }
    let median_res = median_f64(&abs_res);

    let mut total_dur = 0i64;
    let mut overlapped = 0i64;
    for (t, c) in target.iter().enumerate() {
        let ts = scaled[t].saturating_add(rounded);
        let te = ((c.end_ms as f64 * scale).round() as i64)
            .saturating_add(rounded)
            .max(ts.saturating_add(1))
            .min(ts.saturating_add(ACTIVITY_MAX_CUE_DURATION_MS));
        total_dur = total_dur.saturating_add(te.saturating_sub(ts));
        let min_rs = ts.saturating_sub(ACTIVITY_MAX_CUE_DURATION_MS);
        let mut r = reference.partition_point(|rc| rc.start_ms < min_rs);
        let mut cov_until = ts;
        while r < reference.len() && reference[r].start_ms < te {
            let rs = reference[r].start_ms;
            let re = reference[r]
                .end_ms
                .max(rs.saturating_add(1))
                .min(rs.saturating_add(ACTIVITY_MAX_CUE_DURATION_MS));
            if re > cov_until {
                let s = cov_until.max(rs);
                let e = te.min(re);
                if e > s {
                    overlapped = overlapped.saturating_add(e.saturating_sub(s));
                    cov_until = e;
                    if cov_until >= te {
                        break;
                    }
                }
            }
            r += 1;
        }
    }
    let activity_cov = if total_dur <= 0 {
        0.0
    } else {
        overlapped as f64 / total_dur as f64
    };
    let seg_count = if target.len() < 12 { 2 } else { 3 };
    let mut segs_passed = 0usize;
    for seg in 0..seg_count {
        let from = seg * target.len() / seg_count;
        let to = if seg + 1 == seg_count {
            target.len()
        } else {
            (seg + 1) * target.len() / seg_count
        };
        let vals: Vec<f64> = (from..to)
            .filter(|&i| matched[i])
            .map(|i| signed[i])
            .collect();
        if vals.len() >= 2
            && vals.len() as f64 / (to - from).max(1) as f64 >= SPARSE_TARGET_SEGMENT_MIN_MATCH_RATIO
            && (median_f64(&vals) - refined).abs() <= SPARSE_TARGET_SEGMENT_MAX_OFFSET_DELTA_MS
        {
            segs_passed += 1;
        }
    }
    let matched_count = abs_res.len();
    let ratio = matched_count as f64 / target.len() as f64;
    Some(SparseCand {
        scale,
        offset_ms: refined,
        score: ratio * 0.65 + activity_cov * 0.35,
        match_ratio: ratio,
        activity_cov,
        matched: matched_count,
        median_res,
        segments_passed: segs_passed,
        longest_skip: longest_false_run(&matched),
    })
}

fn nearest_ref_idx(
    ref_starts: &[i64],
    expected: i64,
    min_excl: Option<usize>,
    max_dist: i64,
) -> Option<usize> {
    let ins = ref_starts.partition_point(|&v| v < expected);
    let mut best: Option<(usize, i64)> = None;
    for cand in [ins.checked_sub(1), Some(ins)].into_iter().flatten() {
        if cand >= ref_starts.len() {
            continue;
        }
        if let Some(m) = min_excl
            && cand <= m
        {
            continue;
        }
        let d = (ref_starts[cand] - expected).abs();
        if d <= max_dist && best.is_none_or(|(_, bd)| d < bd) {
            best = Some((cand, d));
        }
    }
    best.map(|(i, _)| i)
}

/// Conservative 2-piece split alignment for intro-cut / mid-film cut drift when global
/// single-offset/single-FPS alignment fails. Each half must independently achieve a confident
/// constant-delay lock with a distinct offset (`>= 1_000 ms` jump).
fn try_piecewise_cut_alignment(
    target: &[CueInterval],
    ref_act: &PreparedActivity,
    cancel: Option<&CancellationToken>,
) -> Result<Option<AutoSyncAlignmentResult>, AutoSyncError> {
    if target.len() < MIN_FULL_DIALOGUE_CUES * 2 {
        return Ok(None);
    }
    // Collect top candidate split boundaries: largest dialogue gaps plus midpoint.
    let mut splits: Vec<(i64, usize)> = Vec::new();
    for i in MIN_FULL_DIALOGUE_CUES..(target.len() - MIN_FULL_DIALOGUE_CUES + 1) {
        let gap = target[i].start_ms - target[i - 1].end_ms;
        if gap >= 5_000 {
            splits.push((gap, i));
        }
    }
    splits.sort_by(|a, b| b.0.cmp(&a.0));
    splits.truncate(5);
    if splits.is_empty() {
        splits.push((0, target.len() / 2));
    }

    for (_, split_idx) in splits {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(AutoSyncError::Cancelled);
        }
        let left = &target[..split_idx];
        let right = &target[split_idx..];
        let (Some(left_act), Some(right_act)) = (
            PreparedActivity::build(left),
            PreparedActivity::build(right),
        ) else {
            continue;
        };
        let (Some(la), Some(ra)) = (
            find_delay_only_prepared(ref_act, &left_act, left.len(), true, false, None, cancel),
            find_delay_only_prepared(ref_act, &right_act, right.len(), true, false, None, cancel),
        ) else {
            continue;
        };
        if la.score < DELAY_ONLY_MIN_SCORE || ra.score < DELAY_ONLY_MIN_SCORE {
            continue;
        }
        if (la.offset_ms - ra.offset_ms).abs() < 1_000.0 {
            continue;
        }
        let l_off = la.offset_ms.round() as i64;
        let r_off = ra.offset_ms.round() as i64;
        let mut cues = Vec::with_capacity(target.len());
        for c in left {
            let s = c.start_ms.saturating_add(l_off).max(0);
            let e = c.end_ms.saturating_add(l_off).max(s + 1);
            cues.push(AutoSyncRetimedCue {
                original_start_ms: c.start_ms,
                original_end_ms: c.end_ms,
                start_ms: s,
                end_ms: e,
            });
        }
        for c in right {
            let s = c.start_ms.saturating_add(r_off).max(0);
            let e = c.end_ms.saturating_add(r_off).max(s + 1);
            cues.push(AutoSyncRetimedCue {
                original_start_ms: c.start_ms,
                original_end_ms: c.end_ms,
                start_ms: s,
                end_ms: e,
            });
        }
        // Verify split remains monotonic across cut boundary.
        if cues[split_idx].start_ms < cues[split_idx - 1].start_ms {
            continue;
        }
        let score = (la.score * left.len() as f64 + ra.score * right.len() as f64)
            / target.len() as f64;
        return Ok(Some(AutoSyncAlignmentResult {
            cues,
            groups: Vec::new(),
            target_coverage: 1.0,
            reference_coverage: 0.0,
            skipped_target_cues: 0,
            skipped_reference_cues: 0,
            longest_target_skip_run: 0,
            average_group_cost: 0.0,
            confident: true,
            alignment_source: "piecewise-cut",
            alignment_scale: 1.0,
            alignment_intercept_ms: ra.offset_ms,
            activity_score: score,
            activity_margin: la.margin.min(ra.margin),
            coverage_segments_passed: 3,
            simple_group_ratio: 1.0,
            median_group_residual_ms: 0.0,
            reject_reason: None,
        }));
    }
    Ok(None)
}

fn longest_false_run(flags: &[bool]) -> usize {
    let mut best = 0usize;
    let mut cur = 0usize;
    for &b in flags {
        if b {
            cur = 0;
        } else {
            cur += 1;
            if cur > best {
                best = cur;
            }
        }
    }
    best
}

fn median_f64(vals: &[f64]) -> f64 {
    let mut s = vals.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = s.len();
    if n.is_multiple_of(2) {
        (s[n / 2 - 1] + s[n / 2]) * 0.5
    } else {
        s[n / 2]
    }
}

/// Computes SHA-256 hex digest of raw subtitle bytes or media identifier for stable cache keying.
pub fn content_sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Composite cache key `(media_hash, subtitle_content_hash)` forbidding ephemeral `nuvio-sub://` UUIDs.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AutoSyncCacheKey {
    media_hash: String,
    subtitle_content_hash: String,
}

impl AutoSyncCacheKey {
    pub fn new(media_hash: impl Into<String>, subtitle_content_hash: impl Into<String>) -> Result<Self, AutoSyncError> {
        let m = media_hash.into();
        let s = subtitle_content_hash.into();
        if m.starts_with("nuvio-sub://") || s.starts_with("nuvio-sub://") {
            return Err(AutoSyncError::EphemeralCacheKey(
                "nuvio-sub:// ephemeral UUIDs cannot be used as AutoSync cache keys".to_owned(),
            ));
        }
        if m.trim().is_empty() || s.trim().is_empty() {
            return Err(AutoSyncError::EphemeralCacheKey(
                "cache key hashes must be non-empty".to_owned(),
            ));
        }
        Ok(Self {
            media_hash: m,
            subtitle_content_hash: s,
        })
    }

    pub fn media_hash(&self) -> &str {
        &self.media_hash
    }

    pub fn subtitle_content_hash(&self) -> &str {
        &self.subtitle_content_hash
    }
}

/// LRU cache storing alignment results keyed strictly by `(media_hash, subtitle_content_hash)`.
#[derive(Debug, Clone)]
pub struct AutoSyncResultCache {
    inner: Arc<Mutex<LruCache<AutoSyncCacheKey, AutoSyncAlignmentResult>>>,
}

impl Default for AutoSyncResultCache {
    fn default() -> Self {
        Self::new(16)
    }
}

impl AutoSyncResultCache {
    pub fn new(capacity: usize) -> Self {
        let cap = NonZeroUsize::new(capacity.max(1)).expect("nonzero");
        Self {
            inner: Arc::new(Mutex::new(LruCache::new(cap))),
        }
    }

    pub fn get(&self, key: &AutoSyncCacheKey) -> Option<AutoSyncAlignmentResult> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .cloned()
    }

    pub fn insert(&self, key: AutoSyncCacheKey, result: AutoSyncAlignmentResult) {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .put(key, result);
    }
}

/// Additive delay state tracking AutoSync offset independently from manual user nudges.
/// Invariant: `effective_delay_ms() == autosync_offset_ms + user_nudge_ms`.
#[derive(Debug, Clone)]
pub struct SubtitleDelayState {
    autosync_offset_ms: i64,
    user_nudge_ms: i64,
    active_token: CancellationToken,
}

impl Default for SubtitleDelayState {
    fn default() -> Self {
        Self {
            autosync_offset_ms: 0,
            user_nudge_ms: 0,
            active_token: CancellationToken::new(),
        }
    }
}

impl SubtitleDelayState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn autosync_offset_ms(&self) -> i64 {
        self.autosync_offset_ms
    }

    pub fn user_nudge_ms(&self) -> i64 {
        self.user_nudge_ms
    }

    pub fn effective_delay_ms(&self) -> i64 {
        self.autosync_offset_ms
            .saturating_add(self.user_nudge_ms)
            .clamp(-60_000, 60_000)
    }

    /// Starts a fresh AutoSync job, cancelling any previous in-flight token.
    pub fn begin_autosync(&mut self) -> CancellationToken {
        self.active_token.cancel();
        let next = CancellationToken::new();
        self.active_token = next.clone();
        next
    }

    /// Applies an AutoSync-computed offset without clobbering manual user nudge.
    pub fn set_autosync_offset_ms(&mut self, offset_ms: i64) -> i64 {
        self.autosync_offset_ms = offset_ms.clamp(-60_000, 60_000);
        self.effective_delay_ms()
    }

    /// Applies a manual user nudge (cancels any active AutoSync run per desktop UX contract).
    pub fn nudge_user_delay_ms(&mut self, delta_ms: i64) -> i64 {
        self.active_token.cancel();
        self.user_nudge_ms = self.user_nudge_ms.saturating_add(delta_ms).clamp(-60_000, 60_000);
        self.effective_delay_ms()
    }

    /// Sets manual user delay explicitly and cancels any active AutoSync run.
    pub fn set_user_nudge_ms(&mut self, nudge_ms: i64) -> i64 {
        self.active_token.cancel();
        self.user_nudge_ms = nudge_ms.clamp(-60_000, 60_000);
        self.effective_delay_ms()
    }

    /// Resets manual user nudge while keeping `autosync_offset_ms` intact.
    pub fn reset_user_nudge(&mut self) -> i64 {
        self.active_token.cancel();
        self.user_nudge_ms = 0;
        self.effective_delay_ms()
    }

    /// Cancels AutoSync on built-in track selection, subtitle disable, or player dispose.
    pub fn cancel_for_track_change_or_dispose(&mut self) {
        self.active_token.cancel();
        self.autosync_offset_ms = 0;
    }

    pub fn is_active_cancelled(&self) -> bool {
        self.active_token.is_cancelled()
    }
}

#[cfg(test)]
mod v2_bounds_tests {
    use super::*;

    #[test]
    fn align_subtitles_v2_handles_unsorted_duplicates_and_extreme_timestamps() {
        let mut cues = Vec::new();
        for i in 0..30 {
            let s = if i == 0 {
                i64::MIN / 2
            } else if i == 29 {
                i64::MAX / 2
            } else {
                1000 * (30 - i)
            };
            cues.push(CueInterval {
                start_ms: s,
                end_ms: s.saturating_add(500),
                text: "line".to_owned(),
            });
        }
        // Duplicate-only input after normalization drops below MIN_FULL_DIALOGUE_CUES.
        let dups: Vec<CueInterval> = (0..30)
            .map(|_| CueInterval {
                start_ms: 5_000,
                end_ms: 5_500,
                text: "dup".to_owned(),
            })
            .collect();
        let empty_set = HashSet::new();
        let _ = align_subtitles_v2(&cues, &cues, &empty_set, false, None).unwrap();
        assert!(align_subtitles_v2(&dups, &dups, &empty_set, false, None).unwrap().is_none());
    }

    #[test]
    fn eval_sparse_peak_handles_mismatched_ref_starts_and_extreme_timestamps() {
        let reference = vec![
            CueInterval {
                start_ms: 1_000,
                end_ms: 2_000,
                text: "a".to_owned(),
            },
            CueInterval {
                start_ms: 3_000,
                end_ms: 4_000,
                text: "b".to_owned(),
            },
        ];
        // Intentionally longer than `reference` to ensure we never index `reference` via `ref_starts` index.
        let ref_starts = vec![1_000, 3_000, 5_000, 7_000, i64::MAX];
        let target: Vec<CueInterval> = [1_000, 3_000, 5_000, 7_000, i64::MAX]
            .into_iter()
            .map(|s| CueInterval {
                start_ms: s,
                end_ms: s.saturating_add(500),
                text: "t".to_owned(),
            })
            .collect();
        let scaled: Vec<i64> = target.iter().map(|c| c.start_ms).collect();
        let _ = eval_sparse_peak(&reference, &target, &ref_starts, &scaled, 1.0, 0);
    }
}
