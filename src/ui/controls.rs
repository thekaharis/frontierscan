//! Slider definitions: which parameter each slider edits, its range and how
//! its value is shown.

use crate::engine::params::LookParams;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SliderId {
    Exposure,
    Brightness,
    Contrast,
    Highlights,
    Shadows,
    Whites,
    Blacks,
    Temperature,
    Tint,
    Hue,
    Saturation,
    AutoColor,
    ClipBlack,
    ClipWhite,
    JpegQuality,
    /// Fine straighten (lives on `EditParams`, handled by the app).
    Angle,
}

pub struct SliderSpec {
    pub label: &'static str,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    /// Drag step for fine control.
    pub step: f32,
    pub bipolar: bool,
    /// Track gradient for colour sliders (left, right) as 0xRRGGBB.
    pub gradient: Option<(u32, u32)>,
}

impl SliderId {
    pub const LIGHT: [SliderId; 7] = [
        SliderId::Exposure,
        SliderId::Brightness,
        SliderId::Contrast,
        SliderId::Highlights,
        SliderId::Shadows,
        SliderId::Whites,
        SliderId::Blacks,
    ];
    pub const COLOR: [SliderId; 4] = [SliderId::Temperature, SliderId::Tint, SliderId::Hue, SliderId::Saturation];

    pub fn spec(self) -> SliderSpec {
        let b = |label, min, max, step| SliderSpec { label, min, max, default: 0.0, step, bipolar: true, gradient: None };
        match self {
            SliderId::Exposure => b("Exposure", -3.0, 3.0, 0.01),
            SliderId::Brightness => b("Brightness", -100.0, 100.0, 1.0),
            SliderId::Contrast => b("Contrast", -100.0, 100.0, 1.0),
            SliderId::Highlights => b("Highlights", -100.0, 100.0, 1.0),
            SliderId::Shadows => b("Shadows", -100.0, 100.0, 1.0),
            SliderId::Whites => b("Whites", -100.0, 100.0, 1.0),
            SliderId::Blacks => b("Blacks", -100.0, 100.0, 1.0),
            SliderId::Temperature => SliderSpec { gradient: Some((0x4f86d9, 0xe0a640)), ..b("Temperature", -100.0, 100.0, 1.0) },
            SliderId::Tint => SliderSpec { gradient: Some((0x4fb45a, 0xc95bc0)), ..b("Tint", -100.0, 100.0, 1.0) },
            SliderId::Hue => SliderSpec { gradient: Some((0xd65c8f, 0x56b8c9)), ..b("Hue", -100.0, 100.0, 1.0) },
            SliderId::Saturation => SliderSpec { gradient: Some((0x7d7d7d, 0xe0584a)), ..b("Saturation", -100.0, 100.0, 1.0) },
            SliderId::AutoColor => SliderSpec {
                label: "Auto color",
                min: 0.0,
                max: 100.0,
                default: 100.0,
                step: 1.0,
                bipolar: false,
                gradient: None,
            },
            SliderId::ClipBlack => SliderSpec {
                label: "Black clip %",
                min: 0.0,
                max: 5.0,
                default: 0.3,
                step: 0.01,
                bipolar: false,
                gradient: None,
            },
            SliderId::ClipWhite => SliderSpec {
                label: "White clip %",
                min: 0.0,
                max: 5.0,
                default: 0.4,
                step: 0.01,
                bipolar: false,
                gradient: None,
            },
            SliderId::Angle => SliderSpec {
                label: "Straighten",
                min: -45.0,
                max: 45.0,
                default: 0.0,
                step: 0.05,
                bipolar: true,
                gradient: None,
            },
            SliderId::JpegQuality => SliderSpec {
                label: "JPEG quality",
                min: 50.0,
                max: 100.0,
                default: 95.0,
                step: 1.0,
                bipolar: false,
                gradient: None,
            },
        }
    }

    pub fn key(self) -> String {
        format!("slider-{:?}", self)
    }

    /// Does changing this slider invalidate the density analysis?
    pub fn affects_analysis(self) -> bool {
        matches!(self, SliderId::ClipBlack | SliderId::ClipWhite)
    }

    pub fn get(self, l: &LookParams) -> f32 {
        match self {
            SliderId::Exposure => l.exposure,
            SliderId::Brightness => l.brightness,
            SliderId::Contrast => l.contrast,
            SliderId::Highlights => l.highlights,
            SliderId::Shadows => l.shadows,
            SliderId::Whites => l.whites,
            SliderId::Blacks => l.blacks,
            SliderId::Temperature => l.temperature,
            SliderId::Tint => l.tint,
            SliderId::Hue => l.hue,
            SliderId::Saturation => l.saturation,
            SliderId::AutoColor => l.auto_color,
            SliderId::ClipBlack => l.clip_black,
            SliderId::ClipWhite => l.clip_white,
            SliderId::JpegQuality | SliderId::Angle => 0.0,
        }
    }

    pub fn set(self, l: &mut LookParams, v: f32) {
        let s = self.spec();
        let v = v.clamp(s.min, s.max);
        match self {
            SliderId::Exposure => l.exposure = v,
            SliderId::Brightness => l.brightness = v,
            SliderId::Contrast => l.contrast = v,
            SliderId::Highlights => l.highlights = v,
            SliderId::Shadows => l.shadows = v,
            SliderId::Whites => l.whites = v,
            SliderId::Blacks => l.blacks = v,
            SliderId::Temperature => l.temperature = v,
            SliderId::Tint => l.tint = v,
            SliderId::Hue => l.hue = v,
            SliderId::Saturation => l.saturation = v,
            SliderId::AutoColor => l.auto_color = v,
            SliderId::ClipBlack => l.clip_black = v,
            SliderId::ClipWhite => l.clip_white = v,
            SliderId::JpegQuality | SliderId::Angle => {}
        }
    }

    pub fn format(self, v: f32) -> String {
        match self {
            SliderId::Exposure => format!("{:+.2}", v),
            SliderId::ClipBlack | SliderId::ClipWhite => format!("{:.2}", v),
            SliderId::Angle => {
                if v.abs() < 0.005 {
                    "0°".into()
                } else {
                    format!("{:+.2}°", v)
                }
            }
            SliderId::AutoColor | SliderId::JpegQuality => format!("{:.0}", v),
            _ => {
                if v.round() == 0.0 {
                    "0".into()
                } else {
                    format!("{:+.0}", v)
                }
            }
        }
    }
}
