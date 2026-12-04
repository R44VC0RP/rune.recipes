//! Demo audio: the take rune.recipes shows (`web`), made-up audio for the other headless
//! snapshots, and `--probe`: the sound card and the file code without a window.

#[cfg(not(target_arch = "wasm32"))]
use std::time::{Duration, Instant};

#[cfg(not(target_arch = "wasm32"))]
use crate::audio::Engine;
#[cfg(not(target_arch = "wasm32"))]
use crate::buf::{self, Buf, Depth};
use crate::buf::Doc;
use crate::App;
#[cfg(not(target_arch = "wasm32"))]
use crate::{After, Transport};

/// Speech-shaped noise: bursts of a few harmonics with pauses between phrases.
#[cfg(not(target_arch = "wasm32"))]
fn speech(rate: u32, seconds: f32, seed: u32) -> Vec<f32> {
    let mut rng = seed;
    let mut next = move || {
        rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (rng >> 8) as f32 / 16_777_216.0
    };
    let n = (rate as f32 * seconds) as usize;
    let mut out = vec![0.0f32; n];
    let mut at = (rate as f32 * 0.35) as usize;
    while at < n {
        let len = (rate as f32 * (0.09 + next() * 0.3)) as usize;
        let gain = 0.25 + next() * 0.6;
        let pitch = 110.0 + next() * 140.0;
        for i in 0..len.min(n - at) {
            let t = i as f32 / rate as f32;
            let x = i as f32 / len as f32;
            let env = (x * 9.0).min(1.0) * (1.0 - x).powf(1.6);
            let w = std::f32::consts::TAU * pitch * t;
            let tone = w.sin() * 0.55 + (w * 2.0).sin() * 0.25 + (w * 3.1).sin() * 0.14 + (w * 5.3).sin() * 0.08;
            out[at + i] += (tone + (next() - 0.5) * 0.25) * env * gain;
        }
        // A short gap between syllables, a longer one now and then.
        at += len + (rate as f32 * if next() < 0.16 { 0.5 + next() * 0.5 } else { 0.02 + next() * 0.08 }) as usize;
    }
    out
}

#[cfg(not(target_arch = "wasm32"))]
fn demo(s: &mut App) {
    let rate = 48_000;
    let left = speech(rate, 14.0, 7);
    let right: Vec<f32> = left.iter().zip(speech(rate, 14.0, 7)).map(|(l, r)| l * 0.35 + r * 0.6).collect();
    s.doc = Doc::with(rate, vec![left, right], None);
    s.doc.dirty = true;
    s.sel = Some((rate as usize * 42 / 10, rate as usize * 68 / 10));
    s.playhead = rate as usize * 42 / 10;
    s.default_device = "MacBook Pro Microphone".into();
    s.devices = vec!["MacBook Pro Microphone".into(), "Shure MV7+".into(), "Scarlett 2i2 USB".into()];
}

/// The browser build's input (`web_audio.rs`): a take made up as it records, as `speech` is.
pub const SIMULATED_INPUT: &str = "Simulated input";

/// The take rune.recipes opens: a short voiceover in Ryan's voice (made with his own voice clone),
/// with a two-second pause in the middle for the visitor to find, select and delete. Ogg Vorbis,
/// 24 kHz mono at about 48 kb/s, made from a 48 kHz WAV with libvorbis at quality 4: the voice has
/// next to nothing above 12 kHz, and the file adds about 130 KB to the page. It is decoded here, in the window and in the browser alike, so
/// the still and the live app show the same samples.
const TAKE: &[u8] = include_bytes!("../assets/take.ogg");

/// `TAKE` decoded: its rate and its one channel.
fn take() -> (u32, Vec<f32>) {
    let Ok(mut ogg) = lewton::inside_ogg::OggStreamReader::new(std::io::Cursor::new(TAKE)) else {
        return (48_000, Vec::new());
    };
    let rate = ogg.ident_hdr.audio_sample_rate;
    let mut samples = Vec::with_capacity(rate as usize * 22);
    while let Ok(Some(packet)) = ogg.read_dec_packet_generic::<Vec<Vec<f32>>>() {
        samples.extend(packet.into_iter().next().unwrap_or_default());
    }
    (rate, samples)
}

/// What rune.recipes shows: the take as a file named for what it is, the playhead at its start so
/// Play plays it from the top, and the browser build's input, which is simulated
/// (`web_audio.rs`). Its still is `docs/still.png`; the browser build starts from the same state.
pub fn web(s: &mut App) {
    let (rate, take) = take();
    s.doc = Doc::with(rate, vec![take], Some("take 14 (the good one).wav".into()));
    s.default_device = SIMULATED_INPUT.into();
    s.devices = vec![SIMULATED_INPUT.into()];
}

#[cfg(not(target_arch = "wasm32"))]
fn recording(s: &mut App) {
    demo(s);
    let rate = s.doc.rate as usize;
    let take = speech(s.doc.rate, 1.9, 21);
    s.take = Buf::from_planar(vec![take.clone(), take]);
    s.take_rate = s.doc.rate;
    s.transport = Transport::Recording { start: rate * 42 / 10, limit: Some(rate * 26 / 10) };
    s.meter = [0.42, 0.36];
}

#[cfg(not(target_arch = "wasm32"))]
fn zoomed(s: &mut App) {
    demo(s);
    s.sel = None;
    s.fit = false;
    s.zoom = 0.11;
    s.scroll = 48_000.0 * 0.44;
    s.playhead = (48_000.0 * 0.4412) as usize;
}

#[cfg(not(target_arch = "wasm32"))]
pub const SCENES: &[(&str, fn(&mut App))] = &[
    ("demo", demo),
    ("web", web),
    ("recording", recording),
    ("zoomed", zoomed),
    ("devices", |s| {
        demo(s);
        s.device_menu = true;
    }),
    ("unsaved", |s| {
        demo(s);
        s.pending = Some(After::Close);
    }),
    ("mono", |s| {
        s.doc = Doc::with(44_100, vec![speech(44_100, 6.0, 3)], Some("/tmp/Voice memo.wav".into()));
        s.playhead = 44_100;
        s.fit = false;
        s.zoom = 120.0;
        s.scroll = 30_000.0;
    }),
];

/// `howl --probe`: edits and WAV files round-trip, the default microphone delivers samples,
/// and the default output plays (silence) to its end.
#[cfg(not(target_arch = "wasm32"))]
pub fn probe() {
    let rate = 48_000;
    let mut doc = Doc::with(rate, vec![speech(rate, 2.0, 1), speech(rate, 2.0, 2)], None);
    let original = doc.buf.ch.clone();

    // Edits undo back to the same samples.
    let nothing = doc.nothing();
    doc.edit(vec![(10_000, 5_000, nothing)]);
    doc.edit(vec![(20_000, 300, vec![vec![0.5; 9_000], vec![-0.5; 9_000]])]);
    let edited = doc.len();
    doc.undo();
    doc.undo();
    println!("edits: {} -> {edited} -> {} frames, undo restores samples: {}", original[0].len(), doc.len(), doc.buf.ch == original);
    doc.redo();
    doc.redo();
    println!("redo: {} frames (expected {edited})", doc.len());
    let (lo, hi) = (original[0].iter().cloned().fold(f32::MAX, f32::min), original[0].iter().cloned().fold(f32::MIN, f32::max));
    let peaks = Buf::from_planar(original.clone()).minmax(0, 3, original[0].len() - 5);
    println!("peak cache: {peaks:?} vs scan [{lo}, {hi}]");

    // WAV files read back what was written.
    let dir = std::env::temp_dir();
    for depth in [Depth::I16, Depth::I24, Depth::F32] {
        let path = dir.join(format!("howl-probe-{}.wav", depth.label().replace(' ', "-")));
        let saved = buf::save_wav(&path, rate, &original, depth);
        let back = buf::load_wav(&path);
        let worst = back.as_ref().ok().map(|(_, ch)| {
            ch.iter().zip(&original).flat_map(|(a, b)| a.iter().zip(b).map(|(x, y)| (x - y).abs())).fold(0.0f32, f32::max)
        });
        let size = std::fs::metadata(&path).map_or(0, |m| m.len());
        println!("wav {}: save {saved:?}, read rate {:?}, {size} bytes, worst error {worst:?}", depth.label(), back.as_ref().ok().map(|b| b.0));
        let _ = std::fs::remove_file(&path);
    }

    // The microphone: one second.
    let (devices, default) = Engine::devices();
    println!("inputs: {devices:?}, default {default:?}");
    let mut engine = Engine::default();
    match engine.record(None) {
        Ok((rate, channels)) => {
            std::thread::sleep(Duration::from_millis(1000));
            engine.stop_record();
            let data = engine.drain();
            let peak = data.iter().fold(0.0f32, |m, x| m.max(x.abs()));
            println!("record: {rate} Hz, {channels} ch, {} frames in 1 s, peak {peak:.4}", data.len() / channels);
        }
        Err(e) => println!("record: failed: {e}"),
    }

    // The speaker: half a second of silence, to its end.
    let silence = std::sync::Arc::new(Buf::from_planar(vec![vec![0.0; rate as usize / 2]; 2]));
    match engine.play(silence, rate, 0, rate as usize / 2, false) {
        Ok(()) => {
            let t0 = Instant::now();
            let mut mid = 0.0;
            while engine.playing() && t0.elapsed() < Duration::from_secs(3) {
                std::thread::sleep(Duration::from_millis(20));
                if mid == 0.0 && t0.elapsed() > Duration::from_millis(200) {
                    mid = engine.position();
                }
            }
            println!("play: position {mid:.0} at ~0.2 s, {:.0} at the end, finished in {:.2} s", engine.position(), t0.elapsed().as_secs_f32());
            engine.stop_play();
        }
        Err(e) => println!("play: failed: {e}"),
    }

    // The app's own transport, without its window: record, punch into a selection, play it.
    let mut app = App::init();
    let run = |app: &mut App, limit: Duration| {
        let t0 = Instant::now();
        while app.transport != Transport::Stopped && t0.elapsed() < limit {
            std::thread::sleep(Duration::from_millis(30));
            app.tick();
        }
        t0.elapsed().as_secs_f32()
    };
    app.toggle_record();
    run(&mut app, Duration::from_millis(700));
    app.toggle_record();
    let (rate, len) = (app.doc.rate as usize, app.doc.len());
    println!("app record: {len} frames at {rate} Hz, {} ch, unsaved {}, notice {:?}", app.doc.channels(), app.unsaved(), app.notice);
    app.set_range(rate / 10, rate * 3 / 10);
    app.toggle_record();
    let took = run(&mut app, Duration::from_secs(3));
    println!("app punch: stopped by itself after {took:.2} s, length {} (was {len}), selection {:?}, playhead {}", app.doc.len(), app.sel, app.playhead);
    app.play();
    let started = app.transport;
    let took = run(&mut app, Duration::from_secs(3));
    println!("app play: {started:?} ran {took:.2} s, now {:?}, playhead {}", app.transport, app.playhead);
    app.undo();
    app.undo();
    println!("app undo x2: {} frames", app.doc.len());
}
