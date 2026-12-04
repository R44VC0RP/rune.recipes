//! The page's tokens: one ground, one ink at two strengths, a hairline and an underline, in light
//! and dark; one family (Inter) at two weights. `web/index.html`'s CSS repeats these numbers for the
//! static page, so keep the two in step.

use rune::{Color, TextStyle};

#[derive(Clone, Copy)]
pub struct Ink {
    pub bg: Color,
    pub text: Color,
    pub text2: Color,
    pub line: Color,
    pub underline: Color,
    /// The filled button's ground while hovered.
    pub button_hover: Color,
}

fn hex(s: &str) -> Color {
    rune::color::hex(s).unwrap_or(Color::BLACK)
}

pub fn ink(dark: bool) -> Ink {
    if dark {
        Ink { bg: hex("#111112"), text: hex("#ececec"), text2: hex("#9b9ca0"), line: hex("#262628"), underline: hex("#4b4c50"), button_hover: hex("#d4d4d4") }
    } else {
        Ink { bg: hex("#fbfbfa"), text: hex("#1b1c1d"), text2: hex("#68696d"), line: hex("#e4e4e1"), underline: hex("#c4c4c1"), button_hover: hex("#3b3c3e") }
    }
}

/// The site's name and each app's.
pub const NAME: TextStyle = TextStyle::new(18.0, 500.0).lh(28.0);
/// The header's sentence and each app's tagline.
pub const LEAD: TextStyle = TextStyle::new(18.0, 400.0).lh(28.0);
/// A tagline on a phone, a step under the app's name.
pub const LEAD_PHONE: TextStyle = TextStyle::new(16.0, 400.0).lh(24.0);
pub const BODY: TextStyle = TextStyle::new(15.0, 400.0).lh(24.0);
pub const LINK: TextStyle = TextStyle::new(15.0, 500.0).lh(24.0);
pub const SMALL: TextStyle = TextStyle::new(14.0, 400.0).lh(22.0);

/// The content's width, gutters aside.
pub const CONTENT: f32 = 940.0;
/// The names' column, and the gap after it, from `WIDE` up.
pub const LABEL: f32 = 200.0;
pub const GAP: f32 = 40.0;
/// Text stops at this width; screenshots take the whole column.
pub const MEASURE: f32 = 640.0;
pub const RADIUS: f32 = 8.0;
/// The author's picture in the header: as tall as the name's line.
pub const PORTRAIT: f32 = 28.0;
/// The picture's corner radius, per point of its side: a soft square at every size.
pub const PICTURE_RADIUS: f32 = 0.25;
/// An app's icon beside its name, as big as the picture beside the site's.
pub const ICON: f32 = 28.0;

/// The page's widths: under 560 a phone's (smaller gutters), from 768 two columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bp {
    Phone,
    Narrow,
    Wide,
}

impl Bp {
    pub const WIDE: f32 = 768.0;
    pub const ROOMY: f32 = 560.0;

    pub fn of(width: f32) -> Bp {
        if width >= Self::WIDE {
            Bp::Wide
        } else if width >= Self::ROOMY {
            Bp::Narrow
        } else {
            Bp::Phone
        }
    }
    pub fn wide(self) -> bool {
        self == Bp::Wide
    }
    pub fn gutter(self) -> f32 {
        if self == Bp::Phone { 20.0 } else { 24.0 }
    }
}