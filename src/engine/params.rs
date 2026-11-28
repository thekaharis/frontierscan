//! User-editable settings. Everything here is serialisable so it can be saved
//! as a colour profile or copied between frames of a roll.

use super::curve::Curve;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum FilmType {
    #[default]
    ColorNegative,
    BwNegative,
    Positive,
}

impl FilmType {
    pub const ALL: [FilmType; 3] = [FilmType::ColorNegative, FilmType::BwNegative, FilmType::Positive];
    pub fn label(self) -> &'static str {
        match self {
            FilmType::ColorNegative => "Color",
            FilmType::BwNegative => "B&W",
            FilmType::Positive => "Slide",
        }
    }
}

/// Character of the "virtual print paper" — the S-curve that maps scene
/// log-exposure (normalised negative density) to display values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ToneProfile {
    Linear,
    Soft,
    #[default]
    Standard,
    Rich,
}

impl ToneProfile {
    pub const ALL: [ToneProfile; 4] = [ToneProfile::Linear, ToneProfile::Soft, ToneProfile::Standard, ToneProfile::Rich];
    pub fn label(self) -> &'static str {
        match self {
            ToneProfile::Linear => "Linear",
            ToneProfile::Soft => "Soft",
            ToneProfile::Standard => "Standard",
            ToneProfile::Rich => "Rich",
        }
    }
    /// Sigmoid slope at mid-grey.
    pub fn slope(self) -> f32 {
        match self {
            ToneProfile::Linear => 0.6,
            ToneProfile::Soft => 3.0,
            ToneProfile::Standard => 4.2,
            ToneProfile::Rich => 5.8,
        }
    }
}

/// What the automatic colour balance treats as neutral.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Balance {
    Highlights,
    #[default]
    Balanced,
    Average,
}

impl Balance {
    pub const ALL: [Balance; 3] = [Balance::Highlights, Balance::Balanced, Balance::Average];
    pub fn label(self) -> &'static str {
        match self {
            Balance::Highlights => "Highlights",
            Balance::Balanced => "Balanced",
            Balance::Average => "Average",
        }
    }
    pub fn weight(self) -> f32 {
        match self {
            Balance::Highlights => 0.0,
            Balance::Balanced => 0.5,
            Balance::Average => 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum CurveChannel {
    #[default]
    Rgb,
    Red,
    Green,
    Blue,
}

impl CurveChannel {
    pub const ALL: [CurveChannel; 4] = [CurveChannel::Rgb, CurveChannel::Red, CurveChannel::Green, CurveChannel::Blue];
    pub fn label(self) -> &'static str {
        match self {
            CurveChannel::Rgb => "RGB",
            CurveChannel::Red => "R",
            CurveChannel::Green => "G",
            CurveChannel::Blue => "B",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Curves {
    pub rgb: Curve,
    pub r: Curve,
    pub g: Curve,
    pub b: Curve,
}

impl Default for Curves {
    fn default() -> Self {
        Self { rgb: Curve::default(), r: Curve::default(), g: Curve::default(), b: Curve::default() }
    }
}

impl Curves {
    pub fn get(&self, ch: CurveChannel) -> &Curve {
        match ch {
            CurveChannel::Rgb => &self.rgb,
            CurveChannel::Red => &self.r,
            CurveChannel::Green => &self.g,
            CurveChannel::Blue => &self.b,
        }
    }
    pub fn get_mut(&mut self, ch: CurveChannel) -> &mut Curve {
        match ch {
            CurveChannel::Rgb => &mut self.rgb,
            CurveChannel::Red => &mut self.r,
            CurveChannel::Green => &mut self.g,
            CurveChannel::Blue => &mut self.b,
        }
    }
}

/// Normalised crop rectangle in oriented-image coordinates (0..1).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CropRect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl Default for CropRect {
    fn default() -> Self {
        Self { x0: 0.0, y0: 0.0, x1: 1.0, y1: 1.0 }
    }
}

impl CropRect {
    pub fn is_full(&self) -> bool {
        self.x0 <= 0.0005 && self.y0 <= 0.0005 && self.x1 >= 0.9995 && self.y1 >= 0.9995
    }
    pub fn normalized(self) -> Self {
        let mut r = Self {
            x0: self.x0.min(self.x1).clamp(0.0, 1.0),
            y0: self.y0.min(self.y1).clamp(0.0, 1.0),
            x1: self.x0.max(self.x1).clamp(0.0, 1.0),
            y1: self.y0.max(self.y1).clamp(0.0, 1.0),
        };
        if r.x1 - r.x0 < 0.02 {
            r.x1 = (r.x0 + 0.02).min(1.0);
        }
        if r.y1 - r.y0 < 0.02 {
            r.y1 = (r.y0 + 0.02).min(1.0);
        }
        r
    }
    /// Pixel bounds (x, y, w, h) for an image of the given size.
    pub fn to_pixels(self, w: u32, h: u32) -> (u32, u32, u32, u32) {
        let r = self.normalized();
        let x0 = (r.x0 * w as f32).floor() as u32;
        let y0 = (r.y0 * h as f32).floor() as u32;
        let x1 = ((r.x1 * w as f32).ceil() as u32).clamp(x0 + 1, w);
        let y1 = ((r.y1 * h as f32).ceil() as u32).clamp(y0 + 1, h);
        (x0, y0, x1 - x0, y1 - y0)
    }
}

/// Per-channel normalisation points in density space, produced by analysis.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Analysis {
    /// Density of the darkest scene shadow (≈ film base + fog) per channel.
    pub lo: [f32; 3],
    /// Density of the brightest scene highlight per channel.
    pub hi: [f32; 3],
    /// Mean mid-tone density per channel.
    #[serde(default)]
    pub mid: [f32; 3],
}

impl Default for Analysis {
    fn default() -> Self {
        Self { lo: [0.0; 3], hi: [1.0; 3], mid: [0.5; 3] }
    }
}

/// Settings that define the *look* — what a colour profile stores.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LookParams {
    pub film: FilmType,
    pub tone: ToneProfile,
    /// Strength of per-channel colour neutralisation (0 = keep film colour
    /// balance from base only, 100 = fully neutralise highlights per channel).
    pub auto_color: f32,
    pub balance: Balance,
    /// Percent of pixels allowed to clip at each end during analysis.
    pub clip_black: f32,
    pub clip_white: f32,

    pub exposure: f32,
    /// Mid-tone brightness (display gamma); black and white points stay put.
    pub brightness: f32,
    pub contrast: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub whites: f32,
    pub blacks: f32,

    pub temperature: f32,
    pub tint: f32,
    pub hue: f32,
    pub saturation: f32,

    pub curves: Curves,
}

impl LookParams {
    /// Copy only the fields that changed between `before` and `after` onto
    /// `dst`, including individual curve channels (no JSON round-trip).
    pub fn propagate_diff(before: &Self, after: &Self, dst: &mut Self) -> bool {
        let mut changed = false;
        macro_rules! sync {
            ($($field:tt).+) => {
                if before.$($field).+ != after.$($field).+ {
                    dst.$($field).+ = after.$($field).+.clone();
                    changed = true;
                }
            };
        }
        sync!(film);
        sync!(tone);
        sync!(auto_color);
        sync!(balance);
        sync!(clip_black);
        sync!(clip_white);
        sync!(exposure);
        sync!(brightness);
        sync!(contrast);
        sync!(highlights);
        sync!(shadows);
        sync!(whites);
        sync!(blacks);
        sync!(temperature);
        sync!(tint);
        sync!(hue);
        sync!(saturation);
        sync!(curves.rgb);
        sync!(curves.r);
        sync!(curves.g);
        sync!(curves.b);
        changed
    }
}

impl Default for LookParams {
    fn default() -> Self {
        Self {
            film: FilmType::ColorNegative,
            tone: ToneProfile::Standard,
            auto_color: 100.0,
            balance: Balance::Balanced,
            clip_black: 0.3,
            clip_white: 0.4,
            exposure: 0.0,
            brightness: 0.0,
            contrast: 0.0,
            highlights: 0.0,
            shadows: 0.0,
            whites: 0.0,
            blacks: 0.0,
            temperature: 0.0,
            tint: 0.0,
            hue: 0.0,
            saturation: 0.0,
            curves: Curves::default(),
        }
    }
}

/// Everything about one frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct EditParams {
    pub look: LookParams,
    /// Quarter turns clockwise.
    pub rotation: u8,
    pub flip: bool,
    /// Fine straightening in degrees, applied after the quarter turns
    /// (positive turns the picture clockwise). The crop always stays inside
    /// the rotated picture.
    pub angle: f32,
    pub crop: CropRect,
    /// Film base colour (linear transmittance) picked by the user.
    pub film_base: Option<[f32; 3]>,
    /// Locked analysis (roll mode). When `None`, analysis runs per frame.
    pub locked_analysis: Option<Analysis>,
}

/// Named, saved look.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    pub look: LookParams,
}

/// Looks that ship with the app, ordered from neutral → warm → soft/faded →
/// crisp/vivid → stylised, then B&W from soft to hard. User profiles are
/// stored as JSON next to them. All values sit on top of the print baseline
/// (see `pipeline::BASE_EXPOSURE` / `BASE_TEMPERATURE`).
pub fn builtin_profiles() -> Vec<Profile> {
    let base = LookParams::default();
    let curve = |pts: &[(f32, f32)]| Curve { points: pts.to_vec() };
    let p = |name: &str, look: LookParams| Profile { name: name.into(), look };
    vec![
        // ── neutral ──
        p("Neutral", base.clone()),
        p("Soft Neutral", LookParams { tone: ToneProfile::Soft, contrast: -5.0, ..base.clone() }),
        p("Cool Daylight", LookParams { temperature: -14.0, tint: -2.0, saturation: -3.0, ..base.clone() }),
        // ── warm ──
        p("Natural Warm", LookParams { temperature: 8.0, tint: 2.0, saturation: -3.0, ..base.clone() }),
        p(
            "Warm Portrait",
            LookParams { tone: ToneProfile::Soft, temperature: 12.0, tint: 4.0, saturation: -8.0, shadows: 12.0, ..base.clone() },
        ),
        p(
            "Golden Hour",
            LookParams { temperature: 22.0, tint: 4.0, saturation: 6.0, highlights: -12.0, shadows: 6.0, ..base.clone() },
        ),
        // ── soft / faded ──
        p(
            "Bright & Airy",
            LookParams { tone: ToneProfile::Soft, brightness: 20.0, shadows: 15.0, highlights: -12.0, contrast: -8.0, saturation: -6.0, ..base.clone() },
        ),
        p(
            "Muted Film",
            LookParams { tone: ToneProfile::Soft, contrast: -10.0, blacks: 12.0, saturation: -15.0, ..base.clone() },
        ),
        p("Faded", LookParams { tone: ToneProfile::Soft, contrast: -25.0, blacks: 30.0, saturation: -20.0, ..base.clone() }),
        p(
            "Matte Pastel",
            LookParams {
                tone: ToneProfile::Soft,
                contrast: -15.0,
                blacks: 22.0,
                whites: -10.0,
                brightness: 10.0,
                saturation: -12.0,
                tint: 3.0,
                ..base.clone()
            },
        ),
        // ── crisp / vivid ──
        p("Crisp", LookParams { contrast: 12.0, saturation: 6.0, blacks: -5.0, ..base.clone() }),
        p("Vivid", LookParams { tone: ToneProfile::Rich, saturation: 18.0, blacks: -10.0, ..base.clone() }),
        p(
            "Punchy Chrome",
            LookParams { tone: ToneProfile::Rich, contrast: 15.0, saturation: 25.0, hue: -4.0, blacks: -12.0, highlights: -8.0, ..base.clone() },
        ),
        // ── stylised ──
        p(
            "Cinematic Teal",
            LookParams {
                temperature: -4.0,
                saturation: -6.0,
                contrast: 6.0,
                curves: Curves {
                    // teal shadows, warm highlights
                    r: curve(&[(0.0, 0.0), (0.25, 0.21), (0.75, 0.78), (1.0, 1.0)]),
                    b: curve(&[(0.0, 0.03), (0.25, 0.29), (0.75, 0.72), (1.0, 1.0)]),
                    ..Curves::default()
                },
                ..base.clone()
            },
        ),
        // ── black & white ──
        p(
            "B&W Soft",
            LookParams { film: FilmType::BwNegative, tone: ToneProfile::Soft, contrast: -10.0, shadows: 10.0, ..base.clone() },
        ),
        p("B&W Classic", LookParams { film: FilmType::BwNegative, tone: ToneProfile::Standard, ..base.clone() }),
        p(
            "B&W Warm Tone",
            LookParams { film: FilmType::BwNegative, tone: ToneProfile::Standard, temperature: 14.0, tint: 3.0, ..base.clone() },
        ),
        p(
            "B&W Hard",
            LookParams { film: FilmType::BwNegative, tone: ToneProfile::Rich, contrast: 25.0, blacks: -15.0, ..base },
        ),
    ]
}
