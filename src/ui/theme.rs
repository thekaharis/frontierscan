//! Colour tokens. A near-black, low-contrast chrome so the photograph is the
//! brightest thing on screen, with one warm accent borrowed from the orange
//! film mask.

use gpui::{rgb, rgba, Hsla, Rgba};

pub fn bg() -> Rgba {
    rgb(0x0c0d0f)
}
pub fn viewer_bg() -> Rgba {
    rgb(0x111214)
}
pub fn panel() -> Rgba {
    rgb(0x151619)
}
pub fn panel_raised() -> Rgba {
    rgb(0x1c1d21)
}
pub fn hover() -> Rgba {
    rgb(0x24262b)
}
pub fn border() -> Rgba {
    rgb(0x222428)
}
pub fn track() -> Rgba {
    rgb(0x2c2e34)
}
pub fn text() -> Rgba {
    rgb(0xe8e6e3)
}
pub fn text_muted() -> Rgba {
    rgb(0x8b8e96)
}
pub fn text_faint() -> Rgba {
    rgb(0x5c5f66)
}
pub fn accent() -> Rgba {
    rgb(0xf0a35e)
}
pub fn accent_soft() -> Rgba {
    rgba(0xf0a35e33)
}
/// Selected text background.
pub fn selection() -> Hsla {
    let mut c: Hsla = accent().into();
    c.a = 0.32;
    c
}

pub fn danger() -> Rgba {
    rgb(0xe5675f)
}
pub fn white_a(a: f32) -> Hsla {
    let mut c: Hsla = rgb(0xffffff).into();
    c.a = a;
    c
}
pub fn black_a(a: f32) -> Hsla {
    let mut c: Hsla = rgb(0x000000).into();
    c.a = a;
    c
}

// ───────────────────────────── platform ─────────────────────────────

/// UI typeface.
pub const FONT: &str = if cfg!(target_os = "macos") {
    ".SystemUIFont"
} else if cfg!(target_os = "windows") {
    "Segoe UI"
} else {
    "Noto Sans"
};

/// The shortcut modifier as written in UI text ("⌘S" / "Ctrl+S").
pub const MOD: &str = if cfg!(target_os = "macos") { "\u{2318}" } else { "Ctrl+" };

/// Left inset of the top bar: room for the macOS traffic lights.
pub const TOPBAR_INSET: f32 = if cfg!(target_os = "macos") { 84.0 } else { 12.0 };
