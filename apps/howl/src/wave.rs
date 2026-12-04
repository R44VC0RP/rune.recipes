//! The drawings: waveform lanes, the overview strip, ruler ticks, meters and button glyphs.

use std::ops::Range;
use std::sync::OnceLock;

use rune::{Color, LineCap, Shape};

use crate::App;

/// Every colour the window paints. Dark only, as a waveform editor is.
pub struct Pal {
    pub chrome: Color,
    pub panel: Color,
    pub border: Color,
    pub shadow: Color,
    pub wave_bg: Color,
    pub ruler_bg: Color,
    pub overview_bg: Color,
    pub lane_rule: Color,
    pub grid: Color,
    pub zero: Color,
    pub wave: Color,
    pub wave_dim: Color,
    pub rec: Color,
    pub rec_dim: Color,
    pub playhead: Color,
    pub sel: Color,
    pub sel_edge: Color,
    pub text: Color,
    pub muted: Color,
    pub faint: Color,
    pub hover: Color,
    pub press: Color,
    pub tick: Color,
    pub tick_minor: Color,
    pub meter_bg: Color,
    pub ok: Color,
    pub warn: Color,
}

pub fn pal() -> &'static Pal {
    static PAL: OnceLock<Pal> = OnceLock::new();
    PAL.get_or_init(|| {
        let c = |hex: &str| rune::color::hex(hex).unwrap_or(Color::WHITE);
        Pal {
            chrome: c("#1c1c1e"),
            panel: c("#2a2a2d"),
            border: c("#343437"),
            shadow: Color::BLACK.alpha(0.45),
            wave_bg: c("#0d100f"),
            ruler_bg: c("#161817"),
            overview_bg: c("#121413"),
            lane_rule: c("#242826"),
            grid: Color::WHITE.alpha(0.045),
            zero: c("#245243"),
            wave: c("#3be8a4"),
            wave_dim: c("#2a9d73"),
            rec: c("#ff5a52"),
            rec_dim: c("#c9453f"),
            playhead: c("#ff453a"),
            sel: Color::WHITE.alpha(0.13),
            sel_edge: Color::WHITE.alpha(0.6),
            text: c("#ececee"),
            muted: c("#a0a0a6"),
            faint: c("#6e6e74"),
            hover: Color::WHITE.alpha(0.07),
            press: Color::WHITE.alpha(0.13),
            tick: c("#7b7b80"),
            tick_minor: c("#46464a"),
            meter_bg: c("#2c2c2f"),
            ok: c("#34d399"),
            warn: c("#f5c542"),
        }
    })
}

fn merge(ranges: impl Iterator<Item = Option<[f32; 2]>>) -> Option<[f32; 2]> {
    ranges.flatten().reduce(|r, x| [r[0].min(x[0]), r[1].max(x[1])])
}

/// The lowest and highest sample of `chans` over file frames `a..b` as it will sound: the
/// take being recorded where it covers them (true), the file elsewhere.
fn column(s: &App, chans: Range<usize>, a: f64, b: f64) -> Option<([f32; 2], bool)> {
    if let Some((start, _)) = s.recording() {
        let mid = (a + b) * 0.5;
        if mid >= start as f64 && mid < (start + s.take_frames()) as f64 {
            let k = s.take_rate as f64 / s.doc.rate as f64;
            let ta = ((a - start as f64).max(0.0) * k) as usize;
            let tb = (((b - start as f64) * k).ceil() as usize).max(ta + 1);
            let last = s.take.channels().saturating_sub(1);
            return merge(chans.map(|c| s.take.minmax(c.min(last), ta, tb))).map(|r| (r, true));
        }
    }
    let fa = a.max(0.0) as usize;
    let fb = (b.ceil().max(0.0) as usize).max(fa + 1);
    merge(chans.filter(|c| *c < s.doc.channels()).map(|c| s.doc.buf.minmax(c, fa, fb))).map(|r| (r, false))
}

/// A filled min/max envelope, one column per point, in a `cols` × 2 box (0 at the top).
/// `uy` is one point of height in that box, so silence still draws a line.
fn envelope(shape: Shape, s: &App, chans: Range<usize>, start: f64, spp: f64, cols: usize, uy: f32, file: Color, take: Color) -> Shape {
    let mut points = Vec::with_capacity(cols * 6);
    let mut colors = Vec::with_capacity(cols * 2);
    let mut prev: Option<[f32; 3]> = None;
    for i in 0..cols {
        let a = start + i as f64 * spp;
        let cur = column(s, chans.clone(), a, a + spp)
            .map(|([lo, hi], taken)| ([i as f32 + 0.5, 1.0 - hi.min(1.0) - uy * 0.5, 1.0 - lo.max(-1.0) + uy * 0.5], taken));
        if let (Some(p), Some((c, taken))) = (prev, cur) {
            points.extend([[p[0], p[1]], [c[0], c[1]], [c[0], c[2]], [p[0], p[1]], [c[0], c[2]], [p[0], p[2]]]);
            colors.extend([if taken { take } else { file }; 2]);
        }
        prev = cur.map(|c| c.0);
    }
    shape.triangles(points, colors)
}

fn columns(s: &App) -> usize {
    (s.wave_w.ceil() as usize).clamp(1, 4096)
}

/// One channel's lane: level lines, then the waveform as shown by the current zoom.
pub fn lane(s: &App, c: usize) -> Shape {
    let p = pal();
    let cols = columns(s);
    let w = cols as f32;
    let uy = 2.0 / (s.wave_h / s.doc.channels().max(1) as f32).max(1.0);
    let (start, spp) = (s.start(), s.spp());
    let mut shape = Shape::new()
        .line([0.0, 0.5], [w, 0.5], 1.0, LineCap::Butt, p.grid)
        .line([0.0, 1.5], [w, 1.5], 1.0, LineCap::Butt, p.grid)
        .line([0.0, 1.0], [w, 1.0], 1.0, LineCap::Butt, p.zero);
    if c >= s.doc.channels() {
        return shape.view_box(w, 2.0);
    }
    if spp >= 1.0 {
        return envelope(shape, s, c..c + 1, start, spp, cols, uy, p.wave, p.rec).view_box(w, 2.0);
    }
    // Closer than a sample per point: a line through the samples, with a dot on each once
    // they stand apart.
    let take = s.recording().map(|(r, _)| (r, r + s.take_frames()));
    let k = s.take_rate as f64 / s.doc.rate as f64;
    let first = start.floor().max(0.0) as usize;
    let last = ((start + w as f64 * spp).ceil() as usize + 2).min(s.total());
    let samples: Vec<([f32; 2], bool)> = (first..last)
        .filter_map(|f| {
            let taken = take.filter(|(r0, r1)| f >= *r0 && f < *r1);
            let v = match taken {
                Some((r0, _)) => s.take.ch[c.min(s.take.channels().saturating_sub(1))].get(((f - r0) as f64 * k) as usize),
                None => s.doc.buf.ch[c].get(f),
            }?;
            Some(([((f as f64 - start) / spp) as f32, 1.0 - v.clamp(-1.0, 1.0)], taken.is_some()))
        })
        .collect();
    for run in samples.chunk_by(|a, b| a.1 == b.1) {
        let color = if run[0].1 { p.rec } else { p.wave };
        shape = shape.stroke(run.iter().map(|s| s.0).collect::<Vec<_>>(), 1.5, color);
        if spp < 0.2 {
            for (pt, _) in run {
                shape = shape.rect([pt[0] - 1.5, pt[1] - 1.5 * uy, 3.0, 3.0 * uy], color);
            }
        }
    }
    shape.view_box(w, 2.0)
}

/// The whole file, every channel in one envelope, for the overview strip.
pub fn overview(s: &App, height: f32) -> Shape {
    let p = pal();
    let cols = columns(s);
    let shape = Shape::new();
    if s.total() == 0 {
        return shape;
    }
    let spp = s.total() as f64 / cols as f64;
    envelope(shape, s, 0..s.doc.channels().max(1), 0.0, spp, cols, 2.0 / height.max(1.0), p.wave_dim, p.rec_dim).view_box(cols as f32, 2.0)
}

fn tick_step(least: f64) -> f64 {
    const STEPS: [f64; 26] = [
        0.0001, 0.0002, 0.0005, 0.001, 0.002, 0.005, 0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0,
        900.0, 1800.0, 3600.0, 7200.0,
    ];
    STEPS.iter().copied().find(|s| *s >= least).unwrap_or(7200.0)
}

fn tick_label(t: f64, step: f64) -> String {
    let decimals = (-step.log10()).ceil().clamp(0.0, 4.0) as usize;
    let unit = 10f64.powi(decimals as i32);
    let t = (t * unit).round() / unit;
    let (m, sec) = ((t / 60.0).floor(), t % 60.0);
    if decimals == 0 { format!("{m:.0}:{sec:02.0}") } else { format!("{m:.0}:{sec:0w$.decimals$}", w = decimals + 3) }
}

/// Ruler ticks for a strip `h` points tall, and where each time label goes.
pub fn ticks(s: &App, h: f32) -> (Shape, Vec<(f32, String)>) {
    let p = pal();
    let rate = s.doc.rate.max(1) as f64;
    let per_px = s.spp() / rate;
    let step = tick_step(per_px * 84.0);
    let minor = step / 5.0;
    let t0 = s.start() / rate;
    let t1 = t0 + s.wave_w as f64 * per_px;
    let mut shape = Shape::new();
    let mut labels = Vec::new();
    let mut k = (t0 / minor).ceil() as i64;
    while k as f64 * minor <= t1 {
        let t = k as f64 * minor;
        let x = (((t - t0) / per_px) as f32).round() + 0.5;
        let major = k.rem_euclid(5) == 0;
        shape = shape.line([x, if major { h * 0.4 } else { h * 0.72 }], [x, h], 1.0, LineCap::Butt, if major { p.tick } else { p.tick_minor });
        if major {
            labels.push((x, tick_label(t, step)));
        }
        k += 1;
    }
    (shape, labels)
}

/// `m:ss.mmm`, with hours once there are any.
pub fn timecode(frames: f64, rate: u32) -> String {
    let ms = (frames / rate.max(1) as f64 * 1000.0).round().max(0.0) as u64;
    let (h, m, s, ms) = (ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000);
    if h > 0 { format!("{h}:{m:02}:{s:02}.{ms:03}") } else { format!("{m}:{s:02}.{ms:03}") }
}

const METER_FLOOR: f32 = -54.0;

/// Where `db` sits along a meter `w` points wide.
pub fn meter_x(db: f32, w: f32) -> f32 {
    ((db - METER_FLOOR) / -METER_FLOOR).clamp(0.0, 1.0) * w
}

/// Level bars: green, then yellow from -12 dB and red from -3.
pub fn meter(levels: [f32; 2], bars: usize, w: f32, bar_h: f32, gap: f32) -> Shape {
    let p = pal();
    let mut shape = Shape::new();
    for (i, level) in levels.iter().take(bars).enumerate() {
        let y = i as f32 * (bar_h + gap);
        shape = shape.rounded_rect([0.0, y, w, bar_h], 1.5, p.meter_bg);
        let end = meter_x(20.0 * level.max(1e-6).log10(), w);
        for (lo, hi, color) in [(METER_FLOOR, -12.0, p.ok), (-12.0, -3.0, p.warn), (-3.0, 6.0, p.playhead)] {
            let (a, b) = (meter_x(lo, w), meter_x(hi, w).min(end));
            if b > a {
                shape = shape.rect([a, y, b - a, bar_h], color);
            }
        }
    }
    shape
}

#[derive(Clone, Copy)]
pub enum Glyph {
    Play,
    Stop,
    Record,
    ToStart,
    Loop,
    ZoomIn,
    ZoomOut,
    Fit,
    Mic,
    Chevron,
    /// The playhead's handle in the ruler, 11 × 7.
    Head,
}

/// A button glyph in a 16 × 16 box.
pub fn glyph(kind: Glyph, color: Color) -> Shape {
    let s = Shape::new();
    let stroke = |s: Shape, d: &str| s.stroke_svg(d, 1.5, LineCap::Round, color);
    match kind {
        Glyph::Play => s.fill(vec![[4.5, 2.5], [13.5, 8.0], [4.5, 13.5]], color),
        Glyph::Stop => s.rounded_rect([3.5, 3.5, 9.0, 9.0], 1.5, color),
        Glyph::Record => s.rounded_rect([3.0, 3.0, 10.0, 10.0], 5.0, color),
        Glyph::ToStart => s.rounded_rect([3.0, 3.0, 2.0, 10.0], 0.5, color).fill(vec![[13.0, 3.0], [6.0, 8.0], [13.0, 13.0]], color),
        Glyph::Loop => stroke(s, "M3.5 7 V6 A2.5 2.5 0 0 1 6 3.5 H12 M10 1.5 L12 3.5 L10 5.5 M12.5 9 V10 A2.5 2.5 0 0 1 10 12.5 H4 M6 10.5 L4 12.5 L6 14.5"),
        Glyph::ZoomIn => stroke(s, "M3.5 8 H12.5 M8 3.5 V12.5"),
        Glyph::ZoomOut => stroke(s, "M3.5 8 H12.5"),
        Glyph::Fit => stroke(s, "M2.5 3.5 V12.5 M13.5 3.5 V12.5 M5.5 8 H10.5 M7 6.5 L5.5 8 L7 9.5 M9 6.5 L10.5 8 L9 9.5"),
        Glyph::Mic => stroke(s, "M8 2.5 A2 2 0 0 1 10 4.5 V7.5 A2 2 0 0 1 6 7.5 V4.5 A2 2 0 0 1 8 2.5 M4.5 7.5 A3.5 3.5 0 0 0 11.5 7.5 M8 11 V13.5"),
        Glyph::Chevron => stroke(s, "M5 6.5 L8 9.5 L11 6.5"),
        Glyph::Head => s.fill(vec![[0.0, 0.0], [11.0, 0.0], [5.5, 7.0]], color),
    }
}