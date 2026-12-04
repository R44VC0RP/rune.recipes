//! The demo take: a made-up recording the browser build (`web.rs`) and the headless scenes open
//! in the review, drawn frame by frame here rather than decoded from a movie. It is a pretend
//! desktop at 2× (`demo/layout.rs`): a Notes checklist and a Terminal, with the pointer ticking
//! two rows, moving to the Terminal, typing a commit that stops for a few seconds halfway, then
//! coming back to tick a third row. The windows' contents are pictures Rune drew (`assets/demo`, from
//! `examples/demo_sprites.rs`); the desktop, the windows' corners, shadows and buttons, the
//! pointer, the click rings and the typing are drawn here. Its track (clicks, busy stretches,
//! windows) is the one the recorder would have logged, so zoom, Speed up idle and Shot follow it.

// The sprite generator (`examples/demo_sprites.rs`) draws with the rest of it.
#[allow(dead_code)]
mod layout;

use crate::review::Review;
use crate::settings::Background;
use crate::track::Track;
use crate::windows::{Window, Windows};
use layout::*;
use rune::{Pixels, PlayerState};
use std::cell::{Cell, RefCell};

/// What the review calls the take's file.
pub const NAME: &str = "Demo take";
pub const DURATION: f64 = 16.4;
const FPS: f64 = 60.0;
/// The take's size in pixels.
pub const W: usize = (DESKTOP.0 * SCALE) as usize;
pub const H: usize = (DESKTOP.1 * SCALE) as usize;

const NOTES_ID: u32 = 42;
const TERMINAL_ID: u32 = 46;

/// The pointer's path: seconds, then the tip in desktop points. It eases from key to key along
/// a slight arc, as a hand moves a mouse.
const PATH: [(f64, f32, f32); 14] = [
    (0.0, 290.0, 440.0),
    (0.45, 290.0, 440.0),
    (1.5, 61.0, 264.0),
    (1.9, 61.0, 264.0),
    (2.65, 61.0, 294.0),
    (3.05, 61.0, 294.0),
    (4.35, 680.0, 270.0),
    (POINTER_BACK, 680.0, 270.0),
    (12.95, 61.0, 324.0),
    (13.5, 61.0, 324.0),
    (14.5, 236.0, 444.0),
    (STILL_FROM, 248.0, 450.0),
    (DURATION, 248.0, 450.0),
    (f64::MAX, 248.0, 450.0),
];

#[derive(Clone, Copy, PartialEq)]
enum Act {
    /// Ticks a checklist row.
    Tick(usize),
    /// Brings the Terminal to the front.
    Terminal,
}

/// Each click: when, where (desktop points) and what it does. Ticking a row also brings Notes
/// to the front.
const CLICKS: [(f64, f32, f32, Act); 4] = [
    (1.7, 61.0, 264.0, Act::Tick(2)),
    (2.85, 61.0, 294.0, Act::Tick(3)),
    (4.55, 680.0, 270.0, Act::Terminal),
    (13.15, 61.0, 324.0, Act::Tick(4)),
];

/// Typing starts here; the pointer hides from the first key until it moves again, as macOS
/// hides it.
const TYPE_AT: f64 = 4.7;
const POINTER_BACK: f64 = 11.8;
/// The pointer's last move: the take rests from here to its end.
const STILL_FROM: f64 = 15.2;
/// Return, after the last character.
const RETURN_AFTER: f64 = 0.35;
/// How long the typing stops before the commit message's comma: the idle stretch Speed up
/// idle skips, and the sigh the last tick trims.
const SIGH: f64 = 3.0;

/// The typed character the sigh comes before.
fn sigh_at() -> usize {
    TYPED.find(',').unwrap_or(TYPED.len())
}

/// When each typed character lands: quick, unevenly, a little slower at spaces, with the sigh.
fn key_times() -> Vec<f64> {
    let mut t = TYPE_AT;
    let sigh = sigh_at();
    TYPED.chars().enumerate().map(|(i, c)| {
        if i == sigh { t += SIGH }
        let here = t;
        let jitter = ((i as f64 * 12.9898).sin() * 43758.5453).fract().abs();
        t += 0.035 + 0.035 * jitter + if c == ' ' { 0.02 } else { 0.0 };
        here
    }).collect()
}

fn return_at(keys: &[f64]) -> f64 {
    keys.last().copied().unwrap_or(TYPE_AT) + RETURN_AFTER
}

/// The track the recorder would have logged: the clicks, the busy stretches around the idle
/// one, and both windows with which was in front.
pub fn track() -> Track {
    let norm = |r: [f32; 4]| [r[0] as f64 / DESKTOP.0 as f64, r[1] as f64 / DESKTOP.1 as f64, r[2] as f64 / DESKTOP.0 as f64, r[3] as f64 / DESKTOP.1 as f64];
    let clicks = CLICKS.iter().map(|&(t, x, y, _)| (t, x as f64 / DESKTOP.0 as f64, y as f64 / DESKTOP.1 as f64)).collect();
    let keys = key_times();
    let sigh = sigh_at();
    let (to_terminal, back) = (CLICKS[2].0, CLICKS[3].0);
    let window = |id, app: &str, title: &str, rect, focused| Window {
        id, pid: 0, app: app.into(), title: title.into(), rects: vec![(0.0, norm(rect))], focused,
    };
    Track {
        frame: [0.0, 0.0, DESKTOP.0 as f64, DESKTOP.1 as f64],
        clicks,
        busy: vec![(PATH[1].0, keys[sigh - 1]), (keys[sigh], STILL_FROM)],
        windows: Windows {
            // Longest in front first, as the recorder sorts them.
            list: vec![
                window(TERMINAL_ID, "Terminal", TERM_TITLE, TERMINAL, back - to_terminal),
                window(NOTES_ID, "Notes", NOTE_TITLE, NOTES, DURATION - (back - to_terminal)),
            ],
            focus: vec![(0.0, NOTES_ID), (to_terminal, TERMINAL_ID), (back, NOTES_ID)],
        },
        corner: 0.0,
    }
}

/// A decoded picture, straight-alpha RGBA.
struct Picture {
    w: usize,
    h: usize,
    rgba: Vec<u8>,
}

impl Picture {
    fn png(bytes: &[u8]) -> Picture {
        let mut decoder = png::Decoder::new(bytes);
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16 | png::Transformations::ALPHA);
        let mut reader = decoder.read_info().expect("a demo picture decodes");
        let mut buf = vec![0; reader.output_buffer_size()];
        let info = reader.next_frame(&mut buf).expect("a demo picture decodes");
        buf.truncate(info.buffer_size());
        let (w, h) = (info.width as usize, info.height as usize);
        // Gray and gray-alpha pictures (the menu bar's ink) widen to RGBA.
        let rgba = match info.color_type {
            png::ColorType::Rgba => buf,
            png::ColorType::GrayscaleAlpha => buf.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
            png::ColorType::Rgb => buf.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
            png::ColorType::Grayscale => buf.iter().flat_map(|&g| [g, g, g, 255]).collect(),
            png::ColorType::Indexed => unreachable!("EXPAND turns palettes into RGB"),
        };
        Picture { w, h, rgba }
    }
}

/// Points to pixels.
fn px(v: f32) -> f32 {
    v * SCALE
}

fn smooth(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Signed distance from `p` to a rounded rect (pixels; negative inside).
fn rounded(p: (f32, f32), rect: [f32; 4], r: f32) -> f32 {
    let (hw, hh) = (rect[2] / 2.0, rect[3] / 2.0);
    let (qx, qy) = ((p.0 - rect[0] - hw).abs() - (hw - r), (p.1 - rect[1] - hh).abs() - (hh - r));
    (qx.max(0.0).hypot(qy.max(0.0))) + qx.max(qy).min(0.0) - r
}

/// Blends `rgb` at `a` over the opaque pixel `i`.
fn blend(buf: &mut [u8], i: usize, rgb: [u8; 3], a: f32) {
    if a <= 0.0 { return }
    let a = a.min(1.0);
    for c in 0..3 {
        buf[i + c] = (buf[i + c] as f32 + (rgb[c] as f32 - buf[i + c] as f32) * a).round() as u8;
    }
}

/// Runs `f` on every pixel of the canvas inside `rect` (pixels), with its index and centre.
fn each(rect: [f32; 4], mut f: impl FnMut(usize, (f32, f32))) {
    let x0 = rect[0].floor().max(0.0) as usize;
    let y0 = rect[1].floor().max(0.0) as usize;
    let x1 = ((rect[0] + rect[2]).ceil() as usize).min(W);
    let y1 = ((rect[1] + rect[3]).ceil() as usize).min(H);
    for y in y0..y1 {
        for x in x0..x1 {
            f((y * W + x) * 4, (x as f32 + 0.5, y as f32 + 0.5));
        }
    }
}

/// Copies rows `rows` and columns `cols` of `pic` (its pixels) to the canvas at `at` (pixels).
fn copy(buf: &mut [u8], pic: &Picture, at: (usize, usize), cols: (usize, usize), rows: (usize, usize)) {
    let (c0, c1) = (cols.0.min(pic.w), cols.1.min(pic.w));
    if c1 <= c0 { return }
    for y in rows.0..rows.1.min(pic.h) {
        let from = (y * pic.w + c0) * 4;
        let to = ((at.1 + y) * W + at.0 + c0) * 4;
        buf[to..to + (c1 - c0) * 4].copy_from_slice(&pic.rgba[from..from + (c1 - c0) * 4]);
    }
}

fn hex(c: u32) -> [u8; 3] {
    [(c >> 16) as u8, (c >> 8) as u8, c as u8]
}

const WALLPAPER: u32 = 0x4f6075;

/// The take's pictures and the desktop under them, drawn once; `frame` draws the rest.
pub struct Take {
    base: Vec<u8>,
    notes: [Picture; 2],
    terminal: [Picture; 3],
    menu: [Picture; 2],
    pointer: Picture,
    keys: Vec<f64>,
}

impl Take {
    pub fn new() -> Take {
        let notes = [Picture::png(include_bytes!("../assets/demo/notes-0.png")), Picture::png(include_bytes!("../assets/demo/notes-1.png"))];
        let terminal = [
            Picture::png(include_bytes!("../assets/demo/terminal-0.png")),
            Picture::png(include_bytes!("../assets/demo/terminal-1.png")),
            Picture::png(include_bytes!("../assets/demo/terminal-2.png")),
        ];
        let menu = [Picture::png(include_bytes!("../assets/demo/menu-notes.png")), Picture::png(include_bytes!("../assets/demo/menu-terminal.png"))];
        let icon = Picture::png(include_bytes!("../assets/menubar-recording@2x.png"));
        let mut base = vec![0u8; W * H * 4];
        let wall = hex(WALLPAPER);
        for p in base.chunks_exact_mut(4) {
            p.copy_from_slice(&[wall[0], wall[1], wall[2], 255]);
        }
        // The menu bar: a light veil over the wallpaper; its ink changes with the front app.
        each([0.0, 0.0, W as f32, px(MENU_H)], |i, _| blend(&mut base, i, [0, 0, 0], 0.14));
        let at = (px(ICON_X) as usize, ((px(MENU_H) - icon.h as f32) / 2.0) as usize);
        for y in 0..icon.h {
            for x in 0..icon.w {
                let s = (y * icon.w + x) * 4;
                let rgb = [icon.rgba[s], icon.rgba[s + 1], icon.rgba[s + 2]];
                blend(&mut base, ((at.1 + y) * W + at.0 + x) * 4, rgb, icon.rgba[s + 3] as f32 / 255.0);
            }
        }
        for (rect, pic) in [(NOTES, &notes[0]), (TERMINAL, &terminal[0])] {
            window(&mut base, rect.map(px), pic);
        }
        Take { base, notes, terminal, menu, pointer: pointer(), keys: key_times() }
    }

    /// Draws the take at `t` seconds into `buf` (`W` × `H` RGBA).
    pub fn frame(&self, t: f64, buf: &mut Vec<u8>) {
        buf.clear();
        buf.extend_from_slice(&self.base);
        let terminal_front = CLICKS.iter().rev().find(|c| c.0 <= t).is_some_and(|c| c.3 == Act::Terminal);
        // The front app's menus.
        let ink = &self.menu[terminal_front as usize];
        for y in 0..ink.h.min(H) {
            for x in 0..ink.w.min(W) {
                let a = ink.rgba[(y * ink.w + x) * 4];
                if a > 0 { blend(buf, (y * W + x) * 4, [255, 255, 255], a as f32 / 255.0) }
            }
        }
        // Rows ticked so far.
        let notes_at = (px(NOTES[0]) as usize, px(NOTES[1]) as usize);
        for &(when, _, _, act) in &CLICKS {
            if let Act::Tick(row) = act && when <= t {
                let top = px(row_top(row)) as usize;
                copy(buf, &self.notes[1], notes_at, (0, self.notes[1].w), (top, top + px(ROW_H) as usize));
            }
        }
        // The command as typed so far, then its output.
        let term_at = (px(TERMINAL[0]) as usize, px(TERMINAL[1]) as usize);
        let typed = self.keys.iter().filter(|k| **k <= t).count();
        let returned = t >= return_at(&self.keys);
        let line = |i: usize| px(line_top(i)) as usize;
        let start = PROMPT.chars().count();
        if returned {
            let pic = &self.terminal[2];
            copy(buf, pic, term_at, (0, pic.w), (line(TYPED_LINE), line(LINES.len())));
        } else if typed > 0 {
            let x = |n: usize| px(TERM_PAD + n as f32 * ADVANCE).round() as usize;
            copy(buf, &self.terminal[1], term_at, (x(start), x(start + typed)), (line(TYPED_LINE), line(TYPED_LINE + 1)));
        }
        let (cursor_line, cursor_col) = if returned { (LINES.len() - 1, start) } else { (TYPED_LINE, start + typed) };
        let cell = [
            px(TERMINAL[0] + TERM_PAD + cursor_col as f32 * ADVANCE),
            px(TERMINAL[1] + line_top(cursor_line) + 1.0),
            px(ADVANCE),
            px(LINE_H - 2.0),
        ];
        let gray = [128, 128, 132];
        if terminal_front {
            each(cell, |i, _| blend(buf, i, gray, 1.0));
        } else {
            each(cell, |i, p| {
                let inside = p.0 > cell[0] + 1.5 && p.0 < cell[0] + cell[2] - 1.5 && p.1 > cell[1] + 1.5 && p.1 < cell[1] + cell[3] - 1.5;
                if !inside { blend(buf, i, gray, 1.0) }
            });
        }
        // Each window's buttons: coloured on the front one, grey behind.
        for (rect, front) in [(NOTES, !terminal_front), (TERMINAL, terminal_front)] {
            for (k, (fill, edge)) in [(0xff5f57, 0xe2463f), (0xfebc2e, 0xe1a116), (0x28c840, 0x14ae29)].into_iter().enumerate() {
                let (fill, edge) = if front { (fill, edge) } else { (0xdcdcde, 0xc6c6ca) };
                let c = (px(rect[0] + 14.0 + k as f32 * 20.0), px(rect[1] + TITLE_H / 2.0));
                let r = px(6.0);
                each([c.0 - r - 1.0, c.1 - r - 1.0, 2.0 * r + 2.0, 2.0 * r + 2.0], |i, p| {
                    let d = (p.0 - c.0).hypot(p.1 - c.1) - r;
                    blend(buf, i, hex(edge), (0.5 - d).clamp(0.0, 1.0));
                    blend(buf, i, hex(fill), (-0.5 - d).clamp(0.0, 1.0));
                });
            }
        }
        // Clicks, as macOS draws them when a recording shows clicks: a dark ring that fades.
        for &(when, x, y, _) in &CLICKS {
            let age = (t - when) as f32;
            if !(0.0..0.5).contains(&age) { continue }
            let fade = 1.0 - age / 0.5;
            let r = px(13.0 + 9.0 * smooth(0.0, 0.5, age));
            let c = (px(x), px(y));
            each([c.0 - r - 4.0, c.1 - r - 4.0, 2.0 * r + 8.0, 2.0 * r + 8.0], |i, p| {
                let d = (p.0 - c.0).hypot(p.1 - c.1) - r;
                blend(buf, i, [0, 0, 0], 0.16 * fade * (0.5 - d).clamp(0.0, 1.0));
                blend(buf, i, [0, 0, 0], 0.45 * fade * (1.0 - (d.abs() - px(0.75))).clamp(0.0, 1.0));
            });
        }
        if !(TYPE_AT..POINTER_BACK).contains(&t) {
            let (x, y) = pointer_at(t);
            let pic = &self.pointer;
            let at = (px(x) as isize - POINTER_TIP.0 as isize, px(y) as isize - POINTER_TIP.1 as isize);
            for py in 0..pic.h {
                for qx in 0..pic.w {
                    let (cx, cy) = (at.0 + qx as isize, at.1 + py as isize);
                    if cx < 0 || cy < 0 || cx as usize >= W || cy as usize >= H { continue }
                    let s = (py * pic.w + qx) * 4;
                    blend(buf, (cy as usize * W + cx as usize) * 4, [pic.rgba[s], pic.rgba[s + 1], pic.rgba[s + 2]], pic.rgba[s + 3] as f32 / 255.0);
                }
            }
        }
    }

    /// A small copy of the take at `t`, `W / 8` × `H / 8`, for the filmstrip.
    pub fn thumb(&self, t: f64, scratch: &mut Vec<u8>) -> (u32, u32, Vec<u8>) {
        const K: usize = 8;
        self.frame(t, scratch);
        let (w, h) = (W / K, H / K);
        let mut out = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                let mut sum = [0u32; 3];
                for (dx, dy) in [(2, 2), (6, 2), (2, 6), (6, 6)] {
                    let i = ((y * K + dy) * W + x * K + dx) * 4;
                    for c in 0..3 { sum[c] += scratch[i + c] as u32 }
                }
                out.extend_from_slice(&[(sum[0] / 4) as u8, (sum[1] / 4) as u8, (sum[2] / 4) as u8, 255]);
            }
        }
        (w as u32, h as u32, out)
    }
}

/// A window's picture with rounded corners, a hairline edge and a soft shadow, at `rect` (pixels).
fn window(buf: &mut [u8], rect: [f32; 4], pic: &Picture) {
    let r = px(RADIUS);
    let reach = px(40.0);
    let drop = px(10.0);
    each([rect[0] - reach, rect[1] - reach, rect[2] + 2.0 * reach, rect[3] + 2.0 * reach + drop], |i, p| {
        let d = rounded(p, rect, r);
        if d > 0.0 {
            let soft = rounded((p.0, p.1 - drop), rect, r);
            let a = 0.34 * (1.0 - smooth(-px(8.0), reach, soft)).powi(2) + 0.22 * (1.0 - smooth(0.0, px(1.5), d));
            blend(buf, i, [0, 0, 0], a);
        }
    });
    let (x0, y0) = (rect[0] as usize, rect[1] as usize);
    each(rect, |i, p| {
        let d = rounded(p, rect, r);
        let (sx, sy) = (p.0 as usize - x0, p.1 as usize - y0);
        if sx >= pic.w || sy >= pic.h { return }
        let s = (sy * pic.w + sx) * 4;
        blend(buf, i, [pic.rgba[s], pic.rgba[s + 1], pic.rgba[s + 2]], (0.5 - d).clamp(0.0, 1.0));
        // The hairline macOS draws around a light window.
        blend(buf, i, [0, 0, 0], 0.16 * (1.0 - (d + 0.75).abs()).clamp(0.0, 1.0));
    });
}

/// Where the pointer's tip sits in its picture.
const POINTER_TIP: (usize, usize) = (6, 6);

/// The arrow pointer at 2×: black with a white edge and a faint shadow.
fn pointer() -> Picture {
    // The arrow's outline, tip at the origin, in points.
    const ARROW: [(f32, f32); 7] = [(0.0, 0.0), (0.0, 16.6), (4.1, 12.9), (6.9, 19.3), (9.5, 18.2), (6.8, 12.1), (12.0, 12.1)];
    let pts: Vec<(f32, f32)> = ARROW.iter().map(|&(x, y)| (px(x) + POINTER_TIP.0 as f32, px(y) + POINTER_TIP.1 as f32)).collect();
    let (w, h) = (40, 52);
    // Signed distance to the outline: negative inside.
    let dist = |p: (f32, f32)| {
        let mut best = f32::MAX;
        let mut inside = false;
        for k in 0..pts.len() {
            let (a, b) = (pts[k], pts[(k + 1) % pts.len()]);
            let (ex, ey) = (b.0 - a.0, b.1 - a.1);
            let f = (((p.0 - a.0) * ex + (p.1 - a.1) * ey) / (ex * ex + ey * ey)).clamp(0.0, 1.0);
            best = best.min((p.0 - a.0 - ex * f).hypot(p.1 - a.1 - ey * f));
            if (a.1 > p.1) != (b.1 > p.1) && p.0 < a.0 + (p.1 - a.1) / (b.1 - a.1) * ex { inside = !inside }
        }
        if inside { -best } else { best }
    };
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let p = (x as f32 + 0.5, y as f32 + 0.5);
            let d = dist(p);
            let edge = (px(1.0) + 0.5 - d).clamp(0.0, 1.0);
            let black = (0.5 - d).clamp(0.0, 1.0);
            let shadow = 0.28 * (1.0 - smooth(0.0, px(2.5), dist((p.0, p.1 - px(1.0)))));
            let a = edge + shadow * (1.0 - edge);
            let v = if a > 0.0 { (255.0 * (1.0 - black) * edge / a).round() as u8 } else { 0 };
            rgba.extend_from_slice(&[v, v, v, (a * 255.0).round() as u8]);
        }
    }
    Picture { w, h, rgba }
}

/// The pointer's tip at `t`, in points.
fn pointer_at(t: f64) -> (f32, f32) {
    let k = PATH.iter().position(|p| p.0 > t).unwrap_or(PATH.len() - 1).max(1);
    let (a, b) = (PATH[k - 1], PATH[k]);
    let f = if b.0 > a.0 && b.0 < f64::MAX { ((t - a.0) / (b.0 - a.0)).clamp(0.0, 1.0) as f32 } else { 1.0 };
    let e = if f < 0.5 { 4.0 * f * f * f } else { 1.0 - (-2.0 * f + 2.0).powi(3) / 2.0 };
    let (dx, dy) = (b.1 - a.1, b.2 - a.2);
    // Bow a little to one side of the straight line.
    let bow = (std::f32::consts::PI * e).sin() * 0.06;
    (a.1 + dx * e - dy * bow, a.2 + dy * e + dx * bow)
}

/// The review's player for the take: the same clock as a movie's (play, pause, seek, rate,
/// looping), run on the app's frame clock (`tick`, from `poll`), so a headless snapshot is the
/// same each time. Each new frame is drawn here, on the UI thread, into the review's pixels.
pub struct Player {
    take: Take,
    pixels: Pixels,
    clock: Cell<Clock>,
    /// The app's clock at the last tick; the take's clock starts at the first.
    now: Cell<Option<f64>>,
    /// The frame the pixels show.
    shown: Cell<Option<i64>>,
    spare: RefCell<Vec<u8>>,
}

#[derive(Clone, Copy)]
struct Clock {
    playing: bool,
    rate: f64,
    looping: bool,
    /// The take's time at `since` (the app's clock).
    at: f64,
    since: f64,
}

impl Player {
    pub fn new() -> Player {
        let p = Player {
            take: Take::new(),
            pixels: Pixels::new(),
            clock: Cell::new(Clock { playing: false, rate: 1.0, looping: false, at: 0.0, since: 0.0 }),
            now: Cell::new(None),
            shown: Cell::new(None),
            spare: RefCell::new(Vec::new()),
        };
        p.draw();
        p
    }

    /// The take's frames, for an element's `pixels_fit`.
    pub fn pixels(&self) -> &Pixels {
        &self.pixels
    }

    fn time_at(&self, c: Clock) -> f64 {
        let t = match (c.playing, self.now.get()) {
            (true, Some(now)) => c.at + (now - c.since).max(0.0) * c.rate,
            _ => c.at,
        };
        if c.playing && c.looping && t >= DURATION { t % DURATION } else { t.min(DURATION) }
    }

    pub fn time(&self) -> f64 {
        self.time_at(self.clock.get())
    }

    pub fn duration(&self) -> Option<f64> {
        Some(DURATION)
    }

    pub fn natural_size(&self) -> Option<(u32, u32)> {
        Some((W as u32, H as u32))
    }

    pub fn is_playing(&self) -> bool {
        self.clock.get().playing
    }

    pub fn state(&self) -> PlayerState {
        if self.is_playing() { PlayerState::Playing } else { PlayerState::Ready }
    }

    /// Changes the clock from the take's time now.
    fn edit(&self, f: impl FnOnce(&mut Clock)) {
        let mut c = self.clock.get();
        c.at = self.time_at(c);
        c.since = self.now.get().unwrap_or(0.0);
        f(&mut c);
        self.clock.set(c);
    }

    pub fn play(&self) {
        self.edit(|c| c.playing = true);
    }

    pub fn pause(&self) {
        self.edit(|c| c.playing = false);
    }

    pub fn seek(&self, t: f64) {
        self.edit(|c| c.at = t.clamp(0.0, DURATION));
        self.draw();
    }

    pub fn set_rate(&self, rate: f32) {
        self.edit(|c| c.rate = rate as f64);
    }

    pub fn set_looping(&self, looping: bool) {
        self.edit(|c| c.looping = looping);
    }

    /// The app's clock (seconds, `poll`'s): the take moves on and draws its frame if it changed.
    pub fn tick(&self, now: f64) {
        if self.now.get().is_none() {
            // The take's clock starts on the first frame the app draws.
            let mut c = self.clock.get();
            c.since = now;
            self.clock.set(c);
        }
        self.now.set(Some(now));
        self.draw();
    }

    fn draw(&self) {
        let t = self.time();
        let frame = (t * FPS).floor() as i64;
        if self.shown.get() == Some(frame) { return }
        self.shown.set(Some(frame));
        let mut buf = self.spare.take();
        self.take.frame(frame as f64 / FPS, &mut buf);
        *self.spare.borrow_mut() = self.pixels.replace(W as u32, H as u32, buf);
    }

    /// The filmstrip: `n` frames spread over the take, each from the middle of its stretch.
    pub fn film(&self, n: usize) -> Vec<Pixels> {
        let mut scratch = Vec::new();
        (0..n).map(|i| {
            let (w, h, rgba) = self.take.thumb((i as f64 + 0.5) / n as f64 * DURATION, &mut scratch);
            let p = Pixels::new();
            p.set(w, h, rgba);
            p
        }).collect()
    }
}

/// What rune.recipes shows: the review on the demo take, playing from its start as a new
/// recording's review does, with a background picked. Its still is `docs/still.png`; the
/// browser build starts from the same state (`web.rs`).
pub fn web(s: &mut crate::Clip) {
    s.review = Some(Review::demo());
    s.phase = crate::Phase::Review;
    s.settings.background = Background::Dusk;
}

/// The window's scenes for headless snapshots (`--scene`): the browser's review, the home
/// window and the first run's first step, with default settings.
#[cfg(not(target_arch = "wasm32"))]
pub const SCENES: &[(&str, fn(&mut crate::Clip))] = &[
    ("web", web),
    ("home", |s| s.settings.setup = crate::settings::Setup::Done),
    ("welcome", |s| s.settings.setup = crate::settings::Setup::Welcome),
];