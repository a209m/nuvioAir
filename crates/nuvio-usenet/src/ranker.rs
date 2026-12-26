//! Linear-time native Rust `regex` stream ranker matching RE2J safety guarantees.
//!
//! Enforces max pattern length `256` chars, up to `80` custom rules, up to `24` quality tiers,
//! all `6` built-in presets, soft `minimum_remaining` filtering, and `top_per_bucket` diversity.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, LazyLock, Mutex};

use nuvio_core::AppError;
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

pub const MAX_PATTERN_LEN: usize = 256;
pub const MAX_RULES: usize = 80;
pub const MAX_TIERS: usize = 24;
pub const MAX_CONDITIONS_PER_RULE: usize = 8;
pub const MAX_NAME_LEN: usize = 80;
pub const MAX_VALUE_LEN: usize = 512;
pub const MAX_PREFERRED_LANGUAGES: usize = 24;
pub const MAX_TOP_PER_BUCKET: usize = 20;
pub const MAX_MIN_REMAINING: usize = 200;
pub const MAX_SCORE: i32 = 10_000;
pub const MIN_SCORE: i32 = -10_000;
pub const GIB: f64 = 1_073_741_824.0;
const MAX_TITLE_CHARS: usize = 2_048;
const ENGINE_CACHE_CAP: usize = 8;

pub const SUPPORTED_LANGUAGES: [&str; 18] = [
    "en", "ja", "de", "fr", "nl", "es", "it", "pt", "ko", "zh", "hi", "ru", "uk", "ar", "pl", "tr",
    "multi", "dual",
];

/// Validates a user-supplied regex pattern with Rust's linear-time NFA engine (no lookaround/backrefs).
pub fn is_valid_ranking_pattern(pattern: &str) -> bool {
    if pattern.is_empty() || pattern.chars().count() > MAX_PATTERN_LEN {
        return false;
    }
    compile_user_regex(pattern).is_ok()
}

fn compile_user_regex(pattern: &str) -> Result<Regex, AppError> {
    if pattern.is_empty() || pattern.chars().count() > MAX_PATTERN_LEN {
        return Err(AppError::InvalidArgument(
            "Regex patterns may contain 1 to 256 characters".to_owned(),
        ));
    }
    RegexBuilder::new(pattern)
        .case_insensitive(true)
        .size_limit(1 << 20)
        .build()
        .map_err(|_| {
            AppError::InvalidArgument(
                "Invalid regex. Use regular expressions without lookaround or backreferences"
                    .to_owned(),
            )
        })
}

fn ci_regex(pattern: &str) -> Regex {
    RegexBuilder::new(pattern)
        .case_insensitive(true)
        .build()
        .expect("valid static ranker regex")
}

fn token_regex(alternatives: &str) -> Regex {
    ci_regex(&format!(r"(?:^|[^a-z0-9])(?:{alternatives})(?:$|[^a-z0-9])"))
}

static RESOLUTION_RE: LazyLock<Regex> =
    LazyLock::new(|| ci_regex(r"(?:^|[^0-9])(2160|1440|1080|720|576|480|360)p?(?:$|[^0-9])"));
static UHD_RE: LazyLock<Regex> = LazyLock::new(|| token_regex("4k|uhd"));
static REMUX_RE: LazyLock<Regex> = LazyLock::new(|| token_regex("remux"));
static BLURAY_RE: LazyLock<Regex> =
    LazyLock::new(|| token_regex(r"blu[ ._-]?ray|b[dr]rip|bdremux|b[dr]mv"));
static WEB_DL_RE: LazyLock<Regex> = LazyLock::new(|| token_regex(r"web[ ._-]?dl|webdl"));
static WEB_RE: LazyLock<Regex> = LazyLock::new(|| token_regex("web"));
static WEB_RIP_RE: LazyLock<Regex> = LazyLock::new(|| token_regex(r"web[ ._-]?rip"));
static HDTV_RE: LazyLock<Regex> = LazyLock::new(|| token_regex("hdtv"));
static DVD_RE: LazyLock<Regex> = LazyLock::new(|| token_regex("dvd|dvdrip|dvdremux"));
static CAM_RE: LazyLock<Regex> =
    LazyLock::new(|| token_regex("cam|hdcam|telesync|telecine|hdts|ts|tc|scr|dvdscr"));
static HEVC_RE: LazyLock<Regex> = LazyLock::new(|| token_regex(r"hevc|[xh][ ._-]?265|h265"));
static AVC_RE: LazyLock<Regex> = LazyLock::new(|| token_regex(r"avc|[xh][ ._-]?264|h264"));
static AV1_RE: LazyLock<Regex> = LazyLock::new(|| token_regex("av1"));
static DV_RE: LazyLock<Regex> = LazyLock::new(|| token_regex(r"dv|dovi|dolby[ ._-]?vision"));
static HDR_RE: LazyLock<Regex> =
    LazyLock::new(|| token_regex(r"hdr|hdr10|hdr10plus|hdr10\+|hlg"));
static HDR_PLUS_RE: LazyLock<Regex> = LazyLock::new(|| token_regex(r"hdr10plus|hdr10\+"));
static SDR_RE: LazyLock<Regex> = LazyLock::new(|| token_regex("sdr"));
static ATMOS_RE: LazyLock<Regex> = LazyLock::new(|| token_regex("atmos"));
static TRUEHD_RE: LazyLock<Regex> = LazyLock::new(|| token_regex(r"true[ ._-]?hd"));
static DTS_HD_RE: LazyLock<Regex> = LazyLock::new(|| token_regex(r"dts[ ._-]?(?:hd|x)"));
static DDP_RE: LazyLock<Regex> = LazyLock::new(|| token_regex(r"ddp|e[ ._-]?ac3|dd\+"));
static AAC_RE: LazyLock<Regex> = LazyLock::new(|| token_regex("aac"));
static GROUP_RE: LazyLock<Regex> =
    LazyLock::new(|| ci_regex(r"-((?:D-Z0N3)|[a-z0-9][a-z0-9._]{1,31})$"));
static ANIME_GROUP_RE: LazyLock<Regex> = LazyLock::new(|| ci_regex(r"^\[([a-z][a-z0-9 _-]{1,30})\]"));
static EXTENSION_RE: LazyLock<Regex> = LazyLock::new(|| ci_regex(r"\.(?:mkv|mp4|m2ts|ts|nzb)$"));
static LANG_CODE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z]{2,8}$").expect("valid lang code regex"));

static LANGUAGE_PATTERNS: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    vec![
        ("en", token_regex("english|eng|en")),
        ("ja", token_regex("japanese|jpn|ja")),
        ("de", token_regex("german|ger|deu|de")),
        ("fr", token_regex("french|fre|fra|vff|vfq|truefrench|fr")),
        ("nl", token_regex("dutch|nld|nederlands|nl")),
        ("es", token_regex("spanish|spa|castellano|es")),
        ("it", token_regex("italian|ita|it")),
        ("pt", token_regex("portuguese|por|ptbr|pt")),
        ("ko", token_regex("korean|kor|ko")),
        ("zh", token_regex("chinese|chi|zho|mandarin|zh")),
        ("hi", token_regex("hindi|hin|hi")),
        ("ru", token_regex("russian|rus|ru")),
        ("uk", token_regex("ukrainian|ukr")),
        ("ar", token_regex("arabic|ara")),
        ("pl", token_regex("polish|pol")),
        ("tr", token_regex("turkish|tur")),
        ("multi", token_regex(r"multi|multi[ ._-]?audio")),
        ("dual", token_regex(r"dual|dual[ ._-]?audio")),
    ]
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StreamReleaseQuality {
    Remux,
    Bluray,
    #[serde(rename = "WEB_DL")]
    WebDl,
    Webrip,
    Hdtv,
    Dvd,
    Cam,
    Unknown,
}

impl StreamReleaseQuality {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Remux => "REMUX",
            Self::Bluray => "BLURAY",
            Self::WebDl => "WEB_DL",
            Self::Webrip => "WEBRIP",
            Self::Hdtv => "HDTV",
            Self::Dvd => "DVD",
            Self::Cam => "CAM",
            Self::Unknown => "UNKNOWN",
        }
    }

    const fn rank_value(self) -> Option<f64> {
        match self {
            Self::Remux => Some(7.0),
            Self::Bluray => Some(6.0),
            Self::WebDl => Some(5.0),
            Self::Webrip => Some(4.0),
            Self::Hdtv => Some(3.0),
            Self::Dvd => Some(2.0),
            Self::Cam => Some(1.0),
            Self::Unknown => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StreamRankingKey {
    Tier,
    Score,
    Language,
    Resolution,
    Quality,
    Size,
    Age,
    Indexer,
    SizePreference,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StreamRankingField {
    Title,
    Group,
    Quality,
    Resolution,
    Codec,
    Visual,
    Audio,
    Language,
    Indexer,
    SizeGb,
    AgeDays,
    MediaType,
}

impl StreamRankingField {
    const fn is_numeric(self) -> bool {
        matches!(self, Self::SizeGb | Self::AgeDays | Self::Resolution)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StreamRankingOperator {
    Is,
    IsNot,
    Contains,
    Matches,
    AtLeast,
    AtMost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StreamRankingAction {
    Boost,
    Exclude,
    Require,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StreamRankingPreset {
    #[default]
    Original,
    Balanced,
    BestQuality,
    SmallerFiles,
    HdSdr,
    Custom,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StreamRankingTier {
    pub name: String,
    #[serde(default)]
    pub resolutions: Vec<u32>,
    #[serde(default)]
    pub qualities: Vec<StreamReleaseQuality>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StreamRankingSort {
    pub key: StreamRankingKey,
    #[serde(default = "default_true")]
    pub descending: bool,
}

const fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StreamRankingCondition {
    pub field: StreamRankingField,
    pub operator: StreamRankingOperator,
    pub value: String,
}

impl StreamRankingCondition {
    pub fn validate(&self) -> Result<(), AppError> {
        if self.value.trim().is_empty() || self.value.chars().count() > MAX_VALUE_LEN {
            return Err(AppError::InvalidArgument(
                "Conditions need a value of at most 512 characters".to_owned(),
            ));
        }
        let numeric = self.field.is_numeric();
        let valid_op = if numeric {
            matches!(
                self.operator,
                StreamRankingOperator::Is
                    | StreamRankingOperator::IsNot
                    | StreamRankingOperator::AtLeast
                    | StreamRankingOperator::AtMost
            )
        } else {
            !matches!(
                self.operator,
                StreamRankingOperator::AtLeast | StreamRankingOperator::AtMost
            )
        };
        if !valid_op {
            return Err(AppError::InvalidArgument(
                "Operator is not supported for this field".to_owned(),
            ));
        }
        if numeric {
            let parsed = self.value.trim().parse::<f64>().ok();
            if !parsed.is_some_and(|v| v.is_finite() && v >= 0.0) {
                return Err(AppError::InvalidArgument(
                    "Enter a positive number or zero".to_owned(),
                ));
            }
        }
        if self.operator == StreamRankingOperator::Matches {
            compile_user_regex(&self.value)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamRankingRule {
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_boost")]
    pub action: StreamRankingAction,
    #[serde(default = "default_score")]
    pub score: i32,
    #[serde(default)]
    pub match_any: bool,
    #[serde(default)]
    pub conditions: Vec<StreamRankingCondition>,
    #[serde(default)]
    pub minimum_remaining: usize,
}

const fn default_boost() -> StreamRankingAction {
    StreamRankingAction::Boost
}

const fn default_score() -> i32 {
    100
}

impl StreamRankingRule {
    pub fn validate(&self) -> Result<(), AppError> {
        if self.name.trim().is_empty() || self.name.chars().count() > MAX_NAME_LEN {
            return Err(AppError::InvalidArgument(
                "Each rule needs a name of at most 80 characters".to_owned(),
            ));
        }
        if !(MIN_SCORE..=MAX_SCORE).contains(&self.score) {
            return Err(AppError::InvalidArgument(
                "Rule scores must be between -10000 and 10000".to_owned(),
            ));
        }
        if !(1..=MAX_CONDITIONS_PER_RULE).contains(&self.conditions.len()) {
            return Err(AppError::InvalidArgument(
                "Each rule needs 1 to 8 conditions".to_owned(),
            ));
        }
        if self.minimum_remaining > MAX_MIN_REMAINING {
            return Err(AppError::InvalidArgument(
                "Minimum remaining results must be between 0 and 200".to_owned(),
            ));
        }
        for cond in &self.conditions {
            cond.validate()?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamRankingProfile {
    #[serde(default = "default_version")]
    pub version: u32,
    pub name: String,
    #[serde(default)]
    pub tiers: Vec<StreamRankingTier>,
    #[serde(default = "default_sort")]
    pub sort: Vec<StreamRankingSort>,
    #[serde(default)]
    pub preferred_languages: Vec<String>,
    #[serde(default)]
    pub preferred_movie_size_gb: f64,
    #[serde(default)]
    pub preferred_episode_size_gb: f64,
    #[serde(default = "default_top_per_bucket")]
    pub top_per_bucket: usize,
    #[serde(default)]
    pub rules: Vec<StreamRankingRule>,
}

const fn default_version() -> u32 {
    1
}

const fn default_top_per_bucket() -> usize {
    3
}

fn default_sort() -> Vec<StreamRankingSort> {
    vec![
        StreamRankingSort {
            key: StreamRankingKey::SizePreference,
            descending: true,
        },
        StreamRankingSort {
            key: StreamRankingKey::Tier,
            descending: true,
        },
        StreamRankingSort {
            key: StreamRankingKey::Score,
            descending: true,
        },
        StreamRankingSort {
            key: StreamRankingKey::Language,
            descending: true,
        },
        StreamRankingSort {
            key: StreamRankingKey::Size,
            descending: false,
        },
    ]
}

impl StreamRankingProfile {
    pub fn validate(&self) -> Result<(), AppError> {
        if self.version != 1 {
            return Err(AppError::InvalidArgument(
                "Unsupported profile version".to_owned(),
            ));
        }
        if self.name.trim().is_empty() || self.name.chars().count() > MAX_NAME_LEN {
            return Err(AppError::InvalidArgument(
                "Profile name must contain 1 to 80 characters".to_owned(),
            ));
        }
        if self.tiers.len() > MAX_TIERS {
            return Err(AppError::InvalidArgument(
                "Use at most 24 quality tiers".to_owned(),
            ));
        }
        for tier in &self.tiers {
            if tier.name.trim().is_empty() || tier.name.chars().count() > MAX_NAME_LEN {
                return Err(AppError::InvalidArgument(
                    "Each tier needs a short name".to_owned(),
                ));
            }
            if tier.resolutions.len() > 10
                || tier
                    .resolutions
                    .iter()
                    .any(|r| !matches!(r, 0 | 360 | 480 | 576 | 720 | 1080 | 1440 | 2160))
            {
                return Err(AppError::InvalidArgument(
                    "Invalid tier resolution".to_owned(),
                ));
            }
            let unique_q: BTreeSet<_> = tier.qualities.iter().copied().collect();
            if unique_q.len() != tier.qualities.len() {
                return Err(AppError::InvalidArgument(
                    "A quality appears twice in a tier".to_owned(),
                ));
            }
        }
        let mut seen_sort = std::collections::HashSet::new();
        if self.sort.is_empty()
            || self.sort.len() > 9
            || self.sort.iter().any(|s| !seen_sort.insert(s.key))
        {
            return Err(AppError::InvalidArgument(
                "Choose distinct sorting priorities".to_owned(),
            ));
        }
        if self.preferred_languages.len() > MAX_PREFERRED_LANGUAGES
            || self
                .preferred_languages
                .iter()
                .any(|l| !LANG_CODE_RE.is_match(l))
        {
            return Err(AppError::InvalidArgument(
                "Languages must use lowercase codes such as en, ja or multi".to_owned(),
            ));
        }
        if !self.preferred_movie_size_gb.is_finite()
            || !(0.0..=1000.0).contains(&self.preferred_movie_size_gb)
            || !self.preferred_episode_size_gb.is_finite()
            || !(0.0..=1000.0).contains(&self.preferred_episode_size_gb)
        {
            return Err(AppError::InvalidArgument(
                "Preferred sizes must be between 0 and 1000 GB".to_owned(),
            ));
        }
        if self.top_per_bucket > MAX_TOP_PER_BUCKET {
            return Err(AppError::InvalidArgument(
                "Results per category must be between 0 and 20".to_owned(),
            ));
        }
        if self.rules.len() > MAX_RULES {
            return Err(AppError::InvalidArgument(
                "Use at most 80 rules".to_owned(),
            ));
        }
        for (i, rule) in self.rules.iter().enumerate() {
            if let Err(err) = rule.validate() {
                let short_name: String = rule.name.chars().take(80).collect();
                return Err(AppError::InvalidArgument(format!(
                    "Rule {} ({short_name}): {err}",
                    i + 1
                )));
            }
        }
        Ok(())
    }

    pub fn tier_of(&self, facts: &StreamRankingFacts) -> Option<usize> {
        self.tiers.iter().position(|t| {
            (t.resolutions.is_empty() || t.resolutions.contains(&facts.resolution))
                && (t.qualities.is_empty() || t.qualities.contains(&facts.quality))
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StreamRankingSettings {
    pub preset: StreamRankingPreset,
    pub custom: Option<StreamRankingProfile>,
    pub preferred_language: String,
}

impl StreamRankingSettings {
    pub fn validate(&self) -> Result<(), AppError> {
        if let Some(custom) = &self.custom {
            custom.validate()?;
        }
        if !self.preferred_language.is_empty()
            && !SUPPORTED_LANGUAGES.contains(&self.preferred_language.as_str())
        {
            return Err(AppError::InvalidArgument(
                "Choose a supported language".to_owned(),
            ));
        }
        if self.preset == StreamRankingPreset::Custom && self.custom.is_none() {
            return Err(AppError::InvalidArgument(
                "Save a custom profile before selecting it".to_owned(),
            ));
        }
        Ok(())
    }

    pub fn profile(&self) -> Option<StreamRankingProfile> {
        match self.preset {
            StreamRankingPreset::Original => None,
            StreamRankingPreset::Custom => self.custom.clone(),
            preset => {
                let mut profile = StreamRankingPresets::profile(preset);
                if !self.preferred_language.is_empty() {
                    profile.preferred_languages = vec![self.preferred_language.clone()];
                    let mut sort = vec![StreamRankingSort {
                        key: StreamRankingKey::Language,
                        descending: true,
                    }];
                    sort.extend(
                        profile
                            .sort
                            .into_iter()
                            .filter(|s| s.key != StreamRankingKey::Language),
                    );
                    profile.sort = sort;
                }
                Some(profile)
            }
        }
    }
}

/// All 6 built-in ranking presets matching NuvioDesktop `StreamRankingPresets`.
pub struct StreamRankingPresets;

impl StreamRankingPresets {
    pub fn profile(preset: StreamRankingPreset) -> StreamRankingProfile {
        match preset {
            StreamRankingPreset::BestQuality => best_quality_profile(),
            StreamRankingPreset::SmallerFiles => smaller_files_profile(),
            StreamRankingPreset::HdSdr => hd_sdr_profile(),
            StreamRankingPreset::Original
            | StreamRankingPreset::Balanced
            | StreamRankingPreset::Custom => balanced_profile(),
        }
    }
}

fn eq_cond(field: StreamRankingField, value: &str) -> StreamRankingCondition {
    StreamRankingCondition {
        field,
        operator: StreamRankingOperator::Is,
        value: value.to_owned(),
    }
}

fn regex_cond(pattern: &str) -> StreamRankingCondition {
    StreamRankingCondition {
        field: StreamRankingField::Title,
        operator: StreamRankingOperator::Matches,
        value: pattern.to_owned(),
    }
}

fn group_rule(name: &str, qualities: &str, groups: &str, score: i32) -> StreamRankingRule {
    StreamRankingRule {
        name: name.to_owned(),
        enabled: true,
        action: StreamRankingAction::Boost,
        score,
        match_any: false,
        conditions: vec![
            eq_cond(StreamRankingField::Quality, qualities),
            eq_cond(StreamRankingField::Group, groups),
        ],
        minimum_remaining: 0,
    }
}

fn tier(name: &str, resolution: u32, qualities: &[StreamReleaseQuality]) -> StreamRankingTier {
    StreamRankingTier {
        name: name.to_owned(),
        resolutions: vec![resolution],
        qualities: qualities.to_vec(),
    }
}

fn base_rules() -> Vec<StreamRankingRule> {
    let compressed_groups = "aXXo,MeGusta,mSD,mHD,nHD,nSD,YIFY,YTS";
    let upscale_pattern = r"(?:^|[ ._-])(?:upscaled?|ai[ ._-]?enhanced|ai[ ._-]?upscale)(?:$|[ ._-])";
    vec![
        group_rule(
            "Remux • leading groups",
            "REMUX",
            "3L,ATELiER,BiZKiT,BLURANiUM,BMF,CiNEPHiLES,FraMeSToR,PiRAMiDHEAD,PmP,WiLDCAT,ZQ",
            300,
        ),
        group_rule(
            "Remux • established groups",
            "REMUX",
            "NCmt,playBD,SiCFoI,SURFINBIRD,TEPES",
            200,
        ),
        group_rule(
            "Remux • other recommended groups",
            "REMUX",
            "12GaugeShotgun,decibeL,EPSiLON,HiFi,iFT,KRaLiMaRKo,NTb,PTP,SumVision,TOA,TRiToN",
            100,
        ),
        group_rule(
            "WEB • leading groups",
            "WEB_DL,WEBRIP",
            "ABBIE,AJP69,APEX,PAXA,PEXA,XEPA,BLUTONiUM,BYNDR,CMRG,CRFW,CRUD,FLUX,GNOME,HONE,KiNGS,Kitsune,MADSKY,NOSiViD,NTb,NTG,RAWR,SiC,TEPES,TheFarm,ZoroSenpai",
            300,
        ),
        group_rule(
            "WEB • established groups",
            "WEB_DL,WEBRIP",
            "dB,Flights,MiU,monkee,MZABI,PHOENiX,playWEB,SbR,SMURF,TOMMY,XEBEC,4KBEC,CEBEX",
            200,
        ),
        group_rule(
            "WEB • other recommended groups",
            "WEB_DL,WEBRIP",
            "BLOOM,Dooky,GNOMiSSiON,NINJACENTRAL,NPMS,ROCCaT,SiGMA,SLiGNOME,SwAgLaNdEr",
            100,
        ),
        group_rule(
            "Blu-ray • leading groups",
            "BLURAY",
            "ATELiER,BBQ,BMF,c0kE,Chotab,CRiSC,CtrlHD,D-Z0N3,Dariush,decibeL,DON,EbP,EDPH,Geek,LolHD,NCmt,PTer,TayTO,TDD,TnP,VietHD,ZQ,ZoroSenpai,MainFrame,W4NK3R",
            250,
        ),
        StreamRankingRule {
            name: "Avoid heavily compressed groups when alternatives exist".to_owned(),
            enabled: true,
            action: StreamRankingAction::Exclude,
            score: 0,
            match_any: false,
            conditions: vec![eq_cond(StreamRankingField::Group, compressed_groups)],
            minimum_remaining: 5,
        },
        StreamRankingRule {
            name: "Avoid labelled upscales when alternatives exist".to_owned(),
            enabled: true,
            action: StreamRankingAction::Exclude,
            score: 0,
            match_any: false,
            conditions: vec![regex_cond(upscale_pattern)],
            minimum_remaining: 5,
        },
        StreamRankingRule {
            name: "Heavily compressed release group".to_owned(),
            enabled: true,
            action: StreamRankingAction::Boost,
            score: -1000,
            match_any: false,
            conditions: vec![eq_cond(StreamRankingField::Group, compressed_groups)],
            minimum_remaining: 0,
        },
        StreamRankingRule {
            name: "Repack / proper".to_owned(),
            enabled: true,
            action: StreamRankingAction::Boost,
            score: 15,
            match_any: false,
            conditions: vec![regex_cond(
                r"(?:^|[ ._-])(?:repack[0-9]*|proper[0-9]*)(?:$|[ ._-])",
            )],
            minimum_remaining: 0,
        },
        StreamRankingRule {
            name: "Hybrid HDR / Dolby Vision".to_owned(),
            enabled: true,
            action: StreamRankingAction::Boost,
            score: 10,
            match_any: false,
            conditions: vec![eq_cond(StreamRankingField::Visual, "HDR_DV")],
            minimum_remaining: 0,
        },
        StreamRankingRule {
            name: "Lossless / immersive audio".to_owned(),
            enabled: true,
            action: StreamRankingAction::Boost,
            score: 10,
            match_any: false,
            conditions: vec![eq_cond(
                StreamRankingField::Audio,
                "ATMOS,TRUEHD,DTS_HD",
            )],
            minimum_remaining: 0,
        },
        StreamRankingRule {
            name: "Upscale / AI label".to_owned(),
            enabled: true,
            action: StreamRankingAction::Boost,
            score: -500,
            match_any: false,
            conditions: vec![regex_cond(upscale_pattern)],
            minimum_remaining: 0,
        },
    ]
}

fn quality_tiers() -> Vec<StreamRankingTier> {
    use StreamReleaseQuality::*;
    vec![
        tier("4K remux", 2160, &[Remux]),
        tier("4K Blu-ray encode", 2160, &[Bluray]),
        tier("1080p remux", 1080, &[Remux]),
        tier("4K WEB-DL", 2160, &[WebDl]),
        tier("4K WEBRip", 2160, &[Webrip]),
        tier("1080p Blu-ray encode", 1080, &[Bluray]),
        tier("1080p WEB-DL", 1080, &[WebDl]),
        tier("1080p WEBRip", 1080, &[Webrip]),
        tier("720p and HD", 720, &[Remux, Bluray, WebDl, Webrip, Hdtv]),
        StreamRankingTier {
            name: "Other known HD".to_owned(),
            resolutions: vec![2160, 1440, 1080],
            qualities: vec![Remux, Bluray, WebDl, Webrip, Hdtv],
        },
    ]
}

fn balanced_profile() -> StreamRankingProfile {
    StreamRankingProfile {
        version: 1,
        name: "Balanced".to_owned(),
        tiers: quality_tiers(),
        sort: default_sort(),
        preferred_languages: Vec::new(),
        preferred_movie_size_gb: 30.0,
        preferred_episode_size_gb: 5.0,
        top_per_bucket: 3,
        rules: base_rules(),
    }
}

fn best_quality_profile() -> StreamRankingProfile {
    let mut p = balanced_profile();
    p.name = "Best Quality".to_owned();
    p.preferred_movie_size_gb = 0.0;
    p.preferred_episode_size_gb = 0.0;
    p.top_per_bucket = 4;
    p.sort = vec![
        StreamRankingSort {
            key: StreamRankingKey::Tier,
            descending: true,
        },
        StreamRankingSort {
            key: StreamRankingKey::Score,
            descending: true,
        },
        StreamRankingSort {
            key: StreamRankingKey::Language,
            descending: true,
        },
        StreamRankingSort {
            key: StreamRankingKey::Size,
            descending: true,
        },
    ];
    p
}

fn smaller_files_profile() -> StreamRankingProfile {
    use StreamReleaseQuality::*;
    let mut rules = base_rules();
    rules.push(StreamRankingRule {
        name: "Efficient video codec".to_owned(),
        enabled: true,
        action: StreamRankingAction::Boost,
        score: 30,
        match_any: false,
        conditions: vec![eq_cond(StreamRankingField::Codec, "HEVC,AV1")],
        minimum_remaining: 0,
    });
    StreamRankingProfile {
        version: 1,
        name: "Smaller Files".to_owned(),
        tiers: vec![
            tier("1080p WEB-DL", 1080, &[WebDl]),
            tier("1080p WEBRip", 1080, &[Webrip]),
            tier("1080p Blu-ray encode", 1080, &[Bluray]),
            tier("4K WEB-DL", 2160, &[WebDl]),
            tier("4K WEBRip", 2160, &[Webrip]),
            tier("720p and HD", 720, &[Remux, Bluray, WebDl, Webrip, Hdtv]),
            tier("1080p remux", 1080, &[Remux]),
            tier("4K Blu-ray encode", 2160, &[Bluray]),
            tier("4K remux", 2160, &[Remux]),
        ],
        sort: default_sort(),
        preferred_languages: Vec::new(),
        preferred_movie_size_gb: 12.0,
        preferred_episode_size_gb: 2.0,
        top_per_bucket: 2,
        rules,
    }
}

fn hd_sdr_profile() -> StreamRankingProfile {
    use StreamReleaseQuality::*;
    let base = smaller_files_profile();
    let mut tiers = vec![
        tier("1080p WEB-DL", 1080, &[WebDl]),
        tier("1080p Blu-ray encode", 1080, &[Bluray]),
        tier("1080p WEBRip", 1080, &[Webrip]),
        tier("720p and HD", 720, &[WebDl, Bluray, Webrip, Hdtv]),
    ];
    tiers.extend(quality_tiers());
    let mut sort = vec![StreamRankingSort {
        key: StreamRankingKey::Score,
        descending: true,
    }];
    sort.extend(
        base.sort
            .into_iter()
            .filter(|s| s.key != StreamRankingKey::Score),
    );
    let mut rules = base.rules;
    rules.push(StreamRankingRule {
        name: "Prefer HD without HDR or Dolby Vision labels".to_owned(),
        enabled: true,
        action: StreamRankingAction::Boost,
        score: 3000,
        match_any: false,
        conditions: vec![
            StreamRankingCondition {
                field: StreamRankingField::Resolution,
                operator: StreamRankingOperator::AtLeast,
                value: "720".to_owned(),
            },
            StreamRankingCondition {
                field: StreamRankingField::Resolution,
                operator: StreamRankingOperator::AtMost,
                value: "1080".to_owned(),
            },
            eq_cond(StreamRankingField::Visual, "NO_HDR_LABEL"),
        ],
        minimum_remaining: 0,
    });
    rules.push(StreamRankingRule {
        name: "Prefer AVC video".to_owned(),
        enabled: true,
        action: StreamRankingAction::Boost,
        score: 30,
        match_any: false,
        conditions: vec![eq_cond(StreamRankingField::Codec, "AVC")],
        minimum_remaining: 0,
    });
    rules.push(StreamRankingRule {
        name: "Prefer AAC or Dolby Digital Plus audio".to_owned(),
        enabled: true,
        action: StreamRankingAction::Boost,
        score: 20,
        match_any: false,
        conditions: vec![eq_cond(StreamRankingField::Audio, "AAC,DDP")],
        minimum_remaining: 0,
    });
    StreamRankingProfile {
        version: 1,
        name: "1080p / SDR".to_owned(),
        tiers,
        sort,
        preferred_languages: Vec::new(),
        preferred_movie_size_gb: 12.0,
        preferred_episode_size_gb: 2.0,
        top_per_bucket: 2,
        rules,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamRankingFacts {
    pub title: String,
    pub resolution: u32,
    pub quality: StreamReleaseQuality,
    pub codec: String,
    pub visual: BTreeSet<String>,
    pub audio: BTreeSet<String>,
    pub languages: BTreeSet<String>,
    pub group: String,
    pub size_bytes: Option<i64>,
    pub published_at: Option<i64>,
    pub indexer: String,
    pub media_type: String,
}

impl StreamRankingFacts {
    pub fn parse(title: &str) -> Self {
        let bounded: String = title.chars().take(MAX_TITLE_CHARS).collect();
        let text = EXTENSION_RE.replace(&bounded, "");
        let resolution = RESOLUTION_RE
            .captures(&text)
            .and_then(|c| c.get(1))
            .and_then(|m| m.as_str().parse::<u32>().ok())
            .unwrap_or_else(|| if UHD_RE.is_match(&text) { 2160 } else { 0 });
        let quality = if CAM_RE.is_match(&text) {
            StreamReleaseQuality::Cam
        } else if REMUX_RE.is_match(&text) {
            StreamReleaseQuality::Remux
        } else if BLURAY_RE.is_match(&text) {
            StreamReleaseQuality::Bluray
        } else if WEB_RIP_RE.is_match(&text) {
            StreamReleaseQuality::Webrip
        } else if WEB_DL_RE.is_match(&text) {
            StreamReleaseQuality::WebDl
        } else if HDTV_RE.is_match(&text) {
            StreamReleaseQuality::Hdtv
        } else if DVD_RE.is_match(&text) {
            StreamReleaseQuality::Dvd
        } else if WEB_RE.is_match(&text) {
            StreamReleaseQuality::WebDl
        } else {
            StreamReleaseQuality::Unknown
        };
        let has_dv = DV_RE.is_match(&text);
        let has_hdr = HDR_RE.is_match(&text);
        let mut visual = BTreeSet::new();
        if has_dv {
            visual.insert(if has_hdr { "HDR_DV" } else { "DV_ONLY" }.to_owned());
            visual.insert("DV".to_owned());
        }
        if has_hdr {
            visual.insert("HDR".to_owned());
        }
        if HDR_PLUS_RE.is_match(&text) {
            visual.insert("HDR10_PLUS".to_owned());
        }
        if SDR_RE.is_match(&text) {
            visual.insert("SDR".to_owned());
        }
        if !has_dv && !has_hdr {
            visual.insert("NO_HDR_LABEL".to_owned());
        }
        let mut audio = BTreeSet::new();
        if ATMOS_RE.is_match(&text) {
            audio.insert("ATMOS".to_owned());
        }
        if TRUEHD_RE.is_match(&text) {
            audio.insert("TRUEHD".to_owned());
        }
        if DTS_HD_RE.is_match(&text) {
            audio.insert("DTS_HD".to_owned());
        }
        if DDP_RE.is_match(&text) {
            audio.insert("DDP".to_owned());
        }
        if AAC_RE.is_match(&text) {
            audio.insert("AAC".to_owned());
        }
        let codec = if HEVC_RE.is_match(&text) {
            "HEVC"
        } else if AV1_RE.is_match(&text) {
            "AV1"
        } else if AVC_RE.is_match(&text) {
            "AVC"
        } else {
            "UNKNOWN"
        }
        .to_owned();
        let group = GROUP_RE
            .captures(&text)
            .or_else(|| ANIME_GROUP_RE.captures(&text))
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_owned())
            .unwrap_or_default();
        Self {
            title: bounded.clone(),
            resolution,
            quality,
            codec,
            visual,
            audio,
            languages: Self::languages_of(&bounded),
            group,
            size_bytes: None,
            published_at: None,
            indexer: String::new(),
            media_type: "movie".to_owned(),
        }
    }

    pub fn languages_of(text: &str) -> BTreeSet<String> {
        LANGUAGE_PATTERNS
            .iter()
            .filter(|(_, re)| re.is_match(text))
            .map(|(code, _)| (*code).to_owned())
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct StreamRankingCandidate<T> {
    pub value: T,
    pub facts: StreamRankingFacts,
    pub key: String,
    pub reliability: i32,
    pub indexer_order: usize,
}

#[derive(Debug, Clone)]
pub struct StreamRankingResult<T> {
    pub candidate: StreamRankingCandidate<T>,
    pub score: i32,
    pub tier: Option<String>,
    pub matches: Vec<String>,
    pub overflow: bool,
}

struct CompiledCondition {
    field: StreamRankingField,
    operator: StreamRankingOperator,
    raw_value: String,
    lower_value: String,
    values: Vec<String>,
    numeric_target: Option<f64>,
    regex: Option<Regex>,
}

impl CompiledCondition {
    fn compile(cond: &StreamRankingCondition) -> Result<Self, AppError> {
        cond.validate()?;
        let regex = if cond.operator == StreamRankingOperator::Matches {
            Some(compile_user_regex(&cond.value)?)
        } else {
            None
        };
        let numeric_target = cond.field.is_numeric().then(|| {
            cond.value
                .trim()
                .parse::<f64>()
                .expect("validated finite numeric condition")
        });
        let values: Vec<String> = cond
            .value
            .split(',')
            .map(|s| s.trim().to_ascii_lowercase())
            .collect();
        Ok(Self {
            field: cond.field,
            operator: cond.operator,
            raw_value: cond.value.clone(),
            lower_value: cond.value.to_ascii_lowercase(),
            values,
            numeric_target,
            regex,
        })
    }

    fn matches(&self, facts: &StreamRankingFacts, now_ms: i64) -> bool {
        if self.field.is_numeric() {
            let actual = match self.field {
                StreamRankingField::Resolution => Some(facts.resolution as f64),
                StreamRankingField::SizeGb => facts.size_bytes.map(|b| b as f64 / GIB),
                StreamRankingField::AgeDays => facts
                    .published_at
                    .map(|p| now_ms.saturating_sub(p).max(0) as f64 / 86_400_000.0),
                _ => None,
            };
            let (Some(a), Some(target)) = (actual, self.numeric_target) else {
                return false;
            };
            return match self.operator {
                StreamRankingOperator::Is => a == target,
                StreamRankingOperator::IsNot => a != target,
                StreamRankingOperator::AtLeast => a >= target,
                StreamRankingOperator::AtMost => a <= target,
                _ => false,
            };
        }

        let mut actual_buf: Vec<&str> = Vec::new();
        match self.field {
            StreamRankingField::Title => actual_buf.push(facts.title.as_str()),
            StreamRankingField::Group if !facts.group.is_empty() => {
                actual_buf.push(facts.group.as_str());
            }
            StreamRankingField::Quality => actual_buf.push(facts.quality.as_str()),
            StreamRankingField::Codec => actual_buf.push(facts.codec.as_str()),
            StreamRankingField::Visual => actual_buf.extend(facts.visual.iter().map(String::as_str)),
            StreamRankingField::Audio => actual_buf.extend(facts.audio.iter().map(String::as_str)),
            StreamRankingField::Language => {
                actual_buf.extend(facts.languages.iter().map(String::as_str));
            }
            StreamRankingField::Indexer if !facts.indexer.is_empty() => {
                actual_buf.push(facts.indexer.as_str());
            }
            StreamRankingField::MediaType => actual_buf.push(facts.media_type.as_str()),
            _ => {}
        }
        if actual_buf.is_empty() {
            return false;
        }
        match self.operator {
            StreamRankingOperator::Is => actual_buf
                .iter()
                .any(|v| self.values.contains(&v.to_ascii_lowercase())),
            StreamRankingOperator::IsNot => actual_buf
                .iter()
                .all(|v| !self.values.contains(&v.to_ascii_lowercase())),
            StreamRankingOperator::Contains => actual_buf
                .iter()
                .any(|v| v.to_ascii_lowercase().contains(&self.lower_value)),
            StreamRankingOperator::Matches => {
                let Some(re) = &self.regex else {
                    let _ = &self.raw_value;
                    return false;
                };
                actual_buf.iter().any(|v| re.is_match(v))
            }
            _ => false,
        }
    }
}

struct CompiledRule {
    name: String,
    action: StreamRankingAction,
    score: i32,
    match_any: bool,
    minimum_remaining: usize,
    conditions: Vec<CompiledCondition>,
}

impl CompiledRule {
    fn compile(rule: &StreamRankingRule) -> Result<Self, AppError> {
        let mut conditions = Vec::with_capacity(rule.conditions.len());
        for cond in &rule.conditions {
            conditions.push(CompiledCondition::compile(cond)?);
        }
        Ok(Self {
            name: rule.name.clone(),
            action: rule.action,
            score: rule.score,
            match_any: rule.match_any,
            minimum_remaining: rule.minimum_remaining,
            conditions,
        })
    }

    fn matches(&self, facts: &StreamRankingFacts, now_ms: i64) -> bool {
        if self.match_any {
            self.conditions.iter().any(|c| c.matches(facts, now_ms))
        } else {
            self.conditions.iter().all(|c| c.matches(facts, now_ms))
        }
    }
}

pub struct StreamRankingEngine {
    pub profile: StreamRankingProfile,
    scoring: Vec<CompiledRule>,
    filtering: Vec<CompiledRule>,
}

impl StreamRankingEngine {
    pub fn compile(profile: StreamRankingProfile) -> Result<Self, AppError> {
        profile.validate()?;
        let mut scoring = Vec::new();
        let mut filtering = Vec::new();
        for rule in profile.rules.iter().filter(|r| r.enabled) {
            let compiled = CompiledRule::compile(rule)?;
            if compiled.action == StreamRankingAction::Boost {
                scoring.push(compiled);
            } else {
                filtering.push(compiled);
            }
        }
        Ok(Self {
            profile,
            scoring,
            filtering,
        })
    }

    pub fn size_as_shown(bytes: i64) -> i64 {
        ((bytes as f64) / (GIB / 100.0)).round() as i64
    }

    pub fn rank<T>(
        &self,
        candidates: Vec<StreamRankingCandidate<T>>,
        now_ms: i64,
    ) -> Vec<StreamRankingResult<T>> {
        let mut accepted = candidates;
        for rule in &self.filtering {
            let keep_matching = rule.action == StreamRankingAction::Require;
            let keep: Vec<bool> = accepted
                .iter()
                .map(|c| rule.matches(&c.facts, now_ms) == keep_matching)
                .collect();
            let remaining_good = accepted
                .iter()
                .zip(&keep)
                .filter(|(c, k)| **k && c.reliability < 2)
                .count();
            if rule.minimum_remaining == 0 || remaining_good >= rule.minimum_remaining {
                let mut keep_iter = keep.into_iter();
                accepted.retain(|_| keep_iter.next().unwrap_or(false));
            }
        }

        struct Scored<T> {
            result: StreamRankingResult<T>,
            keys: [Option<f64>; 9],
        }

        let mut ranked: Vec<Scored<T>> = accepted
            .into_iter()
            .map(|candidate| {
                let mut score = 0i32;
                let mut matches = Vec::new();
                for rule in &self.scoring {
                    if rule.matches(&candidate.facts, now_ms) {
                        score = score.saturating_add(rule.score);
                        matches.push(rule.name.clone());
                    }
                }
                let tier_idx = self.profile.tier_of(&candidate.facts);
                let tier_score = tier_idx
                    .map(|idx| (self.profile.tiers.len() - idx) as f64)
                    .unwrap_or(0.0);
                let tier_name = tier_idx.map(|idx| self.profile.tiers[idx].name.clone());
                let lang_score = self
                    .profile
                    .preferred_languages
                    .iter()
                    .position(|l| candidate.facts.languages.contains(l))
                    .map(|idx| (self.profile.preferred_languages.len() - idx) as f64)
                    .unwrap_or(0.0);
                let preferred_size = if candidate.facts.media_type == "series" {
                    self.profile.preferred_episode_size_gb
                } else {
                    self.profile.preferred_movie_size_gb
                };
                let size_pref = match (preferred_size > 0.0, candidate.facts.size_bytes) {
                    (true, Some(b)) if (b as f64) > preferred_size * GIB => 0.0,
                    _ => 1.0,
                };
                let keys = [
                    Some(tier_score),
                    Some(score as f64),
                    Some(lang_score),
                    candidate
                        .facts
                        .resolution
                        .gt(&0)
                        .then_some(candidate.facts.resolution as f64),
                    candidate.facts.quality.rank_value(),
                    candidate
                        .facts
                        .size_bytes
                        .map(|b| Self::size_as_shown(b) as f64),
                    candidate.facts.published_at.map(|p| p as f64),
                    Some(-(candidate.indexer_order as f64)),
                    Some(size_pref),
                ];
                Scored {
                    result: StreamRankingResult {
                        candidate,
                        score,
                        tier: tier_name,
                        matches,
                        overflow: false,
                    },
                    keys,
                }
            })
            .collect();

        ranked.sort_by(|left, right| {
            let mut cmp = left
                .result
                .candidate
                .reliability
                .cmp(&right.result.candidate.reliability);
            for sort in &self.profile.sort {
                if cmp != std::cmp::Ordering::Equal {
                    break;
                }
                let idx = sort_key_index(sort.key);
                cmp = match (left.keys[idx], right.keys[idx]) {
                    (None, None) => std::cmp::Ordering::Equal,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (Some(a), Some(b)) => {
                        let ord = a.total_cmp(&b);
                        if sort.descending {
                            ord.reverse()
                        } else {
                            ord
                        }
                    }
                };
            }
            if cmp == std::cmp::Ordering::Equal {
                cmp = left
                    .result
                    .candidate
                    .facts
                    .title
                    .to_ascii_lowercase()
                    .cmp(&right.result.candidate.facts.title.to_ascii_lowercase());
            }
            if cmp == std::cmp::Ordering::Equal {
                cmp = left
                    .result
                    .candidate
                    .key
                    .cmp(&right.result.candidate.key);
            }
            cmp
        });

        let sorted: Vec<StreamRankingResult<T>> = ranked.into_iter().map(|s| s.result).collect();
        if self.profile.top_per_bucket == 0 {
            return sorted;
        }
        let mut counts: HashMap<(i32, u32, StreamReleaseQuality), usize> = HashMap::new();
        let mut leaders = Vec::new();
        let mut overflow = Vec::new();
        for mut item in sorted {
            let bucket = (
                item.candidate.reliability,
                item.candidate.facts.resolution,
                item.candidate.facts.quality,
            );
            let count = counts.entry(bucket).or_insert(0);
            if *count < self.profile.top_per_bucket {
                leaders.push(item);
            } else {
                item.overflow = true;
                overflow.push(item);
            }
            *count += 1;
        }
        leaders.extend(overflow);
        leaders.sort_by_key(|r| r.candidate.reliability);
        leaders
    }
}

const fn sort_key_index(key: StreamRankingKey) -> usize {
    match key {
        StreamRankingKey::Tier => 0,
        StreamRankingKey::Score => 1,
        StreamRankingKey::Language => 2,
        StreamRankingKey::Resolution => 3,
        StreamRankingKey::Quality => 4,
        StreamRankingKey::Size => 5,
        StreamRankingKey::Age => 6,
        StreamRankingKey::Indexer => 7,
        StreamRankingKey::SizePreference => 8,
    }
}

/// Process-local bounded LRU cache (`8`) of compiled `StreamRankingEngine`s.
#[derive(Default)]
pub struct StreamRankingEngineCache {
    entries: Mutex<VecDeque<(String, Arc<StreamRankingEngine>)>>,
}

impl StreamRankingEngineCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get_or_compile(
        &self,
        profile: &StreamRankingProfile,
    ) -> Result<Arc<StreamRankingEngine>, AppError> {
        let key = serde_json::to_string(profile)?;
        if let Ok(mut guard) = self.entries.lock()
            && let Some(pos) = guard.iter().position(|(k, _)| k == &key)
        {
            let entry = guard.remove(pos).expect("index verified");
            let engine = Arc::clone(&entry.1);
            guard.push_back(entry);
            return Ok(engine);
        }
        let compiled = Arc::new(StreamRankingEngine::compile(profile.clone())?);
        if let Ok(mut guard) = self.entries.lock() {
            guard.retain(|(k, _)| k != &key);
            guard.push_back((key, Arc::clone(&compiled)));
            while guard.len() > ENGINE_CACHE_CAP {
                guard.pop_front();
            }
        }
        Ok(compiled)
    }
}
