//! Where everything in the demo take sits: a pretend 960 × 600 pt desktop recorded at 2×, with
//! a Notes window and a Terminal window. Shared by the take (`src/demo.rs`) and the sprite
//! generator (`examples/demo_sprites.rs`), so the rows, lines and characters it draws land where
//! the take puts its cursor, ticks and typing. Points throughout; rects are x, y, w, h.

/// Pixels a point: the take is a Retina recording.
pub const SCALE: f32 = 2.0;
pub const DESKTOP: (f32, f32) = (960.0, 600.0);
pub const MENU_H: f32 = 24.0;
pub const TITLE_H: f32 = 28.0;
pub const RADIUS: f32 = 10.0;

pub const NOTES: [f32; 4] = [56.0, 72.0, 404.0, 420.0];
pub const TERMINAL: [f32; 4] = [496.0, 132.0, 416.0, 376.0];

/// The Notes window: a checklist, from its top-left corner.
pub const NOTE_PAD: f32 = 24.0;
pub const NOTE_TITLE: &str = "Launch checklist";
pub const NOTE_DATE: &str = "December 4, 2026 at 9:38 AM";
pub const ROW0: f32 = TITLE_H + 88.0;
pub const ROW_H: f32 = 30.0;
/// The tick box's side, and its left edge.
pub const CHECK: f32 = 16.0;
pub const CHECK_X: f32 = NOTE_PAD;
pub const ITEMS: [&str; 5] = [
    "Record the onboarding flow",
    "Trim the intro to 20 seconds",
    "Crop to 16:9 for the changelog",
    "Export a GIF for the README",
    "Send the clip to Maya",
];
/// Ticked before the take starts.
pub const DONE: usize = 2;
pub const NOTE_FOOT: &str = "Ships Thursday, after the design review.";

/// The Terminal window, from its top-left corner: IBM Plex Mono, whose every character is
/// 0.6 em wide, so a typed character's cell is known.
pub const TERM_TITLE: &str = "onboarding — -zsh — 54×19";
pub const TERM_PAD: f32 = 12.0;
pub const MONO: f32 = 12.0;
pub const ADVANCE: f32 = MONO * 0.6;
pub const LINE_H: f32 = 17.0;
pub const PROMPT: &str = "~/onboarding % ";
/// What's typed after the prompt on line `TYPED_LINE`, then Return prints the lines after it.
pub const TYPED: &str = "git commit -am \"Trim the intro\"";
pub const TYPED_LINE: usize = 4;
pub const LINES: [&str; 8] = [
    "Last login: Fri Dec  4 09:31:07 on ttys002",
    "~/onboarding % git status --short",
    " M src/intro.rs",
    " M src/steps.rs",
    PROMPT,
    "[main 4f2c9e1] Trim the intro",
    " 2 files changed, 14 insertions(+), 6 deletions(-)",
    PROMPT,
];

/// The menu bar: the front app's menus at the left, Clip's recording dot and the clock at the
/// right.
pub const MENUS_NOTES: [&str; 7] = ["Notes", "File", "Edit", "Format", "View", "Window", "Help"];
pub const MENUS_TERMINAL: [&str; 6] = ["Terminal", "Shell", "Edit", "View", "Window", "Help"];
pub const CLOCK: &str = "Fri Dec 4  9:41 AM";
pub const CLOCK_X: f32 = 826.0;
/// Clip's menu bar icon (`assets/menubar-recording@2x.png`, 18 pt), left of the clock.
pub const ICON_X: f32 = 798.0;

/// A checklist row's top, in the window.
pub fn row_top(i: usize) -> f32 {
    ROW0 + i as f32 * ROW_H
}

/// A terminal line's top, in the window.
pub fn line_top(i: usize) -> f32 {
    TITLE_H + TERM_PAD + i as f32 * LINE_H
}