//! Appearance: theme (dark, light, translucent, glass, frost, auto) and accent colour.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use crate::gfx::C;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Theme { Auto, Dark, Light, Translucent, Glass, Frost }

pub const THEMES: [(Theme, &str); 6] = [
    (Theme::Auto, "Auto"), (Theme::Dark, "Dark"), (Theme::Light, "Light"),
    (Theme::Translucent, "Translucent"), (Theme::Glass, "Glass"), (Theme::Frost, "Frost"),
];

pub const ACCENTS: [(&str, C); 6] = [
    ("Blue", C::rgb(10, 132, 255)), ("Purple", C::rgb(191, 90, 242)), ("Pink", C::rgb(255, 55, 95)),
    ("Orange", C::rgb(255, 149, 0)), ("Green", C::rgb(48, 209, 88)), ("Graphite", C::rgb(142, 142, 147)),
];

static THEME: AtomicU8 = AtomicU8::new(1); // Dark
static ACCENT: AtomicU8 = AtomicU8::new(0);
/// Windows' own app mode, for Auto.
pub static SYSTEM_DARK: AtomicBool = AtomicBool::new(true);

pub fn set_theme(t: Theme) { THEME.store(THEMES.iter().position(|(x, _)| *x == t).unwrap_or(1) as u8, Ordering::Relaxed); }
pub fn chosen() -> Theme { THEMES.get(THEME.load(Ordering::Relaxed) as usize).map(|t| t.0).unwrap_or(Theme::Dark) }
pub fn set_accent(i: usize) { ACCENT.store(i.min(ACCENTS.len() - 1) as u8, Ordering::Relaxed); }
pub fn accent_index() -> usize { ACCENT.load(Ordering::Relaxed) as usize }

pub fn by_name(s: &str) -> Option<Theme> { THEMES.iter().find(|(_, n)| n.eq_ignore_ascii_case(s)).map(|t| t.0) }
pub fn name(t: Theme) -> &'static str { THEMES.iter().find(|(x, _)| *x == t).map(|t| t.1).unwrap_or("Dark") }

/// The theme actually drawn (Auto resolved).
pub fn current() -> Theme {
    match chosen() {
        Theme::Auto => if SYSTEM_DARK.load(Ordering::Relaxed) { Theme::Dark } else { Theme::Light },
        t => t,
    }
}

pub fn is_light() -> bool { matches!(current(), Theme::Light | Theme::Frost) }
pub fn needs_blur() -> bool { matches!(current(), Theme::Glass | Theme::Frost) }

/// Main text / icon colour.
pub fn ink() -> C { if is_light() { C::rgb(29, 29, 31) } else { C(1.0, 1.0, 1.0, 1.0) } }
/// The opposite of ink (text on an ink-coloured button).
pub fn ground() -> C { if is_light() { C::rgb(250, 250, 252) } else { C(0.0, 0.0, 0.0, 1.0) } }
pub fn grey() -> C { if is_light() { C::rgb(108, 108, 114) } else { C::rgb(152, 152, 159) } }
pub fn grey2() -> C { if is_light() { C::rgb(158, 158, 164) } else { C::rgb(99, 99, 102) } }
pub fn fill() -> C { if is_light() { C(0.0, 0.0, 0.0, 0.055) } else { C(1.0, 1.0, 1.0, 0.07) } }
pub fn accent() -> C { ACCENTS[accent_index().min(ACCENTS.len() - 1)].1 }

/// Fill of the notch itself.
pub fn notch_fill() -> C {
    match current() {
        Theme::Light => C::rgb(246, 246, 248),
        Theme::Translucent => C(0.0, 0.0, 0.0, 0.70),
        Theme::Glass => C(0.06, 0.06, 0.07, 0.55),
        Theme::Frost => C(0.97, 0.97, 0.98, 0.78),
        _ => C(0.0, 0.0, 0.0, 1.0),
    }
}

/// Hairline around the notch (none for the solid dark notch, which should read as a cut-out).
pub fn notch_border() -> Option<C> {
    match current() {
        Theme::Light => Some(C(0.0, 0.0, 0.0, 0.10)),
        Theme::Translucent => Some(C(1.0, 1.0, 1.0, 0.10)),
        Theme::Glass => Some(C(1.0, 1.0, 1.0, 0.16)),
        Theme::Frost => Some(C(1.0, 1.0, 1.0, 0.60)),
        _ => None,
    }
}

/// Acrylic tint for the blur window (AABBGGRR).
pub fn blur_tint() -> u32 {
    match current() { Theme::Frost => 0x50F2F2F2, _ => 0x40101010 }
}
