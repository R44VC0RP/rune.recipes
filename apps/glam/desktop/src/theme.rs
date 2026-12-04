//! The app's face: rune-kit's neutral design system with an amber working accent drawn from
//! Rune's own accent token set. No new component language.

use std::sync::OnceLock;

use rune::theme::{srgb_decode, srgb_encode};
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
        as_in_0_2_0(&mut k);
        k
    };
    if dark { DARK.get_or_init(load) } else { LIGHT.get_or_init(load) }
}

/// Glam 0.2.0's translucent fills, states, tracks and outlines. 0.2.0 ran on Rune 6b4c402,
/// which blended translucent colours in linear light; Rune now blends them in sRGB, as a browser
/// does, which draws them darker in light and dimmer in dark. Text and solid fills already match
/// 0.2.0, so only these are re-solved: each so that, blended in sRGB over the two surfaces Glam
/// draws it on (the page and the card), it lands where 0.2.0 drew it.
///
/// Box borders only in dark. Rune now draws a box's border over the box's own fill, where
/// 6b4c402 drew it over what was behind the box. In light, a white box's border on the page then
/// already lands within a few levels of 0.2.0 as Rune draws it, and one colour can't also give
/// the lighter lines inside cards, so light borders stay as they are. In dark the page and the
/// card are close enough that the fit holds for both. The kit's rings are drawn outside the box,
/// over what is behind it, so they are re-solved in both.
fn as_in_0_2_0(k: &mut Kit) {
    let surfaces = [k.c.page, k.c.bg_base];
    let fit = |c: Color| as_linear_blend(c, surfaces);
    let c = &mut k.c;
    for token in [
        // Selection fills and selected rows, chips, the slider rail and the switch track.
        &mut c.layer_03,
        // Info notes and the kit's tracks.
        &mut c.layer_02,
        &mut c.surface_base,
        &mut c.surface_weak,
        &mut c.surface_disabled,
        // Hover and pressed.
        &mut c.hover,
        &mut c.pressed,
        &mut c.surface_hover,
        &mut c.surface_raised_hover,
    ] {
        *token = fit(*token);
    }
    if k.dark {
        // Box borders: card outlines and dividers, field, toast and segmented outlines.
        for token in [
            &mut c.border_muted,
            &mut c.border_strong,
            &mut c.border_weak,
            &mut c.border_disabled,
            &mut c.border_base,
            &mut c.border_hover,
            &mut c.std_border,
        ] {
            *token = fit(*token);
        }
    }
    // The kit's rings (button and menu outlines) are the theme's card border.
    let ring = tok::theme(k.dark).card_border;
    let e = &mut k.elevation;
    for layers in [&mut e.raised, &mut e.floating, &mut e.overlay, &mut e.button_neutral] {
        for shadow in layers.iter_mut().filter(|shadow| shadow.blur == 0.0 && shadow.color == ring) {
            shadow.color = fit(shadow.color);
        }
    }
}

/// The colour that, blended in sRGB over each of `surfaces`, gives what `c` gave blended in
/// linear light. One translucent colour can't match two surfaces exactly in every channel: its
/// alpha is the luminance-weighted least-squares fit (as `rune::theme::srgb_equivalent`'s is for
/// one surface) and each channel the least-squares colour for that alpha.
fn as_linear_blend(c: Color, surfaces: [Color; 2]) -> Color {
    if c.a <= 0.0 || c.a >= 1.0 {
        return c;
    }
    let rgb = |x: Color| [x.r, x.g, x.b];
    let under = surfaces.map(|surface| rgb(surface).map(srgb_encode));
    // What 0.2.0 drew over each surface (source-over in linear light), encoded.
    let target = surfaces.map(|surface| {
        let (top, base) = (rgb(c), rgb(surface));
        [0, 1, 2].map(|i| srgb_encode(c.a * top[i] + (1.0 - c.a) * base[i]))
    });
    let w = [0.2126, 0.7152, 0.0722];
    let (mut num, mut den) = (0.0, 0.0);
    for i in 0..3 {
        let apart = under[0][i] - under[1][i];
        num += w[i] * (target[0][i] - target[1][i]) * apart;
        den += w[i] * apart * apart;
    }
    // How much of the surface shows through: 1 - alpha.
    let through = if den > 1e-9 { (num / den).clamp(0.0, 0.999) } else { 1.0 - c.a };
    let a = 1.0 - through;
    let channel = |i: usize| {
        let sum = (target[0][i] - through * under[0][i]) + (target[1][i] - through * under[1][i]);
        srgb_decode((sum / (2.0 * a)).clamp(0.0, 1.0))
    };
    Color { r: channel(0), g: channel(1), b: channel(2), a }
}

/// Ink on the flat accent primary action. rune-kit's Submit variant paints a sheen, which this
/// product's visual rules leave out.
pub fn primary_ink(k: &Kit) -> Color {
    if k.dark { Color::BLACK.alpha(0.86) } else { Color::WHITE }
}
