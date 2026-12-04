//! The sound card in a browser, with `audio.rs`'s face: playback through the page's Web Audio, and
//! an input that makes its take up as it records (a voice-like signal, as `demo::speech` makes),
//! so the demo records without a microphone or a permission prompt. The device menu names it
//! (`demo::SIMULATED_INPUT`). Everything here runs on the page's one thread.

use std::cell::RefCell;
use std::sync::Arc;

use rune::time::Instant;
use wasm_bindgen::JsValue;
use web_sys::{AudioBufferSourceNode, AudioContext};

use crate::buf::Buf;
use crate::demo::SIMULATED_INPUT;

/// The simulated input's rate; it records one channel.
const RATE: u32 = 48_000;
/// The most a meter reading scans, in frames, however long the UI took to ask.
const PEAK_SPAN: f64 = 4_800.0;

#[derive(Default)]
pub struct Engine {
    context: Option<AudioContext>,
    voice: RefCell<Option<Voice>>,
    input: Option<Input>,
    /// Made by the input and not yet drained.
    pending: Vec<f32>,
    spare: Vec<f32>,
    takes: u32,
}

/// What is playing: frames `from..to` of `buf`, in the context's clock.
struct Voice {
    context: AudioContext,
    node: AudioBufferSourceNode,
    buf: Arc<Buf>,
    rate: f64,
    from: usize,
    to: usize,
    looping: bool,
    /// The context time at which frame `from` played (or would have).
    t0: f64,
    /// How far `take_peaks` has read, in frames since `t0`.
    peaked: f64,
}

impl Voice {
    /// Frames played since `t0`, unwrapped.
    fn played(&self) -> f64 {
        ((self.context.current_time() - self.t0) * self.rate).max(0.0)
    }

    fn frames(&self) -> f64 {
        (self.to - self.from) as f64
    }

    /// Where in `from..to` the frame `played` frames in is.
    fn at(&self, played: f64) -> f64 {
        if self.looping { played.rem_euclid(self.frames()) } else { played.min(self.frames()) }
    }
}

struct Input {
    started: Instant,
    made: usize,
    voice: Speech,
}

fn js(e: JsValue) -> String {
    e.as_string().unwrap_or_else(|| format!("{e:?}"))
}

impl Engine {
    /// The one input there is.
    pub fn devices() -> (Vec<String>, String) {
        (vec![SIMULATED_INPUT.to_owned()], SIMULATED_INPUT.to_owned())
    }

    /// Starts the simulated input: it makes its take as the clock runs, one channel at 48 kHz.
    pub fn record(&mut self, _device: Option<&str>) -> Result<(u32, usize), String> {
        self.stop_record();
        self.pending.clear();
        self.takes = self.takes.wrapping_add(1);
        self.input = Some(Input { started: Instant::now(), made: 0, voice: Speech::new(21 + 7 * self.takes) });
        Ok((RATE, 1))
    }

    pub fn stop_record(&mut self) {
        self.make();
        self.input = None;
    }

    /// The input's take up to now, into `pending`.
    fn make(&mut self) {
        let Some(input) = self.input.as_mut() else { return };
        let due = (input.started.elapsed().as_secs_f64() * RATE as f64) as usize;
        // At most a second at a time: a tab that slept catches up over a few frames.
        let n = due.saturating_sub(input.made).min(RATE as usize);
        self.pending.extend((0..n).map(|_| input.voice.next()));
        input.made += n;
    }

    /// Everything recorded since the last call (one channel, so interleaved is plain).
    pub fn drain(&mut self) -> &[f32] {
        self.make();
        self.spare.clear();
        std::mem::swap(&mut self.pending, &mut self.spare);
        &self.spare
    }

    fn context(&mut self) -> Result<AudioContext, String> {
        if let Some(context) = &self.context {
            return Ok(context.clone());
        }
        let context = AudioContext::new().map_err(|e| format!("This browser can't play audio: {}", js(e)))?;
        self.context = Some(context.clone());
        Ok(context)
    }

    /// Plays frames `from..to` of `buf` (recorded at `rate`); Web Audio resamples to the speakers.
    pub fn play(&mut self, buf: Arc<Buf>, rate: u32, from: usize, to: usize, looping: bool) -> Result<(), String> {
        self.stop_play();
        if buf.channels() == 0 || to <= from {
            return Err("Nothing to play".into());
        }
        let context = self.context()?;
        // A page's audio starts only after a click or a key, and Play is always one.
        let _ = context.resume();
        let channels = buf.channels().min(2);
        let audio = context.create_buffer(channels as u32, (to - from) as u32, rate as f32).map_err(js)?;
        for (c, samples) in buf.ch.iter().take(channels).enumerate() {
            audio.copy_to_channel(&samples[from..to], c as i32).map_err(js)?;
        }
        let node = context.create_buffer_source().map_err(js)?;
        node.set_buffer(Some(&audio));
        node.set_loop(looping);
        node.connect_with_audio_node(&context.destination()).map_err(js)?;
        node.start().map_err(js)?;
        let t0 = context.current_time();
        *self.voice.borrow_mut() = Some(Voice { context, node, buf, rate: rate as f64, from, to, looping, t0, peaked: 0.0 });
        Ok(())
    }

    pub fn stop_play(&mut self) {
        if let Some(voice) = self.voice.borrow_mut().take() {
            let node: &web_sys::AudioScheduledSourceNode = voice.node.as_ref();
            let _ = node.stop();
            voice.node.disconnect().ok();
        }
    }

    /// False once playback has run past its end (and isn't looping).
    pub fn playing(&self) -> bool {
        self.voice.borrow().as_ref().is_some_and(|v| v.looping || v.played() < v.frames())
    }

    pub fn set_looping(&self, looping: bool) {
        let mut voice = self.voice.borrow_mut();
        let Some(v) = voice.as_mut() else { return };
        // The voice keeps playing from where it is; its clock restarts there.
        let at = v.at(v.played());
        v.t0 = v.context.current_time() - at / v.rate;
        v.peaked = at;
        v.looping = looping;
        v.node.set_loop(looping);
    }

    /// Playback position in file frames.
    pub fn position(&self) -> f64 {
        self.voice.borrow().as_ref().map_or(0.0, |v| v.from as f64 + v.at(v.played()))
    }

    /// The loudest sample played per side since the last call.
    pub fn take_peaks(&self) -> [f32; 2] {
        let mut voice = self.voice.borrow_mut();
        let Some(v) = voice.as_mut() else { return [0.0; 2] };
        let now = v.played();
        let since = v.peaked.max(now - PEAK_SPAN);
        v.peaked = now;
        let mut peak = [0.0f32; 2];
        let channels = v.buf.channels();
        let mut f = since;
        while f < now {
            let i = v.from + v.at(f) as usize;
            for (c, p) in peak.iter_mut().enumerate() {
                let sample = v.buf.ch[c.min(channels - 1)].get(i).copied().unwrap_or(0.0);
                *p = p.max(sample.abs());
            }
            f += 1.0;
        }
        peak
    }
}

/// A voice-like signal made one sample at a time: bursts of a few harmonics with pauses between
/// syllables and, now and then, longer ones.
struct Speech {
    rng: u32,
    n: usize,
    /// The next or current burst: its first sample, length, loudness and pitch.
    start: usize,
    len: usize,
    gain: f32,
    pitch: f32,
}

impl Speech {
    fn new(seed: u32) -> Speech {
        Speech { rng: seed, n: 0, start: (RATE as f32 * 0.35) as usize, len: 1, gain: 0.0, pitch: 0.0 }
    }

    fn rand(&mut self) -> f32 {
        self.rng = self.rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.rng >> 8) as f32 / 16_777_216.0
    }

    fn next(&mut self) -> f32 {
        let rate = RATE as f32;
        let i = self.n;
        self.n += 1;
        if i < self.start {
            return 0.0;
        }
        if i == self.start {
            self.len = (rate * (0.09 + self.rand() * 0.3)) as usize;
            self.gain = 0.25 + self.rand() * 0.6;
            self.pitch = 110.0 + self.rand() * 140.0;
        }
        let k = i - self.start;
        let (t, x) = (k as f32 / rate, k as f32 / self.len as f32);
        let env = (x * 9.0).min(1.0) * (1.0 - x).powf(1.6);
        let w = std::f32::consts::TAU * self.pitch * t;
        let tone = w.sin() * 0.55 + (w * 2.0).sin() * 0.25 + (w * 3.1).sin() * 0.14 + (w * 5.3).sin() * 0.08;
        let v = (tone + (self.rand() - 0.5) * 0.25) * env * self.gain;
        if k + 1 >= self.len {
            let gap = if self.rand() < 0.16 { 0.5 + self.rand() * 0.5 } else { 0.02 + self.rand() * 0.08 };
            self.start = i + 1 + (rate * gap) as usize;
        }
        v
    }
}