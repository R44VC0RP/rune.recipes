//! The app's face: rune-kit's neutral design system with an amber working accent drawn from
//! Rune's own accent token set. No new component language.

use std::sync::OnceLock;

use rune::{Color, oklch, tok};
use rune_kit::Kit;

pub fn accent(dark: bool) -> Color {
    tok::accent(3, dark)
}

pub fn kit(dark: bool) -> &'static Kit {
    static DARK: OnceLock<Kit> = OnceLock::new();
    static LIGHT: OnceLock<Kit> = OnceLock::new();
    let load = || {
        let mut k = Kit::neutral(dark);
        let a = accent(dark);
        k.c.bg_accent = a;
        k.c.text_accent = a;
        k.c.icon_accent = a;
        k.c.border_focus = a;
        k.c.border_active = a;
        if !dark {
            // The neutral light kit solves faint text too close to white for a 11–12 pt caption.
            k.c.text_faint = k.c.text_muted;
            k.c.icon_faint = k.c.icon_muted;
            k.c.text_weak = k.c.text_muted;
            // rune-kit's light switch-off track is the indicator token (white); use a
            // neutral grey so an off switch reads as a control, not empty space.
            k.c.layer_04 = oklch(0.74, 0.006, 265.0);
        }
        k
    };
    if dark { DARK.get_or_init(load) } else { LIGHT.get_or_init(load) }
}

/// Ink on the flat accent primary action. rune-kit's Submit variant paints a sheen, which this
/// product's visual rules leave out.
pub fn primary_ink(k: &Kit) -> Color {
    if k.dark { Color::BLACK.alpha(0.86) } else { Color::WHITE }
}
