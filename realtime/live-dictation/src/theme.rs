//! Colours, type and motion shared by the settings window and the overlay.

use std::borrow::Cow;

use gpui::{App, Rgba, rgb};

/// Golos Text, bundled under the OFL (see `assets/fonts/OFL.txt`).
pub const FONT: &str = "Golos Text";

/// The one accent: the recording colour of the icon.
pub const CORAL: u32 = 0xff6b57;
/// Text and marks on a coral surface.
pub const ON_CORAL: u32 = 0x1a0b08;

pub fn load_fonts(cx: &App) {
    let fonts = [
        include_bytes!("../assets/fonts/GolosText-Regular.ttf").as_slice(),
        include_bytes!("../assets/fonts/GolosText-Medium.ttf").as_slice(),
        include_bytes!("../assets/fonts/GolosText-SemiBold.ttf").as_slice(),
        include_bytes!("../assets/fonts/GolosText-Bold.ttf").as_slice(),
    ];
    let fonts = fonts.into_iter().map(Cow::Borrowed).collect();
    if let Err(error) = cx.text_system().add_fonts(fonts) {
        log::warn!("bundled fonts: {error:#}");
    }
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub base: Rgba,
    pub surface: Rgba,
    /// Controls on a surface.
    pub raised: Rgba,
    pub text: Rgba,
    pub muted: Rgba,
    pub coral: Rgba,
    pub on_coral: Rgba,
    /// Coral dark or light enough to be read as text, also the focus ring.
    pub accent_text: Rgba,
}

pub fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            dark,
            base: rgb(0x0f1115),
            surface: rgb(0x181b21),
            raised: rgb(0x21252d),
            text: rgb(0xf3f1ec),
            muted: rgb(0x9a9da6),
            coral: rgb(CORAL),
            on_coral: rgb(ON_CORAL),
            accent_text: rgb(0xff8b7a),
        }
    } else {
        Palette {
            dark,
            base: rgb(0xf5f2ec),
            surface: rgb(0xffffff),
            raised: rgb(0xefebe4),
            text: rgb(0x1b1d22),
            muted: rgb(0x5c5f68),
            coral: rgb(CORAL),
            on_coral: rgb(ON_CORAL),
            accent_text: rgb(0xb23421),
        }
    }
}

pub fn faded(color: Rgba, alpha: f32) -> Rgba {
    Rgba {
        a: color.a * alpha,
        ..color
    }
}

/// How fast motion is: 1 is normal, 0 none. Follows the KDE animation speed
/// setting; `KWISPR_LIVE_MOTION=reduce` turns it off for this process.
pub fn motion() -> f32 {
    if std::env::var("KWISPR_LIVE_MOTION").is_ok_and(|v| v == "reduce") {
        return 0.;
    }
    let globals = crate::config::config_home().join("kdeglobals");
    std::fs::read_to_string(globals)
        .ok()
        .and_then(|text| animation_factor(&text))
        .unwrap_or(1.)
}

fn animation_factor(kdeglobals: &str) -> Option<f32> {
    let mut in_kde = false;
    for line in kdeglobals.lines().map(str::trim) {
        if line.starts_with('[') {
            in_kde = line == "[KDE]";
        } else if in_kde && let Some(value) = line.strip_prefix("AnimationDurationFactor=") {
            return value.parse::<f32>().ok().map(|f| f.clamp(0., 4.));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast(a: Rgba, b: Rgba) -> f32 {
        let luminance = |c: Rgba| {
            let linear = |v: f32| {
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
        };
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn text_is_readable_on_every_surface() {
        for p in [palette(true), palette(false)] {
            for background in [p.base, p.surface, p.raised] {
                for color in [p.text, p.muted, p.accent_text] {
                    assert!(contrast(color, background) >= 4.5, "dark {}", p.dark);
                }
            }
            assert!(contrast(p.on_coral, p.coral) >= 4.5);
        }
    }

    #[test]
    fn kde_animation_speed_is_read() {
        let text = "[General]\nAnimationDurationFactor=9\n[KDE]\nAnimationDurationFactor=0.5\n";
        assert_eq!(animation_factor(text), Some(0.5));
        assert_eq!(animation_factor("[KDE]\nx=1\n"), None);
    }
}
