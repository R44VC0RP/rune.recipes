//! The window: title strip, overview, time ruler, waveform lanes with the selection and
//! playhead over them, and the transport bar.

use std::path::PathBuf;

use rune::{Align, Color, Cursor, Cx, Drag, El, MagnifyEvent, Phase, Side, TextStyle, Tx, WheelEvent, canvas, col, el, memo, row, text};

use crate::wave::{self, Glyph, Pal, glyph, pal, timecode};
use crate::{After, App, Cmd};

/// The title strip; also the height the traffic lights centre in.
pub const TOP: f32 = 38.0;
const OVERVIEW: f32 = 34.0;
const RULER: f32 = 24.0;
const BAR: f32 = 66.0;
const GUTTER: f32 = 38.0;
const METER_W: f32 = 140.0;

const UI: TextStyle = TextStyle::new(12.0, 450.0).lh(16.0);
const UI_MED: TextStyle = TextStyle::new(12.0, 550.0).lh(16.0);
const SMALL: TextStyle = TextStyle::new(11.0, 450.0).lh(14.0).features("'tnum' 1");
const TINY: TextStyle = TextStyle::new(9.5, 500.0).lh(12.0).features("'tnum' 1");
const NUM: TextStyle = TextStyle::new(10.5, 450.0).mono().lh(14.0);
const CLOCK: TextStyle = TextStyle::new(24.0, 500.0).mono().lh(28.0);
const TITLE: TextStyle = TextStyle::new(13.0, 600.0).lh(16.0);
const HINT: TextStyle = TextStyle::new(15.0, 600.0).lh(20.0);

const FILL: (Option<f32>, Option<f32>, Option<f32>, Option<f32>) = (Some(0.0), Some(0.0), Some(0.0), Some(0.0));

fn rule(p: &Pal, key: &'static str) -> El {
    el().key(key).h(1.0).w_full().fill(p.border)
}

pub fn app(s: &App, _: &mut Cx<App>) -> El {
    let p = pal();
    let stage = col().key("stage").grow(1.0).shrink().h_full().child(overview(s, p)).child(ruler(s, p)).child(editor(s, p));
    let mut root = col()
        .key("window")
        .role("window")
        .w_full()
        .h_full()
        .fill(p.chrome)
        .on_drop_files(|s: &mut App, paths: &[PathBuf], tx: &mut Tx| {
            if let Some(path) = paths.first() {
                s.drop_file(path.clone());
                tx.instant();
            }
        })
        .child(top(s, p))
        .child(rule(p, "rule-top"))
        .child(row().key("body").grow(1.0).shrink().w_full().child(stage).child(gutter(s, p)))
        .child(rule(p, "rule-bar"));
    if s.pending.is_some() {
        root = root.child(confirm(s, p)).child(rule(p, "rule-confirm"));
    }
    root = root.child(bar(s, p));
    if s.device_menu {
        root = root.child(device_menu(s, p));
    }
    root
}

fn top(s: &App, p: &Pal) -> El {
    let khz = s.doc.rate as f32 / 1000.0;
    let khz = if khz.fract() == 0.0 { format!("{khz:.0}") } else { format!("{khz:.1}") };
    let layout = if s.doc.channels() == 1 { "Mono" } else { "Stereo" };
    let format = format!("{khz} kHz  ·  {layout}  ·  {}", timecode(s.total() as f64, s.doc.rate));
    let mut title = row().key("title").gap(8.0).center_y().child(text(s.doc.name()).key("title-name").font(TITLE).color(p.text));
    if s.unsaved() {
        title = title.child(text("Edited").key("title-edited").font(SMALL).color(p.faint));
    }
    row()
        .key("top")
        .h(TOP)
        .w_full()
        .center_y()
        .window_drag()
        .child(el().key("top-left").w(0.0).grow(1.0))
        .child(title)
        .child(
            row().key("top-right")
                .w(0.0)
                .grow(1.0)
                .justify_end()
                .center_y()
                .gap(10.0)
                .pr(12.0)
                .child(text(format).key("format").font(SMALL).color(p.muted))
                .child(
                    chip("depth-chip", "Bit depth", "Bit depth of saved files", p)
                        .h(22.0)
                        .px(8.0)
                        .on_press(|s: &mut App| s.depth = s.depth.next())
                        .child(text(s.depth.label()).key("depth-name").font(SMALL).color(p.text)),
                ),
        )
}

/// The whole file in a strip; drag it to move the view.
fn overview(s: &App, p: &Pal) -> El {
    let version = (s.doc.rev, s.take.len(), s.wave_w.to_bits(), s.recording().map(|r| r.0));
    let shape = memo("overview-canvas", version, || canvas(wave::overview(s, OVERVIEW - 8.0)).pin(Some(0.0), Some(4.0), Some(0.0), Some(4.0)));
    let total = s.total().max(1) as f64;
    let x = |frame: f64| (frame / total) as f32 * s.wave_w;
    let mut strip = el()
        .key("overview")
        .h(OVERVIEW)
        .w_full()
        .fill(p.overview_bg)
        .cursor(Cursor::Pointer)
        .on_drag(|s: &mut App, d: &mut Drag, tx: &mut Tx| {
            let frame = (d.x.clamp(0.0, d.w) / d.w.max(1.0)) as f64 * s.total() as f64;
            s.centre_on(frame);
            tx.instant();
        })
        .child(shape);
    if s.total() > 0 {
        if !s.fit {
            let (a, b) = (x(s.start()), x(s.start() + s.wave_w as f64 * s.spp()));
            strip = strip.child(
                el().key("overview-window").absolute(a, 0.0).size((b - a).max(3.0), OVERVIEW).fill(p.sel).border(1.0, p.sel_edge).radius(2.0),
            );
        }
        let head = if s.recording().is_some() { p.rec } else { p.playhead };
        strip = strip.child(el().key("overview-head").absolute(x(s.position()).round(), 0.0).size(1.0, OVERVIEW).fill(head));
    }
    strip
}

/// Time ruler; drag it to move the playhead.
fn ruler(s: &App, p: &Pal) -> El {
    let (shape, labels) = wave::ticks(s, RULER);
    let mut ruler = el()
        .key("ruler")
        .h(RULER)
        .w_full()
        .fill(p.ruler_bg)
        .cursor(Cursor::Pointer)
        .on_drag(|s: &mut App, d: &mut Drag, tx: &mut Tx| {
            if s.recording().is_some() {
                return;
            }
            if matches!(d.phase, Phase::Down) {
                d.data = if s.playing() { 1.0 } else { 0.0 };
                s.stop_play();
                s.sel = None;
            }
            s.playhead = s.frame_at(d.x).min(s.doc.len());
            if matches!(d.phase, Phase::Up) && d.data > 0.5 {
                s.play();
            }
            tx.instant();
        })
        .child(canvas(shape).key("ticks").pin(FILL.0, FILL.1, FILL.2, FILL.3));
    if let Some((a, b)) = s.sel {
        let (xa, xb) = (s.px(a as f64).max(0.0), s.px(b as f64).min(s.wave_w));
        if xb > xa {
            ruler = ruler.child(el().key("ruler-selection").absolute(xa, 0.0).size(xb - xa, RULER).fill(p.sel));
        }
    }
    for (i, (x, label)) in labels.into_iter().enumerate() {
        ruler = ruler.child(text(label).key(format!("tick-{i}")).font(NUM).color(p.muted).absolute(x + 4.0, 1.0));
    }
    let x = s.px(s.position());
    if (0.0..=s.wave_w).contains(&x) {
        let color = if s.recording().is_some() { p.rec } else { p.playhead };
        ruler = ruler.child(canvas(glyph(Glyph::Head, color)).key("playhead-head").size(11.0, 7.0).absolute(x.round() - 5.0, RULER - 7.0));
    }
    ruler
}

/// A click places the playhead, a drag selects, Shift extends, a double click selects all.
fn wave_drag(s: &mut App, d: &mut Drag, tx: &mut Tx) {
    if s.recording().is_some() {
        return;
    }
    let frame = s.frame_at(d.x).min(s.doc.len());
    match d.phase {
        Phase::Down => {
            d.data = if s.playing() { 1.0 } else { 0.0 };
            s.stop_play();
            s.notice = None;
            if d.clicks >= 2 {
                s.select_all();
            } else if tx.mods().shift {
                // Extend from the far edge of the selection, or from the playhead.
                s.anchor = match s.sel {
                    Some((a, b)) if frame < (a + b) / 2 => b,
                    Some((a, _)) => a,
                    None => s.playhead,
                };
                s.set_range(s.anchor, frame);
            } else {
                s.anchor = frame;
                s.sel = None;
                s.playhead = frame;
            }
        }
        Phase::Move if d.clicks < 2 && (d.dx.abs() > 2.0 || s.sel.is_some()) => {
            s.set_range(s.anchor, frame);
            // Past an edge, the view follows the pointer.
            if d.x < 0.0 {
                s.scroll_px(d.x.max(-48.0));
            } else if d.x > d.w {
                s.scroll_px((d.x - d.w).min(48.0));
            }
        }
        Phase::Up if d.data > 0.5 => s.play(),
        _ => {}
    }
    tx.instant();
}

fn lane(s: &App, p: &Pal, c: usize, lanes: usize) -> El {
    let version = (s.doc.rev, s.take.len(), s.start().to_bits(), s.spp().to_bits(), s.wave_w.to_bits(), s.wave_h.to_bits(), s.recording().map(|r| r.0), lanes);
    let shape = memo(format!("lane-canvas-{c}"), version, || canvas(wave::lane(s, c)).pin(FILL.0, FILL.1, FILL.2, FILL.3));
    let mut lane = el().key(format!("lane-{c}")).w_full().grow(1.0).shrink().child(shape);
    if lanes > 1 {
        lane = lane.child(text(if c == 0 { "L" } else { "R" }).key(format!("lane-name-{c}")).font(TINY).color(p.faint).absolute(8.0, 6.0));
    }
    lane
}

fn editor(s: &App, p: &Pal) -> El {
    let n = s.doc.channels().max(1);
    let mut lanes = col().key("lanes").pin(FILL.0, FILL.1, FILL.2, FILL.3);
    for c in 0..n {
        if c > 0 {
            lanes = lanes.child(el().key(format!("lane-rule-{c}")).h(1.0).w_full().fill(p.lane_rule));
        }
        lanes = lanes.child(lane(s, p, c, n));
    }
    let mut wave = el()
        .key("wave")
        .w_full()
        .grow(1.0)
        .shrink()
        .fill(p.wave_bg)
        .cursor(Cursor::Text)
        .on_layout(|s: &mut App, r: [f32; 4]| {
            s.wave_w = r[2].max(1.0);
            s.wave_h = r[3].max(1.0);
        })
        .on_drag(wave_drag)
        .on_wheel(|s: &mut App, e: WheelEvent, tx: &mut Tx| {
            // Sideways scrolls; up and down zooms about the pointer, as a mouse wheel does.
            if e.dx.abs() > e.dy.abs() {
                s.scroll_px(-e.dx);
            } else if !e.momentum {
                s.zoom_about(e.x, (e.dy as f64 * 0.01).exp());
            }
            tx.instant();
            true
        })
        .on_magnify(|s: &mut App, e: MagnifyEvent, tx: &mut Tx| {
            s.zoom_about(e.x, 1.0 + e.delta as f64);
            tx.instant();
            true
        })
        .child(lanes);

    if let Some((a, b)) = s.sel {
        let (xa, xb) = (s.px(a as f64), s.px(b as f64));
        let (va, vb) = (xa.max(0.0), xb.min(s.wave_w));
        if vb > va {
            wave = wave.child(el().key("selection").pin(Some(va), Some(0.0), None, Some(0.0)).w(vb - va).fill(p.sel));
        }
        // Each edge is a handle: drag it to move that end.
        for (key, x, other) in [("selection-start", xa, b), ("selection-end", xb, a)] {
            if x < -4.0 || x > s.wave_w + 4.0 {
                continue;
            }
            wave = wave.child(
                el().key(key)
                    .pin(Some(x - 4.0), Some(0.0), None, Some(0.0))
                    .w(8.0)
                    .cursor(Cursor::ResizeEw)
                    .on_drag(move |s: &mut App, d: &mut Drag, tx: &mut Tx| {
                        if s.recording().is_some() {
                            return;
                        }
                        if matches!(d.phase, Phase::Down) {
                            s.stop_play();
                            s.anchor = other;
                            d.data = x;
                        }
                        let frame = s.frame_at(d.data + d.dx).min(s.doc.len());
                        s.set_range(s.anchor, frame);
                        tx.instant();
                    })
                    .child(el().key(format!("{key}-line")).pin(Some(3.5), Some(0.0), None, Some(0.0)).w(1.0).fill(p.sel_edge)),
            );
        }
    }

    let x = s.px(s.position());
    if (0.0..=s.wave_w).contains(&x) && s.total() > 0 {
        let color = if s.recording().is_some() { p.rec } else { p.playhead };
        wave = wave.child(el().key("playhead").pin(Some(x.round()), Some(0.0), None, Some(0.0)).w(1.0).fill(color));
    }

    if s.total() == 0 {
        wave = wave.child(
            col().key("hint")
                .pin(FILL.0, FILL.1, FILL.2, FILL.3)
                .center()
                .gap(6.0)
                .child(text("Press R to record").key("hint-title").font(HINT).color(p.text))
                .child(
                    text("Space plays. Drag to select, then R records over the selection. Drop a WAV to open it.")
                        .key("hint-body")
                        .font(UI)
                        .color(p.faint),
                ),
        );
    }
    wave
}

/// The level scale beside the lanes.
fn gutter(s: &App, p: &Pal) -> El {
    let n = s.doc.channels().max(1);
    let lane_h = s.wave_h / n as f32;
    let mut gutter = col()
        .key("gutter")
        .w(GUTTER)
        .h_full()
        .fill(p.ruler_bg)
        .child(el().key("gutter-head").h(OVERVIEW + RULER).w_full().center().child(text("dB").key("gutter-unit").font(TINY).color(p.faint)));
    for c in 0..n {
        let mut scale = el().key(format!("gutter-{c}")).w_full().grow(1.0).shrink();
        for (i, (v, label)) in [(0.5, "-6"), (0.0, "-∞"), (-0.5, "-6")].into_iter().enumerate() {
            let y = lane_h * (1.0 - v) * 0.5 - 6.0;
            scale = scale.child(text(label).key(format!("db-{c}-{i}")).font(TINY).color(p.faint).absolute(9.0, y));
        }
        gutter = gutter.child(scale);
    }
    gutter
}

fn tool(key: &'static str, label: &str, help: &str, shape: rune::Shape, on: bool, p: &Pal) -> El {
    let button = el()
        .key(key)
        .role("button")
        .label(label)
        .help(help)
        .size(32.0, 32.0)
        .radius(6.0)
        .center()
        .cursor(Cursor::Pointer)
        .hover(p.hover)
        .press(p.press)
        .child(canvas(shape).key(format!("{key}-glyph")).size(16.0, 16.0));
    if on { button.fill(p.press) } else { button }
}

fn chip(key: &'static str, label: &str, help: &str, p: &Pal) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .help(help)
        .h(28.0)
        .px(10.0)
        .gap(6.0)
        .center_y()
        .radius(6.0)
        .border(1.0, p.border)
        .cursor(Cursor::Pointer)
        .hover(p.hover)
        .press(p.press)
}

fn meters(s: &App, p: &Pal) -> El {
    let bars = s.doc.channels().clamp(1, 2);
    let (bar_h, gap) = if bars == 1 { (8.0, 0.0) } else { (6.0, 3.0) };
    let mut meters = el()
        .key("meters")
        .size(METER_W, 30.0)
        .help("Level while recording and playing")
        .child(canvas(wave::meter(s.meter, bars, METER_W, bar_h, gap)).key("meter-bars").size(METER_W, 15.0).absolute(0.0, if bars == 1 { 3.0 } else { 0.0 }));
    for (i, db) in [-48.0, -36.0, -24.0, -12.0, 0.0f32].into_iter().enumerate() {
        let label = format!("{db:.0}");
        let x = wave::meter_x(db, METER_W) - label.len() as f32 * 2.7;
        meters = meters.child(text(label).key(format!("meter-db-{i}")).font(TINY).color(p.faint).absolute(x.min(METER_W - 6.0), 18.0));
    }
    meters
}

fn bar(s: &App, p: &Pal) -> El {
    let rate = s.doc.rate;
    let tc = |frames: usize| timecode(frames as f64, rate);
    let recording = s.recording();
    let (info, info_color) = match (&s.notice, recording, s.sel) {
        (Some(notice), ..) => (notice.clone(), p.warn),
        (None, Some((_, Some(limit))), _) => (format!("Recording over the selection  ·  stops after {}", tc(limit)), p.rec),
        (None, Some(_), _) => ("Recording".to_owned(), p.rec),
        (None, None, Some((a, b))) => (format!("{} – {}  ·  {} selected", tc(a), tc(b), tc(b - a)), p.muted),
        (None, None, None) => ("No selection".to_owned(), p.faint),
    };
    let readout = col()
        .key("readout")
        .w(0.0)
        .grow(1.0)
        .gap(1.0)
        .child(text(timecode(s.position(), rate)).key("clock").font(CLOCK).color(if recording.is_some() { p.rec } else { p.text }))
        .child(text(info).key("info").font(SMALL).color(info_color).truncate());

    let play = if s.playing() {
        tool("play", "Stop", "Stop (Space)", glyph(Glyph::Stop, p.text), true, p)
    } else {
        tool("play", "Play", "Play the selection, or from the playhead (Space)", glyph(Glyph::Play, p.text), false, p)
    };
    let record = if recording.is_some() {
        tool("record", "Stop recording", "Stop recording (R)", glyph(Glyph::Stop, p.rec), true, p)
    } else if s.sel.is_some() {
        tool("record", "Record over selection", "Record over the selection (R)", glyph(Glyph::Record, p.rec), false, p)
    } else {
        tool("record", "Record", "Record from the playhead (R)", glyph(Glyph::Record, p.rec), false, p)
    };
    let transport = row()
        .key("transport")
        .gap(4.0)
        .center_y()
        .child(tool("to-start", "Go to start", "Go to start (Home)", glyph(Glyph::ToStart, p.text), false, p).on_press_tx(|s: &mut App, tx| s.run(Cmd::ToStart, tx)))
        .child(play.on_press_tx(|s: &mut App, tx| s.run(Cmd::Play, tx)))
        .child(record.on_press_tx(|s: &mut App, tx| s.run(Cmd::Record, tx)))
        .child(
            tool("loop", "Loop", "Loop playback (L)", glyph(Glyph::Loop, if s.looping { p.wave } else { p.muted }), s.looping, p)
                .on_press_tx(|s: &mut App, tx| s.run(Cmd::Loop, tx)),
        )
        .child(el().key("transport-rule").size(1.0, 20.0).ml(6.0).mr(6.0).fill(p.border))
        .child(tool("zoom-out", "Zoom out", "Zoom out (-)", glyph(Glyph::ZoomOut, p.muted), false, p).on_press_tx(|s: &mut App, tx| s.run(Cmd::ZoomOut, tx)))
        .child(tool("zoom-in", "Zoom in", "Zoom in (=)", glyph(Glyph::ZoomIn, p.muted), false, p).on_press_tx(|s: &mut App, tx| s.run(Cmd::ZoomIn, tx)))
        .child(tool("zoom-fit", "Zoom to fit", "Show the whole recording (\\)", glyph(Glyph::Fit, p.muted), s.fit, p).on_press_tx(|s: &mut App, tx| s.run(Cmd::ZoomFit, tx)));

    let device = match (&s.device, s.default_device.is_empty()) {
        (Some(name), _) => name.clone(),
        (None, false) => s.default_device.clone(),
        (None, true) => "Default input".to_owned(),
    };
    // A narrow window keeps the microphone button and drops its name.
    let roomy = s.wave_w + GUTTER >= 980.0;
    let mut mic = chip("device-chip", "Input device", &format!("Microphone: {device}"), p)
        .on_press(|s: &mut App| s.toggle_device_menu())
        .child(canvas(glyph(Glyph::Mic, p.muted)).key("device-glyph").size(16.0, 16.0));
    if roomy {
        mic = mic.max_w(170.0).child(text(device).key("device-name").font(UI).color(p.text).truncate());
    } else {
        mic = mic.px(6.0).gap(0.0);
    }
    let mic = mic.child(canvas(glyph(Glyph::Chevron, p.faint)).key("device-chevron").size(16.0, 16.0));
    let io = row().key("io").w(0.0).grow(1.0).justify_end().center_y().gap(12.0).child(meters(s, p)).child(mic);
    row().key("bar").h(BAR).w_full().px(14.0).gap(12.0).center_y().child(readout).child(transport).child(io)
}

fn device_menu(s: &App, p: &Pal) -> El {
    let mut menu = col()
        .key("device-menu")
        .role("menu")
        .w(290.0)
        .padding(4.0)
        .gap(1.0)
        .radius(8.0)
        .fill(p.panel)
        .border(1.0, p.border)
        .shadow(8.0, 24.0, p.shadow)
        .anchored("device-chip", Side::Top, Align::End, 8.0)
        .modal(true, |s: &mut App| s.device_menu = false);
    let default = if s.default_device.is_empty() { "System default".to_owned() } else { format!("System default ({})", s.default_device) };
    let rows = std::iter::once((None, default)).chain(s.devices.iter().map(|d| (Some(d.clone()), d.clone())));
    for (i, (value, label)) in rows.enumerate() {
        let on = s.device == value;
        menu = menu.child(
            row().key(format!("device-{i}"))
                .role("menuitem")
                .label(label.clone())
                .h(28.0)
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(5.0)
                .cursor(Cursor::Pointer)
                .hover(p.hover)
                .on_press(move |s: &mut App| {
                    s.device = value.clone();
                    s.device_menu = false;
                })
                .child(el().key(format!("device-dot-{i}")).size(6.0, 6.0).radius(3.0).fill(if on { p.wave } else { Color::TRANSPARENT }))
                .child(text(label).key(format!("device-label-{i}")).font(UI).color(if on { p.text } else { p.muted }).truncate()),
        );
    }
    menu
}

fn pill(key: &'static str, label: &str, primary: bool, p: &Pal) -> El {
    let (fill, ink) = if primary { (p.text, p.chrome) } else { (p.press, p.text) };
    row()
        .key(key)
        .role("button")
        .label(label)
        .h(26.0)
        .px(12.0)
        .center_y()
        .radius(6.0)
        .fill(fill)
        .cursor(Cursor::Pointer)
        .child(text(label).key(format!("{key}-label")).font(UI_MED).color(ink))
}

/// Asked before unsaved audio would be lost.
fn confirm(s: &App, p: &Pal) -> El {
    let before = match s.pending {
        Some(After::New) => "before starting a new one",
        Some(After::Open) => "before opening another",
        _ => "before closing",
    };
    row()
        .key("confirm")
        .h(44.0)
        .w_full()
        .px(16.0)
        .gap(8.0)
        .center_y()
        .fill(p.panel)
        .child(text(format!("“{}” has unsaved audio. Save it {before}?", s.doc.name())).key("confirm-text").font(UI_MED).color(p.text).grow(1.0))
        .child(pill("confirm-cancel", "Cancel", false, p).on_press(|s: &mut App| s.pending = None))
        .child(pill("confirm-discard", "Don’t Save", false, p).on_press_tx(|s: &mut App, tx| {
            s.discard(tx);
            tx.instant();
        }))
        .child(pill("confirm-save", "Save…", true, p).on_press_tx(|s: &mut App, tx| {
            s.save(tx);
            tx.instant();
        }))
}