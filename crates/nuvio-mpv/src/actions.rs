use serde::{Deserialize, Serialize};

/// Execution lane for 3-lane non-blocking action dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionLane {
    /// Lane 1: Direct playback, track, audio, video, and subtitle engine commands -> async `mpv` pump.
    MpvCore,
    /// Lane 2: Window, fullscreen, PiP, drag, resize, lock, and chrome commands -> OS surface/window controller.
    SurfacePip,
    /// Lane 3: Panels, sources, episodes, skip/intro/next-episode, P2P consent, Watch Party, AutoSync -> app host.
    AppHost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResizeMode {
    #[default]
    Fit = 0,
    Fill = 1,
    Zoom = 2,
    Stretch = 3,
}

impl ResizeMode {
    pub fn mpv_properties(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Fit => ("yes", "0.0", "no"),
            Self::Fill | Self::Zoom => ("yes", "1.0", "no"),
            Self::Stretch => ("no", "0.0", "no"),
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Fit => Self::Fill,
            Self::Fill => Self::Zoom,
            Self::Zoom => Self::Stretch,
            Self::Stretch => Self::Fit,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NightMode {
    #[default]
    Off,
    Light,
    Medium,
    Heavy,
}

impl NightMode {
    pub fn dynaudnorm_filter(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::Light => Some("dynaudnorm=f=500:g=15:p=0.90:m=5"),
            Self::Medium => Some("dynaudnorm=f=300:g=11:p=0.92:m=10"),
            Self::Heavy => Some("dynaudnorm=f=150:g=7:p=0.95:m=15"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeinterlaceMode {
    #[default]
    Off,
    On,
    Auto,
}

impl DeinterlaceMode {
    pub fn mpv_value(self) -> &'static str {
        match self {
            Self::Off => "no",
            Self::On => "yes",
            Self::Auto => "auto",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScreenshotMode {
    #[default]
    Subtitles,
    Video,
    Window,
}

impl ScreenshotMode {
    pub fn mpv_flag(self) -> &'static str {
        match self {
            Self::Subtitles => "subtitles",
            Self::Video => "video",
            Self::Window => "window",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleStyle {
    /// `#AARRGGBB` text color.
    pub text_color: String,
    /// `#AARRGGBB` background box color (`#00......` means outline-and-shadow mode).
    pub background_color: String,
    /// `#AARRGGBB` outline/border color.
    pub outline_color: String,
    /// Outline thickness clamped `0.0..=8.0`.
    pub outline_size: f64,
    pub bold: bool,
    /// UI font size in sp (mapped `font_size_sp * 3`, clamped `18..=120`).
    pub font_size_sp: f64,
    /// Bottom offset percent (`sub-pos = clamp(100 - bottom_offset / 2, 0..=150)`).
    pub bottom_offset: f64,
    pub use_libass: bool,
    pub is_ass_track: bool,
    pub strip_sdh: bool,
    pub font_family: Option<String>,
    pub fonts_dir: Option<String>,
    pub shadow_color: Option<String>,
    pub shadow_offset: f64,
    pub shadow_blur: f64,
}

impl Default for SubtitleStyle {
    fn default() -> Self {
        Self {
            text_color: "#FFFFFFFF".to_owned(),
            background_color: "#00000000".to_owned(),
            outline_color: "#FF000000".to_owned(),
            outline_size: 2.0,
            bold: false,
            font_size_sp: 18.0,
            bottom_offset: 10.0,
            use_libass: true,
            is_ass_track: false,
            strip_sdh: false,
            font_family: None,
            fonts_dir: None,
            shadow_color: None,
            shadow_offset: 1.0,
            shadow_blur: 0.0,
        }
    }
}

impl SubtitleStyle {
    /// Computes mpv property `(name, value)` pairs implementing the `a2` §5.5 style & ASS/SSA override matrix.
    pub fn to_mpv_properties(&self) -> Vec<(&'static str, String)> {
        let font_size = (self.font_size_sp * 3.0).round().clamp(18.0, 120.0);
        let sub_pos = (100.0 - self.bottom_offset / 2.0).clamp(0.0, 150.0);
        let outline_size = if self.outline_size.is_finite() {
            self.outline_size.clamp(0.0, 8.0)
        } else {
            2.0
        };
        let border_style = if is_transparent_argb(&self.background_color) {
            "outline-and-shadow"
        } else {
            "background-box"
        };

        let mut props = vec![
            ("sub-color", self.text_color.clone()),
            ("sub-back-color", self.background_color.clone()),
            ("sub-border-style", border_style.to_owned()),
            ("sub-outline-color", self.outline_color.clone()),
            ("sub-outline-size", format!("{outline_size:.2}")),
            ("sub-bold", bool_str(self.bold).to_owned()),
            ("sub-font-size", format!("{font_size:.0}")),
            ("sub-pos", format!("{sub_pos:.1}")),
            ("sub-filter-sdh", bool_str(self.strip_sdh).to_owned()),
            ("sub-filter-sdh-harder", bool_str(self.strip_sdh).to_owned()),
        ];

        if !self.is_ass_track {
            props.push(("sub-ass-override", "no".to_owned()));
            props.push(("sub-scale", "1.0".to_owned()));
            props.push(("sub-ass-style-overrides", String::new()));
        } else if !self.use_libass {
            props.push(("sub-ass-override", "force".to_owned()));
            props.push(("sub-scale", "1.0".to_owned()));
            props.push((
                "sub-ass-style-overrides",
                format!("Bold={}", if self.bold { 1 } else { 0 }),
            ));
        } else if (font_size - 54.0).abs() > f64::EPSILON {
            let ass_scale = font_size / 54.0;
            props.push(("sub-ass-override", "scale".to_owned()));
            props.push(("sub-scale", format!("{ass_scale:.4}")));
            props.push(("sub-pos", "100.0".to_owned()));
            props.push(("sub-ass-style-overrides", String::new()));
        } else {
            props.push(("sub-ass-override", "no".to_owned()));
            props.push(("sub-scale", "1.0".to_owned()));
            props.push(("sub-ass-style-overrides", String::new()));
        }

        let font = self
            .font_family
            .as_deref()
            .map(str::trim)
            .unwrap_or("");
        props.push(("sub-font", font.to_owned()));
        if let Some(dir) = self
            .fonts_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            props.push(("sub-fonts-dir", dir.to_owned()));
        }
        let shadow_color = self
            .shadow_color
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("#00000000");
        props.push(("sub-shadow-color", shadow_color.to_owned()));
        if self.shadow_offset.is_finite() {
            props.push(("sub-shadow-offset", format!("{:.2}", self.shadow_offset.max(0.0))));
        }
        let blur = if is_transparent_argb(&self.background_color) && self.shadow_blur > 0.0 {
            (self.shadow_blur * 0.5 + 1.0).clamp(1.5, 4.0)
        } else {
            self.shadow_blur.max(0.0)
        };
        props.push(("sub-blur", format!("{blur:.2}")));
        props
    }
}

fn is_transparent_argb(color: &str) -> bool {
    let hex = color.trim().strip_prefix('#').unwrap_or(color.trim());
    hex.len() == 8 && hex.starts_with("00")
}

fn bool_str(v: bool) -> &'static str {
    if v { "yes" } else { "no" }
}

/// Complete typed IPC action enum covering all `a2-player-media.md` §4.3 `player-ui` actions
/// plus all `P1-14` desktop parity extensions. Zero Base64-in-type-string hacks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum PlayerAction {
    // Handshake & Chrome
    ControlsReady,
    CursorActivity,
    KeepChromeVisible,
    HideChrome,
    ToggleChrome,
    ParentalGuideComplete,
    // Window / PiP
    ToggleFullscreen { from_escape: bool },
    PictureInPicture,
    DragWindow,
    ResizeWindow { hit_test: i32 },
    SetPipLocked { locked: bool },
    // Playback
    SetPlaybackState { playing: bool },
    SetPlaybackStateQuiet { playing: bool },
    Back,
    SeekBack,
    SeekForward,
    SeekRelative { delta_secs: f64 },
    KeyboardToggle,
    KeyboardSeekBack,
    KeyboardSeekForward,
    ScrubChange { position_ms: f64 },
    ScrubFinish { position_ms: f64 },
    SetPlaybackSpeed { speed: f64 },
    HoldSpeed { active: bool, speed: f64 },
    VolumeChange { level: f64 },
    VolumeChangeTemporary { level: f64 },
    SetMute { muted: bool },
    ToggleMute,
    Resize,
    SetResizeMode { mode: ResizeMode },
    // Panels / Nav
    Sources,
    ReloadSources,
    SelectSource { index: i64 },
    Episodes,
    SelectEpisode { index: i64 },
    BackToEpisodes,
    ReloadEpisodeStreams,
    SelectEpisodeStream { index: i64 },
    SelectChapter { index: i64 },
    StreamInfo,
    External,
    VideoSettings,
    // Skip / Auto-Next
    SkipInterval,
    PlayNextEpisode,
    DismissNextEpisode,
    ExitStillWatching,
    // Submit Intro
    SubmitIntro,
    SubmitIntroSegment { segment: u8 },
    SubmitIntroStart { seconds: f64 },
    SubmitIntroEnd { seconds: f64 },
    SubmitIntroCommit,
    // P2P Consent
    EnableP2pForPlayerControls,
    CancelP2pForPlayerControls,
    // Audio (incl. P1-14)
    SelectAudioTrack { id: i64 },
    SetAudioDelayMs { delay_ms: i64 },
    SetAudioAmplificationDb { db: f64 },
    SetNightMode { mode: NightMode },
    SetCenterMix { enabled: bool },
    // Video / Stats / RTX (P1-14)
    SetDeinterlace { mode: DeinterlaceMode },
    SetZoom { zoom: f64 },
    SetPan { x: f64, y: f64 },
    Screenshot {
        mode: ScreenshotMode,
        path: Option<String>,
    },
    FrameStep,
    FrameBackStep,
    ToggleStatsOverlay,
    SetRtxVsr { enabled: bool },
    SetRtxHdr { enabled: bool },
    // Subtitles (incl. P1-14 dual subs & external add/clear)
    SelectBuiltInSubtitleTrack { index: i64 },
    SelectSubtitleTrack { id: i64 },
    SelectSecondarySubtitleTrack { id: Option<i64> },
    SelectAddonSubtitle { index: i64 },
    AddExternalSubtitle {
        path_or_url: String,
        select: bool,
    },
    ClearExternalSubtitles,
    SubtitleVisibility { visible: bool },
    SubtitleDelayDelta { delta_ms: i64 },
    SubtitleDelayReset,
    SubtitleCustomStyleToggle,
    SubtitleFontSizeDelta { delta: i32 },
    SubtitleOutlineToggle,
    SubtitleBoldToggle,
    SubtitleShadowToggle,
    SubtitleBottomOffsetDelta { delta: i32 },
    SubtitleTextOpacity { opacity: u8 },
    SubtitleBackgroundOpacity { opacity: u8 },
    SubtitleShadowOpacityDelta { delta: i32 },
    SubtitleShadowSizeDelta { delta: i32 },
    SubtitleTextColor { swatch_index: usize },
    SubtitleOutlineColor { swatch_index: usize },
    SubtitleBackgroundColor { swatch_index: usize },
    SubtitleFont { index: usize },
    SubtitleFontRemove { index: usize },
    SubtitleFontImport,
    SubtitleStyleReset,
    SetSubtitleStyle { style: SubtitleStyle },
    SubtitleAutoSyncReload,
    SubtitleAutoSyncCapture,
    SubtitleAutoSyncCue { index: usize },
    // Watch Party (typed payloads, no Base64-in-type-string hacks)
    PartyStart,
    PartyCopyInvite,
    PartyWatch,
    PartySwitch,
    PartyCatchUp,
    PartyLeave,
    PartyEnd,
    PartyHostOnly { enabled: bool },
    PartySharing { enabled: bool },
    PartyChatVisible { visible: bool },
    PartyRemoveMember { member_id: String },
    PartyChatSend { text: String },
    PartyChatRetry { client_key: String },
}

pub const MAX_PARTY_CHAT_CHARS: usize = 500;

impl PlayerAction {
    /// Returns the exact camelCase wire action name.
    pub fn action_name(&self) -> &'static str {
        match self {
            Self::ControlsReady => "controlsReady",
            Self::CursorActivity => "cursorActivity",
            Self::KeepChromeVisible => "keepChromeVisible",
            Self::HideChrome => "hideChrome",
            Self::ToggleChrome => "toggleChrome",
            Self::ParentalGuideComplete => "parentalGuideComplete",
            Self::ToggleFullscreen { .. } => "toggleFullscreen",
            Self::PictureInPicture => "pictureInPicture",
            Self::DragWindow => "dragWindow",
            Self::ResizeWindow { .. } => "resizeWindow",
            Self::SetPipLocked { .. } => "setPipLocked",
            Self::SetPlaybackState { .. } => "setPlaybackState",
            Self::SetPlaybackStateQuiet { .. } => "setPlaybackStateQuiet",
            Self::Back => "back",
            Self::SeekBack => "seekBack",
            Self::SeekForward => "seekForward",
            Self::SeekRelative { .. } => "seekRelative",
            Self::KeyboardToggle => "keyboardToggle",
            Self::KeyboardSeekBack => "keyboardSeekBack",
            Self::KeyboardSeekForward => "keyboardSeekForward",
            Self::ScrubChange { .. } => "scrubChange",
            Self::ScrubFinish { .. } => "scrubFinish",
            Self::SetPlaybackSpeed { .. } => "setPlaybackSpeed",
            Self::HoldSpeed { .. } => "holdSpeed",
            Self::VolumeChange { .. } => "volumeChange",
            Self::VolumeChangeTemporary { .. } => "volumeChangeTemporary",
            Self::SetMute { .. } => "setMute",
            Self::ToggleMute => "toggleMute",
            Self::Resize => "resize",
            Self::SetResizeMode { .. } => "setResizeMode",
            Self::Sources => "sources",
            Self::ReloadSources => "reloadSources",
            Self::SelectSource { .. } => "selectSource",
            Self::Episodes => "episodes",
            Self::SelectEpisode { .. } => "selectEpisode",
            Self::BackToEpisodes => "backToEpisodes",
            Self::ReloadEpisodeStreams => "reloadEpisodeStreams",
            Self::SelectEpisodeStream { .. } => "selectEpisodeStream",
            Self::SelectChapter { .. } => "selectChapter",
            Self::StreamInfo => "streamInfo",
            Self::External => "external",
            Self::VideoSettings => "videoSettings",
            Self::SkipInterval => "skipInterval",
            Self::PlayNextEpisode => "playNextEpisode",
            Self::DismissNextEpisode => "dismissNextEpisode",
            Self::ExitStillWatching => "exitStillWatching",
            Self::SubmitIntro => "submitIntro",
            Self::SubmitIntroSegment { .. } => "submitIntroSegment",
            Self::SubmitIntroStart { .. } => "submitIntroStart",
            Self::SubmitIntroEnd { .. } => "submitIntroEnd",
            Self::SubmitIntroCommit => "submitIntroCommit",
            Self::EnableP2pForPlayerControls => "enableP2pForPlayerControls",
            Self::CancelP2pForPlayerControls => "cancelP2pForPlayerControls",
            Self::SelectAudioTrack { .. } => "selectAudioTrack",
            Self::SetAudioDelayMs { .. } => "setAudioDelayMs",
            Self::SetAudioAmplificationDb { .. } => "setAudioAmplificationDb",
            Self::SetNightMode { .. } => "setNightMode",
            Self::SetCenterMix { .. } => "setCenterMix",
            Self::SetDeinterlace { .. } => "setDeinterlace",
            Self::SetZoom { .. } => "setZoom",
            Self::SetPan { .. } => "setPan",
            Self::Screenshot { .. } => "screenshot",
            Self::FrameStep => "frameStep",
            Self::FrameBackStep => "frameBackStep",
            Self::ToggleStatsOverlay => "toggleStatsOverlay",
            Self::SetRtxVsr { .. } => "setRtxVsr",
            Self::SetRtxHdr { .. } => "setRtxHdr",
            Self::SelectBuiltInSubtitleTrack { .. } => "selectBuiltInSubtitleTrack",
            Self::SelectSubtitleTrack { .. } => "selectSubtitleTrack",
            Self::SelectSecondarySubtitleTrack { .. } => "selectSecondarySubtitleTrack",
            Self::SelectAddonSubtitle { .. } => "selectAddonSubtitle",
            Self::AddExternalSubtitle { .. } => "addExternalSubtitle",
            Self::ClearExternalSubtitles => "clearExternalSubtitles",
            Self::SubtitleVisibility { .. } => "subtitleVisibility",
            Self::SubtitleDelayDelta { .. } => "subtitleDelayDelta",
            Self::SubtitleDelayReset => "subtitleDelayReset",
            Self::SubtitleCustomStyleToggle => "subtitleCustomStyleToggle",
            Self::SubtitleFontSizeDelta { .. } => "subtitleFontSizeDelta",
            Self::SubtitleOutlineToggle => "subtitleOutlineToggle",
            Self::SubtitleBoldToggle => "subtitleBoldToggle",
            Self::SubtitleShadowToggle => "subtitleShadowToggle",
            Self::SubtitleBottomOffsetDelta { .. } => "subtitleBottomOffsetDelta",
            Self::SubtitleTextOpacity { .. } => "subtitleTextOpacity",
            Self::SubtitleBackgroundOpacity { .. } => "subtitleBackgroundOpacity",
            Self::SubtitleShadowOpacityDelta { .. } => "subtitleShadowOpacityDelta",
            Self::SubtitleShadowSizeDelta { .. } => "subtitleShadowSizeDelta",
            Self::SubtitleTextColor { .. } => "subtitleTextColor",
            Self::SubtitleOutlineColor { .. } => "subtitleOutlineColor",
            Self::SubtitleBackgroundColor { .. } => "subtitleBackgroundColor",
            Self::SubtitleFont { .. } => "subtitleFont",
            Self::SubtitleFontRemove { .. } => "subtitleFontRemove",
            Self::SubtitleFontImport => "subtitleFontImport",
            Self::SubtitleStyleReset => "subtitleStyleReset",
            Self::SetSubtitleStyle { .. } => "setSubtitleStyle",
            Self::SubtitleAutoSyncReload => "subtitleAutoSyncReload",
            Self::SubtitleAutoSyncCapture => "subtitleAutoSyncCapture",
            Self::SubtitleAutoSyncCue { .. } => "subtitleAutoSyncCue",
            Self::PartyStart => "partyStart",
            Self::PartyCopyInvite => "partyCopyInvite",
            Self::PartyWatch => "partyWatch",
            Self::PartySwitch => "partySwitch",
            Self::PartyCatchUp => "partyCatchUp",
            Self::PartyLeave => "partyLeave",
            Self::PartyEnd => "partyEnd",
            Self::PartyHostOnly { .. } => "partyHostOnly",
            Self::PartySharing { .. } => "partySharing",
            Self::PartyChatVisible { .. } => "partyChatVisible",
            Self::PartyRemoveMember { .. } => "partyRemoveMember",
            Self::PartyChatSend { .. } => "partyChatSend",
            Self::PartyChatRetry { .. } => "partyChatRetry",
        }
    }

    /// Classifies each action into its 3-lane dispatch target.
    pub fn lane(&self) -> ActionLane {
        match self {
            Self::KeepChromeVisible
            | Self::HideChrome
            | Self::ToggleChrome
            | Self::ToggleFullscreen { .. }
            | Self::PictureInPicture
            | Self::DragWindow
            | Self::ResizeWindow { .. }
            | Self::SetPipLocked { .. } => ActionLane::SurfacePip,

            Self::SetPlaybackState { .. }
            | Self::SetPlaybackStateQuiet { .. }
            | Self::SeekBack
            | Self::SeekForward
            | Self::SeekRelative { .. }
            | Self::KeyboardToggle
            | Self::KeyboardSeekBack
            | Self::KeyboardSeekForward
            | Self::ScrubChange { .. }
            | Self::ScrubFinish { .. }
            | Self::SetPlaybackSpeed { .. }
            | Self::HoldSpeed { .. }
            | Self::VolumeChange { .. }
            | Self::VolumeChangeTemporary { .. }
            | Self::SetMute { .. }
            | Self::ToggleMute
            | Self::Resize
            | Self::SetResizeMode { .. }
            | Self::SelectAudioTrack { .. }
            | Self::SetAudioDelayMs { .. }
            | Self::SetAudioAmplificationDb { .. }
            | Self::SetNightMode { .. }
            | Self::SetCenterMix { .. }
            | Self::SetDeinterlace { .. }
            | Self::SetZoom { .. }
            | Self::SetPan { .. }
            | Self::Screenshot { .. }
            | Self::FrameStep
            | Self::FrameBackStep
            | Self::SetRtxVsr { .. }
            | Self::SetRtxHdr { .. }
            | Self::SelectSubtitleTrack { .. }
            | Self::SelectSecondarySubtitleTrack { .. }
            | Self::AddExternalSubtitle { .. }
            | Self::ClearExternalSubtitles
            | Self::SubtitleVisibility { .. }
            | Self::SubtitleDelayDelta { .. }
            | Self::SubtitleDelayReset
            | Self::SetSubtitleStyle { .. } => ActionLane::MpvCore,

            Self::ControlsReady
            | Self::CursorActivity
            | Self::ParentalGuideComplete
            | Self::Back
            | Self::Sources
            | Self::ReloadSources
            | Self::SelectSource { .. }
            | Self::Episodes
            | Self::SelectEpisode { .. }
            | Self::BackToEpisodes
            | Self::ReloadEpisodeStreams
            | Self::SelectEpisodeStream { .. }
            | Self::SelectChapter { .. }
            | Self::StreamInfo
            | Self::External
            | Self::VideoSettings
            | Self::ToggleStatsOverlay
            | Self::SkipInterval
            | Self::PlayNextEpisode
            | Self::DismissNextEpisode
            | Self::ExitStillWatching
            | Self::SubmitIntro
            | Self::SubmitIntroSegment { .. }
            | Self::SubmitIntroStart { .. }
            | Self::SubmitIntroEnd { .. }
            | Self::SubmitIntroCommit
            | Self::EnableP2pForPlayerControls
            | Self::CancelP2pForPlayerControls
            | Self::SelectBuiltInSubtitleTrack { .. }
            | Self::SelectAddonSubtitle { .. }
            | Self::SubtitleCustomStyleToggle
            | Self::SubtitleFontSizeDelta { .. }
            | Self::SubtitleOutlineToggle
            | Self::SubtitleBoldToggle
            | Self::SubtitleShadowToggle
            | Self::SubtitleBottomOffsetDelta { .. }
            | Self::SubtitleTextOpacity { .. }
            | Self::SubtitleBackgroundOpacity { .. }
            | Self::SubtitleShadowOpacityDelta { .. }
            | Self::SubtitleShadowSizeDelta { .. }
            | Self::SubtitleTextColor { .. }
            | Self::SubtitleOutlineColor { .. }
            | Self::SubtitleBackgroundColor { .. }
            | Self::SubtitleFont { .. }
            | Self::SubtitleFontRemove { .. }
            | Self::SubtitleFontImport
            | Self::SubtitleStyleReset
            | Self::SubtitleAutoSyncReload
            | Self::SubtitleAutoSyncCapture
            | Self::SubtitleAutoSyncCue { .. }
            | Self::PartyStart
            | Self::PartyCopyInvite
            | Self::PartyWatch
            | Self::PartySwitch
            | Self::PartyCatchUp
            | Self::PartyLeave
            | Self::PartyEnd
            | Self::PartyHostOnly { .. }
            | Self::PartySharing { .. }
            | Self::PartyChatVisible { .. }
            | Self::PartyRemoveMember { .. }
            | Self::PartyChatSend { .. }
            | Self::PartyChatRetry { .. } => ActionLane::AppHost,
        }
    }

    /// True for actions safe to coalesce/drop-oldest when the bounded queue is saturated.
    pub fn is_coalescible(&self) -> bool {
        matches!(
            self,
            Self::ScrubChange { .. }
                | Self::VolumeChangeTemporary { .. }
                | Self::SetZoom { .. }
                | Self::SetPan { .. }
                | Self::CursorActivity
        )
    }

    /// Validates user-supplied string fields (e.g. chat length <= 500, no NUL bytes).
    pub fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::PartyChatSend { text } => {
                if text.trim().is_empty() {
                    return Err("party chat message cannot be empty");
                }
                if text.chars().count() > MAX_PARTY_CHAT_CHARS {
                    return Err("party chat message exceeds 500 characters");
                }
                if text.contains('\0') {
                    return Err("party chat message contains nul byte");
                }
                Ok(())
            }
            Self::PartyRemoveMember { member_id } => {
                if member_id.trim().is_empty() || member_id.contains('\0') {
                    return Err("invalid party member id");
                }
                Ok(())
            }
            Self::PartyChatRetry { client_key } => {
                if client_key.trim().is_empty() || client_key.contains('\0') {
                    return Err("invalid party chat client key");
                }
                Ok(())
            }
            Self::AddExternalSubtitle { path_or_url, .. } => {
                if path_or_url.trim().is_empty() || path_or_url.contains('\0') {
                    return Err("invalid subtitle path or url");
                }
                Ok(())
            }
            Self::Screenshot { path: Some(p), .. } if p.contains('\0') => {
                Err("invalid screenshot path")
            }
            _ => Ok(()),
        }
    }
}

/// Result of dispatching a `PlayerAction` through the 3-lane router.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchOutcome {
    /// Queued non-blockingly onto the dedicated `mpv` command pump.
    QueuedMpv,
    /// Dropped because the queue was full and the action was high-frequency coalescible.
    CoalescedMpv,
    /// Forwarded to the OS surface/PiP controller (Lane 2).
    ForwardSurfacePip,
    /// Forwarded to the host application coordinator (Lane 3).
    ForwardAppHost,
    /// Rejected because the player handle is shutting down or input failed validation.
    Rejected(&'static str),
}
