//! Draws the demo take's pictures (`assets/demo/*.png`) headless at 2×: the Notes and Terminal
//! windows in each state the take shows, and the menu bar's text. `src/demo.rs` lays them over a
//! desktop and draws the windows' corners and shadows, their buttons, the pointer, the clicks and
//! the typing itself. `scripts/demo-sprites.sh` runs it once a picture; the PNGs are committed.

#[path = "../src/demo/layout.rs"]
#[allow(dead_code)]
mod layout;

use layout::*;
use rune::{AppSpec, Color, Cx, El, TextStyle, el, row, text};

#[derive(Clone, Copy)]
enum Sprite {
    /// The checklist, with every row ticked or only the first `DONE`.
    Notes { all: bool },
    /// 0: the prompt, 1: the command typed, 2: its output and the next prompt.
    Terminal { stage: u8 },
    /// White on black: the take uses it as the menu bar's ink.
    Menu { terminal: bool },
}

struct Demo {
    sprite: Sprite,
}

fn hex(s: &str) -> Color {
    rune::color::hex(s).unwrap_or(Color::WHITE)
}

const INK: &str = "#1d1d1f";
const MUTED: &str = "#8e8e93";
const BAR: &str = "#ececec";

fn title_bar(w: f32, title: &str) -> El {
    el().absolute(0.0, 0.0).w(w).h(TITLE_H).fill(hex(BAR))
        .child(row().absolute(0.0, 0.0).w(w).h(TITLE_H).center()
            .child(text(title.to_string()).font(TextStyle::new(13.0, 600.0)).color(hex("#4d4d50"))))
        .child(el().absolute(0.0, TITLE_H - 1.0).w(w).h(1.0).fill(hex("#d4d4d6")))
}

/// A stroke from `a` to `b`, `width` thick with round ends.
fn stroke(a: (f32, f32), b: (f32, f32), width: f32, color: Color) -> El {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = (dx * dx + dy * dy).sqrt() + width;
    let (mx, my) = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    el().absolute(mx - len / 2.0, my - width / 2.0).w(len).h(width).radius(width / 2.0).fill(color).rotate(dy.atan2(dx))
}

fn tick_box(done: bool) -> El {
    let b = el().size(CHECK, CHECK).radius(CHECK / 2.0);
    if !done {
        return b.border(1.5, hex("#b9b9be"));
    }
    let white = Color::WHITE;
    b.fill(hex("#f2a93b"))
        .child(stroke((4.4, 8.4), (7.0, 11.0), 1.8, white))
        .child(stroke((7.0, 11.0), (11.8, 5.4), 1.8, white))
}

fn notes(all: bool) -> El {
    let [_, _, w, h] = NOTES;
    let mut root = el().w(w).h(h).fill(Color::WHITE)
        .child(row().absolute(0.0, TITLE_H + 12.0).w(w).h(16.0).center()
            .child(text(NOTE_DATE).font(TextStyle::new(11.0, 400.0)).color(hex(MUTED))))
        .child(text(NOTE_TITLE).font(TextStyle::new(22.0, 650.0)).color(hex(INK)).absolute(NOTE_PAD, TITLE_H + 42.0));
    for (i, item) in ITEMS.iter().enumerate() {
        let done = all || i < DONE;
        let y = row_top(i);
        root = root
            .child(tick_box(done).absolute(CHECK_X, y + (ROW_H - CHECK) / 2.0))
            .child(text(item.to_string()).font(TextStyle::new(14.0, 400.0)).color(hex(if done { MUTED } else { INK }))
                .absolute(CHECK_X + CHECK + 10.0, y + 6.0));
    }
    root.child(text(NOTE_FOOT).font(TextStyle::new(14.0, 400.0)).color(hex(INK)).absolute(NOTE_PAD, row_top(ITEMS.len()) + 16.0))
        .child(title_bar(w, ""))
}

fn terminal(stage: u8) -> El {
    let [_, _, w, h] = TERMINAL;
    let mono = TextStyle::new(MONO, 400.0).mono();
    let mut root = el().w(w).h(h).fill(Color::WHITE);
    for (i, line) in LINES.iter().enumerate() {
        let line = match (i, stage) {
            (i, 0 | 1) if i > TYPED_LINE => continue,
            (TYPED_LINE, 1 | 2) => format!("{PROMPT}{TYPED}"),
            _ => line.to_string(),
        };
        root = root.child(text(line).font(mono).color(hex(INK)).absolute(TERM_PAD, line_top(i)));
    }
    root.child(title_bar(w, TERM_TITLE))
}

fn menu(terminal: bool) -> El {
    let items: &[&str] = if terminal { &MENUS_TERMINAL } else { &MENUS_NOTES };
    let mut left = row().absolute(20.0, 0.0).h(MENU_H).gap(22.0).center_y();
    for (i, item) in items.iter().enumerate() {
        left = left.child(text(item.to_string()).font(TextStyle::new(13.0, if i == 0 { 700.0 } else { 500.0 })).color(Color::WHITE));
    }
    el().w(DESKTOP.0).h(MENU_H).fill(Color::BLACK)
        .child(left)
        .child(row().absolute(CLOCK_X, 0.0).h(MENU_H).center_y()
            .child(text(CLOCK).font(TextStyle::new(13.0, 500.0)).color(Color::WHITE)))
}

fn view(s: &Demo, _: &mut Cx<Demo>) -> El {
    match s.sprite {
        Sprite::Notes { all } => notes(all),
        Sprite::Terminal { stage } => terminal(stage),
        Sprite::Menu { terminal } => menu(terminal),
    }
}

/// The faces the pictures are set in, from `CLIP_DEMO_FONTS` (Rune's `crates/rune/assets`).
fn fonts() -> &'static [&'static [u8]] {
    let dir = std::path::PathBuf::from(std::env::var_os("CLIP_DEMO_FONTS").expect("CLIP_DEMO_FONTS: Rune's crates/rune/assets"));
    let faces: Vec<&'static [u8]> = ["Inter-Regular.ttf", "Inter-Medium.ttf", "Inter-SemiBold.ttf", "IBMPlexMono-Regular.ttf"]
        .iter()
        .map(|f| &*Box::leak(std::fs::read(dir.join(f)).unwrap_or_else(|e| panic!("{f}: {e}")).into_boxed_slice()))
        .collect();
    Box::leak(faces.into_boxed_slice())
}

fn main() {
    // `--sizes`: each picture's size in points, for the script's `--size`s.
    if std::env::args().any(|a| a == "--sizes") {
        let size = |r: [f32; 4]| format!("{}x{}", r[2], r[3]);
        println!("{} {} {}x{}", size(NOTES), size(TERMINAL), DESKTOP.0, MENU_H);
        return;
    }
    let spec = AppSpec {
        fonts: fonts(),
        families: ("Inter", "IBM Plex Mono"),
        scenes: &[
            ("notes-0", |s: &mut Demo| s.sprite = Sprite::Notes { all: false }),
            ("notes-1", |s: &mut Demo| s.sprite = Sprite::Notes { all: true }),
            ("terminal-0", |s: &mut Demo| s.sprite = Sprite::Terminal { stage: 0 }),
            ("terminal-1", |s: &mut Demo| s.sprite = Sprite::Terminal { stage: 1 }),
            ("terminal-2", |s: &mut Demo| s.sprite = Sprite::Terminal { stage: 2 }),
            ("menu-notes", |s: &mut Demo| s.sprite = Sprite::Menu { terminal: false }),
            ("menu-terminal", |s: &mut Demo| s.sprite = Sprite::Menu { terminal: true }),
        ],
        ..AppSpec::new("Clip demo sprites", (NOTES[2], NOTES[3]), || Demo { sprite: Sprite::Notes { all: false } }, view)
    };
    rune::App::new(spec).color_scheme(rune::ColorScheme::Light).run();
}