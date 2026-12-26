use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

pub const CHAPTER_SKIP_PROVIDER: &str = "chapters";
pub const MIN_CHAPTER_SKIP_DURATION_SEC: f64 = 5.0;
pub const MAX_CHAPTER_SKIP_DURATION_SEC: f64 = 240.0;
pub const MAX_CHAPTER_CREDITS_DURATION_SEC: f64 = 900.0;

/// Container chapter entry matching `libmpv` `chapter-list/<i>/{time,title}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MpvChapter {
    pub start_ms: i64,
    pub title: String,
}

impl MpvChapter {
    pub fn new(start_ms: i64, title: impl Into<String>) -> Self {
        Self {
            start_ms,
            title: title.into(),
        }
    }

    /// Converts `libmpv` `chapter-list/<i>/time` (seconds) into `MpvChapter`.
    /// Rejects non-finite or negative timestamps.
    pub fn from_mpv_seconds(time_sec: f64, title: impl Into<String>) -> Option<Self> {
        if !time_sec.is_finite() || time_sec < 0.0 {
            return None;
        }
        let start_ms = (time_sec * 1_000.0).round();
        if !start_ms.is_finite() || start_ms > i64::MAX as f64 {
            return None;
        }
        Some(Self {
            start_ms: start_ms as i64,
            title: title.into(),
        })
    }
}

/// Skip interval matching `SkipModels.kt`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkipInterval {
    pub start_time: f64,
    pub end_time: f64,
    #[serde(rename = "type")]
    pub interval_type: String,
    pub provider: String,
}

impl SkipInterval {
    pub fn new(
        start_time: f64,
        end_time: f64,
        interval_type: impl Into<String>,
        provider: impl Into<String>,
    ) -> Self {
        Self {
            start_time,
            end_time,
            interval_type: interval_type.into(),
            provider: provider.into(),
        }
    }

    pub fn has_valid_seek_times(&self) -> bool {
        self.start_time.is_finite()
            && self.end_time.is_finite()
            && self.start_time >= 0.0
            && self.end_time > self.start_time
            && self.end_time * 1_000.0 < i64::MAX as f64
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChapterType {
    Opening,
    Ending,
    Credits,
    Recap,
    Intro,
    Preview,
    PostCredits,
}

impl ChapterType {
    fn skip_interval_type(self) -> &'static str {
        match self {
            Self::Opening | Self::Intro => "intro",
            Self::Ending | Self::Credits => "outro",
            Self::Recap => "recap",
            Self::Preview => "preview",
            Self::PostCredits => "post-credits",
        }
    }
}

const SONG_SUFFIX: &str = r"(?:\s*[-:|(\x22\u{2013}\u{2014}]\s*.*)?";

static OPENING_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)^\s*(?:op(?:ening)?)(?:\s*(?:credits|theme))?\s*\d*{SONG_SUFFIX}\s*$"
    ))
    .expect("valid opening regex")
});

static ENDING_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)^\s*(?:ed|ending)(?:\s*(?:credits|theme))?\s*\d*{SONG_SUFFIX}\s*$"
    ))
    .expect("valid ending regex")
});

static CREDITS_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*(?:end|closing)?\s*credits\s*$").expect("valid credits regex")
});

static RECAP_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*(?:recap|previously(?:\s+on.*)?)\s*$").expect("valid recap regex")
});

static INTRO_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*intro\s*$").expect("valid intro regex"));

static PREVIEW_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)^\s*(?:next\s+episode(?:\s+preview)?|preview(?:\s+of\s+(?:the\s+)?next\s+episode)?)\s*\d*{SONG_SUFFIX}\s*$"
    ))
    .expect("valid preview regex")
});

static POST_CREDITS_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:post|mid|after)[\s-]credits").expect("valid post-credits regex"));

/// Derives skip intervals from container chapters (MKV/Matroska/MP4),
/// matching `ChapterSkipIntervals.kt` plus preview/next-episode classification.
pub struct ChapterSkipIntervals;

impl ChapterSkipIntervals {
    pub fn from_chapters(chapters: &[MpvChapter], duration_ms: i64) -> Vec<SkipInterval> {
        if chapters.len() < 2 || duration_ms <= 0 {
            return Vec::new();
        }

        let mut classified: Vec<(&MpvChapter, i64, Option<ChapterType>)> = chapters
            .iter()
            .enumerate()
            .map(|(index, chapter)| {
                let raw_end = chapters
                    .get(index + 1)
                    .map_or(duration_ms, |next| next.start_ms);
                let end_ms = raw_end.min(duration_ms);
                let chapter_type = classify_title(&chapter.title);
                (chapter, end_ms, chapter_type)
            })
            .collect();

        let has_explicit_opening = classified
            .iter()
            .any(|(_, _, t)| *t == Some(ChapterType::Opening));

        for (_, _, chapter_type) in &mut classified {
            if *chapter_type == Some(ChapterType::Intro) {
                *chapter_type = if has_explicit_opening {
                    None
                } else {
                    Some(ChapterType::Opening)
                };
            }
        }

        let total_sec = duration_ms as f64 / 1_000.0;
        classified
            .into_iter()
            .filter_map(|(chapter, end_ms, chapter_type)| {
                let kind = chapter_type?;
                if chapter.start_ms < 0 || end_ms <= chapter.start_ms {
                    return None;
                }
                let start_sec = chapter.start_ms as f64 / 1_000.0;
                let end_sec = end_ms as f64 / 1_000.0;
                let duration = end_sec - start_sec;
                if duration < MIN_CHAPTER_SKIP_DURATION_SEC {
                    return None;
                }
                let max_duration = if kind == ChapterType::Credits {
                    MAX_CHAPTER_CREDITS_DURATION_SEC
                } else {
                    MAX_CHAPTER_SKIP_DURATION_SEC
                };
                if kind != ChapterType::PostCredits
                    && (duration > max_duration || duration >= total_sec)
                {
                    return None;
                }
                Some(SkipInterval::new(
                    start_sec,
                    end_sec,
                    kind.skip_interval_type(),
                    CHAPTER_SKIP_PROVIDER,
                ))
            })
            .collect()
    }
}

fn classify_title(title: &str) -> Option<ChapterType> {
    if title.trim().is_empty() {
        return None;
    }
    if POST_CREDITS_PATTERN.is_match(title) {
        return Some(ChapterType::PostCredits);
    }
    if OPENING_PATTERN.is_match(title) {
        return Some(ChapterType::Opening);
    }
    if ENDING_PATTERN.is_match(title) {
        return Some(ChapterType::Ending);
    }
    if CREDITS_PATTERN.is_match(title) {
        return Some(ChapterType::Credits);
    }
    if RECAP_PATTERN.is_match(title) {
        return Some(ChapterType::Recap);
    }
    if PREVIEW_PATTERN.is_match(title) {
        return Some(ChapterType::Preview);
    }
    if INTRO_PATTERN.is_match(title) {
        return Some(ChapterType::Intro);
    }
    None
}
