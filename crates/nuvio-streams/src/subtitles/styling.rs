use serde::{Deserialize, Serialize};

pub const SUBTITLE_FONT_SIZE_MIN_MPV: f32 = 18.0;
pub const SUBTITLE_FONT_SIZE_MAX_MPV: f32 = 120.0;
pub const SUBTITLE_POS_MIN_MPV: i32 = 0;
pub const SUBTITLE_POS_MAX_MPV: i32 = 150;
pub const SUBTITLE_OUTLINE_SIZE_MIN_MPV: f32 = 0.0;
pub const SUBTITLE_OUTLINE_SIZE_MAX_MPV: f32 = 8.0;
pub const ASS_DEFAULT_MPV_FONT_SIZE: f64 = 54.0;
pub const ASS_SCALE_EPSILON: f64 = 0.001;
pub const OUTLINED_SHADOW_OPACITY_SCALE: f32 = 0.47;

/// ARGB color formatted as `#AARRGGBB` for `libmpv`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubtitleColor {
    pub a: u8,
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl SubtitleColor {
    pub const WHITE: Self = Self { a: 0xFF, r: 0xFF, g: 0xFF, b: 0xFF };
    pub const BLACK: Self = Self { a: 0xFF, r: 0x00, g: 0x00, b: 0x00 };
    pub const TRANSPARENT: Self = Self { a: 0x00, r: 0x00, g: 0x00, b: 0x00 };

    pub const fn new(a: u8, r: u8, g: u8, b: u8) -> Self {
        Self { a, r, g, b }
    }

    pub fn to_mpv_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}{:02X}", self.a, self.r, self.g, self.b)
    }

    pub fn parse_hex(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
        if !hex.is_ascii() {
            return None;
        }
        match hex.len() {
            6 => Some(Self {
                a: 0xFF,
                r: u8::from_str_radix(hex.get(0..2)?, 16).ok()?,
                g: u8::from_str_radix(hex.get(2..4)?, 16).ok()?,
                b: u8::from_str_radix(hex.get(4..6)?, 16).ok()?,
            }),
            8 => Some(Self {
                a: u8::from_str_radix(hex.get(0..2)?, 16).ok()?,
                r: u8::from_str_radix(hex.get(2..4)?, 16).ok()?,
                g: u8::from_str_radix(hex.get(4..6)?, 16).ok()?,
                b: u8::from_str_radix(hex.get(6..8)?, 16).ok()?,
            }),
            _ => None,
        }
    }
}

/// Complete `libmpv` `sub-ass-override` preset matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AssOverrideMode {
    Force,
    Scale,
    Yes,
    No,
    Strip,
}

impl AssOverrideMode {
    pub const fn as_mpv_str(self) -> &'static str {
        match self {
            Self::Force => "force",
            Self::Scale => "scale",
            Self::Yes => "yes",
            Self::No => "no",
            Self::Strip => "strip",
        }
    }
}

/// Desktop subtitle styling settings matching `SubtitleAppearance.kt` & `NativePlayerController.kt`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubtitleStyleSettings {
    pub text_color: SubtitleColor,
    pub background_color: SubtitleColor,
    pub outline_color: SubtitleColor,
    pub outline_enabled: bool,
    pub outline_size: f32,
    pub bold: bool,
    pub font_size_sp: i32,
    pub bottom_offset: i32,
    pub shadow_enabled: bool,
    pub shadow_opacity: i32,
    pub shadow_size: i32,
    /// Mirrors `stripSdh`: when `true`, enables `sub-filter-sdh=yes` and `sub-filter-sdh-harder=yes`.
    pub sdh_enabled: bool,
    pub font_family: String,
    pub fonts_dir: Option<String>,
    pub use_libass: bool,
    /// Optional explicit override preset (`force`/`scale`/`yes`/`no`/`strip`).
    /// When `None`, derived automatically from `codec`, `use_libass`, and `font_size_sp`.
    pub ass_override: Option<AssOverrideMode>,
}

impl Default for SubtitleStyleSettings {
    fn default() -> Self {
        Self {
            text_color: SubtitleColor::WHITE,
            background_color: SubtitleColor::TRANSPARENT,
            outline_color: SubtitleColor::BLACK,
            outline_enabled: true,
            outline_size: 2.0,
            bold: false,
            font_size_sp: 18,
            bottom_offset: 20,
            shadow_enabled: false,
            shadow_opacity: 75,
            shadow_size: 2,
            sdh_enabled: false,
            font_family: "sans-serif".to_owned(),
            fonts_dir: None,
            use_libass: true,
            ass_override: None,
        }
    }
}

/// Resolved `libmpv` subtitle properties ready to apply on the active handle.
#[derive(Debug, Clone, PartialEq)]
pub struct MpvSubtitleProperties {
    pub sub_font_size: f32,
    pub sub_pos: i32,
    pub sub_color: String,
    pub sub_back_color: String,
    pub sub_border_style: &'static str,
    pub sub_border_color: String,
    pub sub_border_size: f32,
    pub sub_bold: &'static str,
    pub sub_shadow_color: String,
    pub sub_shadow_offset: f32,
    pub sub_blur: f32,
    pub sub_filter_sdh: &'static str,
    pub sub_filter_sdh_harder: &'static str,
    pub sub_font: String,
    pub sub_fonts_dir: Option<String>,
    pub sub_ass_override: AssOverrideMode,
    pub sub_ass_style_overrides: Option<&'static str>,
    pub sub_scale: f64,
}

impl MpvSubtitleProperties {
    /// Emits exact `(property, value)` pairs for `libmpv` (mirroring `player_bridge.cpp`).
    pub fn as_pairs(&self) -> Vec<(&'static str, String)> {
        let mut out = vec![
            ("sub-font-size", format!("{:.1}", self.sub_font_size)),
            ("sub-pos", self.sub_pos.to_string()),
            ("sub-color", self.sub_color.clone()),
            ("sub-back-color", self.sub_back_color.clone()),
            ("sub-border-style", self.sub_border_style.to_owned()),
            ("sub-border-color", self.sub_border_color.clone()),
            ("sub-border-size", format!("{:.1}", self.sub_border_size)),
            ("sub-bold", self.sub_bold.to_owned()),
            ("sub-shadow-color", self.sub_shadow_color.clone()),
            ("sub-shadow-offset", format!("{:.1}", self.sub_shadow_offset)),
            ("sub-blur", format!("{:.2}", self.sub_blur)),
            ("sub-filter-sdh", self.sub_filter_sdh.to_owned()),
            ("sub-filter-sdh-harder", self.sub_filter_sdh_harder.to_owned()),
            ("sub-font", self.sub_font.clone()),
            ("sub-ass-override", self.sub_ass_override.as_mpv_str().to_owned()),
            ("sub-scale", format!("{:.4}", self.sub_scale)),
        ];
        if let Some(dir) = &self.sub_fonts_dir {
            out.push(("sub-fonts-dir", dir.clone()));
        }
        if let Some(style_override) = self.sub_ass_style_overrides {
            out.push(("sub-ass-style-overrides", style_override.to_owned()));
        }
        out
    }
}

impl SubtitleStyleSettings {
    pub fn is_ass_codec(codec: &str) -> bool {
        let c = codec.trim();
        c.eq_ignore_ascii_case("ass") || c.eq_ignore_ascii_case("ssa")
    }

    pub fn mpv_font_size(&self) -> f32 {
        (self.font_size_sp as f32 * 3.0)
            .clamp(SUBTITLE_FONT_SIZE_MIN_MPV, SUBTITLE_FONT_SIZE_MAX_MPV)
    }

    pub fn ass_scale(&self) -> f64 {
        f64::from(self.mpv_font_size()) / ASS_DEFAULT_MPV_FONT_SIZE
    }

    pub fn raw_sub_pos(&self) -> i32 {
        (100 - self.bottom_offset / 2).clamp(SUBTITLE_POS_MIN_MPV, SUBTITLE_POS_MAX_MPV)
    }

    pub fn resolve_font_family(&self) -> String {
        match self.font_family.trim().to_ascii_lowercase().as_str() {
            "" | "default" | "sans" | "sans-serif" => "sans-serif".to_owned(),
            "serif" => "serif".to_owned(),
            "mono" | "monospace" => "monospace".to_owned(),
            _ => self.font_family.trim().to_owned(),
        }
    }

    /// Resolves `sub-ass-override` matching `SubtitleAppearance.kt` & `player_bridge.cpp`.
    pub fn resolve_ass_override(&self, codec: &str) -> AssOverrideMode {
        if let Some(explicit) = self.ass_override {
            return explicit;
        }
        if !Self::is_ass_codec(codec) {
            return AssOverrideMode::No;
        }
        if !self.use_libass {
            return AssOverrideMode::Force;
        }
        if (self.ass_scale() - 1.0).abs() > ASS_SCALE_EPSILON {
            AssOverrideMode::Scale
        } else {
            AssOverrideMode::No
        }
    }

    pub fn to_mpv_properties(&self, codec: &str) -> MpvSubtitleProperties {
        let sub_font_size = self.mpv_font_size();
        let ass_override = self.resolve_ass_override(codec);
        let ass_scale = self.ass_scale();
        let effective_scale = if ass_override == AssOverrideMode::Scale {
            ass_scale
        } else {
            1.0
        };
        let effective_pos = if ass_override == AssOverrideMode::Scale {
            100
        } else {
            self.raw_sub_pos()
        };
        let style_overrides = if ass_override == AssOverrideMode::Force {
            Some(if self.bold { "Bold=1" } else { "Bold=0" })
        } else {
            None
        };

        let raw_outline_size = if self.outline_enabled {
            self.outline_size.clamp(SUBTITLE_OUTLINE_SIZE_MIN_MPV, SUBTITLE_OUTLINE_SIZE_MAX_MPV)
        } else {
            0.0
        };
        let (shadow_color, shadow_offset, blur, outline_color, outline_size) = if !self.shadow_enabled {
            (
                SubtitleColor::TRANSPARENT.to_mpv_hex(),
                0.0,
                0.0,
                self.outline_color.to_mpv_hex(),
                raw_outline_size,
            )
        } else {
            let softened = self.background_color.a == 0;
            let needs_glyph_guard = softened && raw_outline_size == 0.0;
            let opacity_scale = if softened && !needs_glyph_guard {
                OUTLINED_SHADOW_OPACITY_SCALE
            } else {
                1.0
            };
            let clamped_opacity = self.shadow_opacity.clamp(0, 100);
            let alpha = ((clamped_opacity * 255 / 100) as f32 * opacity_scale)
                .round()
                .clamp(0.0, 255.0) as u8;
            let clamped_shadow_size = self.shadow_size.clamp(1, 8) as f32;
            (
                format!("#{alpha:02X}000000"),
                clamped_shadow_size,
                if softened {
                    (clamped_shadow_size * 0.5 + 1.0).clamp(1.5, 4.0)
                } else {
                    0.0
                },
                if needs_glyph_guard {
                    SubtitleColor::TRANSPARENT.to_mpv_hex()
                } else {
                    self.outline_color.to_mpv_hex()
                },
                if needs_glyph_guard { 1.0 } else { raw_outline_size },
            )
        };

        let border_style = if self.background_color.a == 0 {
            "outline-and-shadow"
        } else {
            "background-box"
        };
        let sdh = if self.sdh_enabled { "yes" } else { "no" };

        MpvSubtitleProperties {
            sub_font_size,
            sub_pos: effective_pos,
            sub_color: self.text_color.to_mpv_hex(),
            sub_back_color: self.background_color.to_mpv_hex(),
            sub_border_style: border_style,
            sub_border_color: outline_color,
            sub_border_size: outline_size,
            sub_bold: if self.bold { "yes" } else { "no" },
            sub_shadow_color: shadow_color,
            sub_shadow_offset: shadow_offset,
            sub_blur: blur,
            sub_filter_sdh: sdh,
            sub_filter_sdh_harder: sdh,
            sub_font: self.resolve_font_family(),
            sub_fonts_dir: self.fonts_dir.clone().filter(|s| !s.trim().is_empty()),
            sub_ass_override: ass_override,
            sub_ass_style_overrides: style_overrides,
            sub_scale: effective_scale,
        }
    }
}
