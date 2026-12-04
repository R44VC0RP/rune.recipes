//! Howl: a small full-quality audio recorder with a waveform editor. UI in Rune.
//!
//! Drag across the waveform to select, Space plays the selection (or from the playhead), and R
//! records: over the selection when there is one, otherwise from the playhead on.
//!
//! The app is this library: `main.rs` runs it in a window, and `web/` builds it for the
//! browser (wasm32 + WebGPU, `web.rs`), where the sound card is the page's (`web_audio.rs`).

#[cfg_attr(target_arch = "wasm32", path = "web_audio.rs")]
mod audio;
mod buf;
mod demo;
mod view;
mod wave;
#[cfg(target_arch = "wasm32")]
mod web;

use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(not(target_arch = "wasm32"))]
use rune::FileDialogOptions;
use rune::{Key, KeyEvent, Tx};

use audio::Engine;
use buf::{Buf, Depth, Doc};

/// The closest zoom: 32 points per sample.
const MIN_SPP: f64 = 1.0 / 32.0;

/// The window's size when it opens, and the smallest it can be, in points. The browser build lays
/// the app out at `SIZE` too when it shows in place of its still (`web.rs`).
pub const SIZE: (f32, f32) = (1100.0, 580.0);
pub const MIN_SIZE: (f32, f32) = (760.0, 380.0);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Transport {
    Stopped,
    /// Playing; `from` is where the playhead returns when it stops.
    Playing { from: usize },
    /// Recording a take that lands at `start`, at most `limit` frames long (a selection).
    Recording { start: usize, limit: Option<usize> },
}

/// What was asked for while the recording had unsaved audio.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum After {
    Close,
    Quit,
    New,
    Open,
}

pub struct App {
    pub doc: Doc,
    pub transport: Transport,
    /// Frames, in the file's rate.
    pub playhead: usize,
    pub sel: Option<(usize, usize)>,
    /// The fixed end of the selection being dragged.
    anchor: usize,
    /// The take being recorded, at `take_rate`, before it lands in the file.
    pub take: Buf,
    pub take_rate: u32,
    pub play_pos: f64,
    pub looping: bool,
    /// The whole file fits the width (until the first zoom).
    pub fit: bool,
    zoom: f64,
    scroll: f64,
    /// The waveform area's size in points, as last laid out.
    pub wave_w: f32,
    pub wave_h: f32,
    pub meter: [f32; 2],
    pub depth: Depth,
    pub devices: Vec<String>,
    pub default_device: String,
    /// The chosen input; `None` follows the system default.
    pub device: Option<String>,
    pub device_menu: bool,
    pub notice: Option<String>,
    pub pending: Option<After>,
    engine: Engine,
    /// False in headless runs, which never open a sound device.
    live: bool,
}

impl App {
    pub fn init() -> App {
        App {
            doc: Doc::new(48_000, 2),
            transport: Transport::Stopped,
            playhead: 0,
            sel: None,
            anchor: 0,
            take: Buf::new(0),
            take_rate: 48_000,
            play_pos: 0.0,
            looping: false,
            fit: true,
            zoom: 1.0,
            scroll: 0.0,
            wave_w: 1060.0,
            wave_h: 400.0,
            meter: [0.0; 2],
            depth: Depth::I24,
            devices: Vec::new(),
            default_device: String::new(),
            device: None,
            device_menu: false,
            notice: None,
            pending: None,
            engine: Engine::default(),
            live: windowed(),
        }
    }

    pub fn recording(&self) -> Option<(usize, Option<usize>)> {
        match self.transport {
            Transport::Recording { start, limit } => Some((start, limit)),
            _ => None,
        }
    }

    pub fn playing(&self) -> bool {
        matches!(self.transport, Transport::Playing { .. })
    }

    /// The take's length so far, in file frames.
    pub fn take_frames(&self) -> usize {
        (self.take.len() as f64 * self.doc.rate as f64 / self.take_rate.max(1) as f64) as usize
    }

    /// The file's length, counting a take still being recorded past its end.
    pub fn total(&self) -> usize {
        let head = self.recording().map_or(0, |(start, _)| start + self.take_frames());
        self.doc.len().max(head)
    }

    /// Where the transport is: the play position, the record head, or the playhead at rest.
    pub fn position(&self) -> f64 {
        match self.transport {
            Transport::Playing { .. } => self.play_pos,
            Transport::Recording { start, .. } => (start + self.take_frames()) as f64,
            Transport::Stopped => self.playhead as f64,
        }
    }

    // View: frames per point and the first frame shown.

    fn fit_spp(&self) -> f64 {
        // An empty file shows ten seconds of ruler.
        let frames = if self.total() == 0 { self.doc.rate as usize * 10 } else { self.total() };
        frames as f64 / self.wave_w.max(1.0) as f64
    }

    pub fn spp(&self) -> f64 {
        if self.fit { self.fit_spp() } else { self.zoom }
    }

    pub fn start(&self) -> f64 {
        if self.fit { 0.0 } else { self.scroll }
    }

    pub fn px(&self, frame: f64) -> f32 {
        ((frame - self.start()) / self.spp()) as f32
    }

    pub fn frame_at(&self, px: f32) -> usize {
        (self.start() + px as f64 * self.spp()).round().clamp(0.0, self.total() as f64) as usize
    }

    fn set_view(&mut self, spp: f64, start: f64) {
        if spp >= self.fit_spp() {
            self.fit = true;
            return;
        }
        self.fit = false;
        self.zoom = spp.max(MIN_SPP);
        let room = self.total() as f64 - self.wave_w as f64 * self.zoom;
        self.scroll = start.clamp(0.0, room.max(0.0));
    }

    /// Zooms by `factor` keeping the frame under `px` where it is.
    pub fn zoom_about(&mut self, px: f32, factor: f64) {
        let frame = self.start() + px as f64 * self.spp();
        let spp = (self.spp() / factor).max(MIN_SPP);
        self.set_view(spp, frame - px as f64 * spp);
    }

    pub fn zoom_step(&mut self, factor: f64) {
        // Around the playhead when it is on screen, else the middle.
        let x = self.px(self.position());
        let px = if (0.0..=self.wave_w).contains(&x) { x } else { self.wave_w * 0.5 };
        self.zoom_about(px, factor);
    }

    pub fn zoom_fit(&mut self) {
        self.fit = true;
    }

    pub fn scroll_px(&mut self, px: f32) {
        if !self.fit {
            self.set_view(self.zoom, self.scroll + px as f64 * self.zoom);
        }
    }

    /// Centres the view on `frame` (the overview strip).
    pub fn centre_on(&mut self, frame: f64) {
        if !self.fit {
            self.set_view(self.zoom, frame - self.wave_w as f64 * self.zoom * 0.5);
        }
    }

    /// Pages the view so a moving head stays on screen.
    fn follow(&mut self, frame: f64) {
        if self.fit {
            return;
        }
        let x = self.px(frame);
        if x < 0.0 || x > self.wave_w {
            self.set_view(self.zoom, frame - self.wave_w as f64 * self.zoom * 0.05);
        }
    }

    // Selection and playhead.

    pub fn set_range(&mut self, a: usize, b: usize) {
        let (a, b) = (a.min(b), a.max(b));
        self.sel = (b > a).then_some((a, b));
        self.playhead = a;
    }

    pub fn select_all(&mut self) {
        self.set_range(0, self.doc.len());
    }

    pub fn move_playhead(&mut self, frame: usize) {
        self.playhead = frame.min(self.doc.len());
        self.follow(self.playhead as f64);
    }

    /// Keeps the playhead, selection and view inside the file after it changed length.
    fn settle(&mut self) {
        let len = self.doc.len();
        self.playhead = self.playhead.min(len);
        self.sel = self.sel.map(|(a, b)| (a.min(len), b.min(len))).filter(|(a, b)| a < b);
        if !self.fit {
            self.set_view(self.zoom, self.scroll);
        }
    }

    // Transport.

    pub fn toggle_play(&mut self) {
        match self.transport {
            Transport::Recording { .. } => self.stop_record(),
            Transport::Playing { .. } => self.stop_play(),
            Transport::Stopped => self.play(),
        }
    }

    /// Plays the selection, or from the playhead to the end.
    pub fn play(&mut self) {
        let len = self.doc.len();
        if len == 0 || !self.live {
            return;
        }
        let (from, to) = self.sel.unwrap_or((if self.playhead >= len { 0 } else { self.playhead }, len));
        match self.engine.play(self.doc.buf.clone(), self.doc.rate, from, to, self.looping) {
            Ok(()) => {
                self.transport = Transport::Playing { from };
                self.play_pos = from as f64;
                self.notice = None;
            }
            Err(e) => self.notice = Some(e),
        }
    }

    /// Stops playback; the playhead goes back to where it started, ready to play again.
    pub fn stop_play(&mut self) {
        self.engine.stop_play();
        if let Transport::Playing { from } = self.transport {
            self.playhead = from.min(self.doc.len());
            self.transport = Transport::Stopped;
        }
    }

    pub fn toggle_loop(&mut self) {
        self.looping = !self.looping;
        self.engine.set_looping(self.looping);
    }

    pub fn toggle_record(&mut self) {
        if self.recording().is_some() {
            return self.stop_record();
        }
        self.stop_play();
        if !self.live {
            return;
        }
        // Over the selection when there is one, else from the playhead on.
        let (start, limit) = match self.sel {
            Some((a, b)) => (a, Some(b - a)),
            None => (self.playhead.min(self.doc.len()), None),
        };
        match self.engine.record(self.device.as_deref()) {
            Ok((rate, channels)) => {
                if self.doc.len() == 0 {
                    // An empty file takes the microphone's own rate and channels.
                    let path = self.doc.path.take();
                    self.doc = Doc::with(rate, vec![Vec::new(); channels], path);
                }
                self.take = Buf::new(channels);
                self.take_rate = rate;
                self.transport = Transport::Recording { start, limit };
                self.notice = None;
            }
            Err(e) => self.notice = Some(e),
        }
    }

    /// Moves captured samples into the take; returns how loud each side was.
    fn pull(&mut self) -> [f32; 2] {
        let channels = self.take.channels();
        let data = self.engine.drain();
        if channels == 0 || data.is_empty() {
            return [0.0; 2];
        }
        let mut planar = vec![Vec::with_capacity(data.len() / channels); channels];
        let mut peak = [0.0f32; 2];
        for frame in data.chunks_exact(channels) {
            for (c, x) in frame.iter().enumerate() {
                planar[c].push(*x);
                peak[c] = peak[c].max(x.abs());
            }
        }
        if channels == 1 {
            peak[1] = peak[0];
        }
        self.take.append(&planar);
        peak
    }

    /// Stops recording and lands the take in the file, over what was there.
    pub fn stop_record(&mut self) {
        let Some((start, limit)) = self.recording() else { return };
        self.engine.stop_record();
        self.pull();
        self.transport = Transport::Stopped;
        let take = std::mem::take(&mut self.take);
        let mut data = take.ch;
        if self.take_rate != self.doc.rate {
            data = data.iter().map(|c| buf::resample(c, self.take_rate, self.doc.rate)).collect();
        }
        let mut data = buf::conform(data, self.doc.channels());
        if let Some(limit) = limit {
            data.iter_mut().for_each(|c| c.truncate(limit));
        }
        let len = data.first().map_or(0, Vec::len);
        if len == 0 {
            return;
        }
        let start = start.min(self.doc.len());
        let replaced = len.min(self.doc.len() - start);
        self.doc.edit(vec![(start, replaced, data)]);
        // A punch keeps its range selected, so Space auditions it and R takes it again.
        self.sel = limit.map(|_| (start, start + len));
        self.playhead = start;
        self.settle();
    }

    fn halt(&mut self) {
        self.stop_record();
        self.stop_play();
    }

    // Edits.

    pub fn delete(&mut self) {
        let Some((a, b)) = self.sel else { return };
        self.halt();
        let nothing = self.doc.nothing();
        self.doc.edit(vec![(a, b - a, nothing)]);
        self.sel = None;
        self.playhead = a;
        self.settle();
    }

    /// Keeps only the selection.
    pub fn crop(&mut self) {
        let Some((a, b)) = self.sel else { return };
        self.halt();
        let len = self.doc.len();
        let nothing = self.doc.nothing();
        self.doc.edit(vec![(b, len - b, nothing.clone()), (0, a, nothing)]);
        self.sel = None;
        self.playhead = 0;
        self.fit = true;
        self.settle();
    }

    pub fn undo(&mut self) {
        self.halt();
        if self.doc.undo() {
            self.settle();
        }
    }

    pub fn redo(&mut self) {
        self.halt();
        if self.doc.redo() {
            self.settle();
        }
    }

    // Files.

    fn reset(&mut self) {
        self.halt();
        self.doc = Doc::new(self.doc.rate, self.doc.channels().max(1));
        self.playhead = 0;
        self.sel = None;
        self.fit = true;
        self.notice = None;
    }

    pub fn open_path(&mut self, path: &Path) {
        self.halt();
        match buf::load_wav(path) {
            Ok((rate, ch)) => {
                self.doc = Doc::with(rate, ch, Some(path.to_owned()));
                self.playhead = 0;
                self.sel = None;
                self.fit = true;
                self.notice = None;
            }
            Err(e) => self.notice = Some(format!("Couldn't open {}: {e}", path.display())),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn save_to(&mut self, path: &Path) -> bool {
        match buf::save_wav(path, self.doc.rate, &self.doc.buf.ch, self.depth) {
            Ok(()) => {
                self.doc.path = Some(path.to_owned());
                self.doc.dirty = false;
                self.notice = None;
                true
            }
            Err(e) => {
                self.notice = Some(format!("Couldn't save: {e}"));
                false
            }
        }
    }

    pub fn save(&mut self, tx: &mut Tx) {
        self.halt();
        if self.doc.len() == 0 {
            return;
        }
        // A browser has no file to write over: Save hands the WAV to the browser as a download.
        #[cfg(target_arch = "wasm32")]
        return web::save(self, tx);
        #[cfg(not(target_arch = "wasm32"))]
        match self.doc.path.clone() {
            Some(path) => {
                if self.save_to(&path) {
                    self.resume(tx);
                }
            }
            None => self.save_as(tx),
        }
    }

    pub fn save_as(&mut self, tx: &mut Tx) {
        self.halt();
        if self.doc.len() == 0 {
            return;
        }
        #[cfg(target_arch = "wasm32")]
        return web::save(self, tx);
        #[cfg(not(target_arch = "wasm32"))]
        let options = FileDialogOptions {
            title: "Save Recording".into(),
            directory: self.doc.path.as_ref().and_then(|p| p.parent()).map(Path::to_owned),
            file_name: Some(self.doc.path.as_ref().map_or_else(|| "Untitled.wav".to_owned(), |_| self.doc.name())),
            filters: vec![("WAV audio".into(), vec!["wav".into()])],
        };
        #[cfg(not(target_arch = "wasm32"))]
        tx.save_file(options, |s: &mut App, answer, tx| {
            if let Ok(Some(mut path)) = answer {
                if path.extension().is_none() {
                    path.set_extension("wav");
                }
                if s.save_to(&path) {
                    s.resume(tx);
                }
            }
        });
    }

    fn open_dialog(tx: &mut Tx) {
        // A browser picks a file and hands over its bytes, not a path.
        #[cfg(target_arch = "wasm32")]
        return web::open(tx);
        #[cfg(not(target_arch = "wasm32"))]
        let options = FileDialogOptions {
            title: "Open Audio".into(),
            directory: None,
            file_name: None,
            filters: vec![("WAV audio".into(), vec!["wav".into(), "wave".into()])],
        };
        #[cfg(not(target_arch = "wasm32"))]
        tx.open_file(options, |s: &mut App, answer, _| {
            if let Ok(Some(path)) = answer {
                s.open_path(&path);
            }
        });
    }

    /// Does `after`, first asking about unsaved audio.
    pub fn guard(&mut self, after: After, tx: &mut Tx) {
        self.halt();
        if self.unsaved() {
            self.pending = Some(after);
        } else {
            self.proceed(after, tx);
        }
    }

    pub fn unsaved(&self) -> bool {
        self.doc.dirty && self.doc.len() > 0
    }

    fn proceed(&mut self, after: After, tx: &mut Tx) {
        match after {
            After::Close => tx.close_window(),
            After::Quit => tx.quit(),
            After::New => self.reset(),
            After::Open => App::open_dialog(tx),
        }
    }

    /// After a save: carries on with whatever was waiting on it.
    fn resume(&mut self, tx: &mut Tx) {
        if let Some(after) = self.pending.take() {
            self.proceed(after, tx);
        }
    }

    pub fn discard(&mut self, tx: &mut Tx) {
        let Some(after) = self.pending.take() else { return };
        if after != After::Open {
            self.doc.dirty = false;
        }
        self.proceed(after, tx);
    }

    pub fn drop_file(&mut self, path: PathBuf) {
        if self.unsaved() {
            self.notice = Some("Save this recording first, then drop the file again".into());
        } else {
            self.open_path(&path);
        }
    }

    pub fn toggle_device_menu(&mut self) {
        self.device_menu = !self.device_menu;
        if self.device_menu && self.live {
            (self.devices, self.default_device) = Engine::devices();
        }
    }

    /// One step of a running transport: pulls in what was recorded, follows the play position
    /// and moves the meters. Returns whether the screen changed and how soon to step again.
    pub fn tick(&mut self) -> (bool, Option<Duration>) {
        let mut changed = false;
        let mut again = None;
        let mut level = [0.0f32; 2];
        match self.transport {
            Transport::Recording { start, limit } => {
                level = self.pull();
                changed = true;
                if limit.is_some_and(|limit| self.take_frames() >= limit) {
                    self.stop_record();
                } else {
                    self.follow((start + self.take_frames()) as f64);
                }
                again = Some(Duration::from_millis(33));
            }
            Transport::Playing { .. } => {
                level = self.engine.take_peaks();
                if self.doc.channels() == 1 {
                    level[1] = level[0];
                }
                if self.engine.playing() {
                    let pos = self.engine.position();
                    changed = pos != self.play_pos;
                    self.play_pos = pos;
                    self.follow(pos);
                } else {
                    self.stop_play();
                    changed = true;
                }
                again = Some(Duration::from_millis(16));
            }
            Transport::Stopped => {}
        }
        // Meters jump up and fall back smoothly.
        for (meter, level) in self.meter.iter_mut().zip(level) {
            let next = level.max(*meter * 0.84);
            let next = if next < 0.001 { 0.0 } else { next };
            if next != *meter {
                *meter = next;
                changed = true;
            }
        }
        if again.is_none() && self.meter.iter().any(|m| *m > 0.0) {
            again = Some(Duration::from_millis(33));
        }
        (changed, again)
    }

    pub fn run(&mut self, cmd: Cmd, tx: &mut Tx) {
        match cmd {
            Cmd::New => self.guard(After::New, tx),
            Cmd::Open => self.guard(After::Open, tx),
            Cmd::Save => self.save(tx),
            Cmd::SaveAs => self.save_as(tx),
            Cmd::Undo => self.undo(),
            Cmd::Redo => self.redo(),
            Cmd::SelectAll => self.select_all(),
            Cmd::Delete => self.delete(),
            Cmd::Crop => self.crop(),
            Cmd::Play => self.toggle_play(),
            Cmd::Record => self.toggle_record(),
            Cmd::Loop => self.toggle_loop(),
            Cmd::ToStart => {
                self.stop_play();
                self.sel = None;
                self.move_playhead(0);
            }
            Cmd::ToEnd => {
                self.stop_play();
                self.sel = None;
                self.move_playhead(self.doc.len());
            }
            Cmd::ZoomIn => self.zoom_step(1.6),
            Cmd::ZoomOut => self.zoom_step(1.0 / 1.6),
            Cmd::ZoomFit => self.zoom_fit(),
        }
        tx.instant();
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Cmd {
    New,
    Open,
    Save,
    SaveAs,
    Undo,
    Redo,
    SelectAll,
    Delete,
    Crop,
    Play,
    Record,
    Loop,
    ToStart,
    ToEnd,
    ZoomIn,
    ZoomOut,
    ZoomFit,
}

fn windowed() -> bool {
    !std::env::args().any(|a| {
        matches!(a.as_str(), "--snap" | "--trace" | "--tree" | "--frames" | "--strip" | "--first-pixels" | "--list-scenes" | "--script" | "--video" | "--html")
    })
}

/// The input's name for the bar, once the window is up.
fn setup(s: &mut App, _: rune::Waker) {
    if s.live {
        (s.devices, s.default_device) = Engine::devices();
        // `howl take.wav` opens it.
        if let Some(path) = rune::extra_args().iter().find(|a| !a.starts_with('-')) {
            s.open_path(Path::new(path));
        }
    }
}

/// A WAV opened from Finder or dropped on the Dock icon.
#[cfg(not(target_arch = "wasm32"))]
fn on_open_files(s: &mut App, paths: &[PathBuf], tx: &mut Tx) {
    if let Some(path) = paths.first() {
        s.halt();
        s.drop_file(path.clone());
        tx.instant();
    }
}

/// While the transport runs, steps it and asks for the next frame. Idle, it asks for none.
fn poll(s: &mut App, _: f64, tx: &mut Tx) -> bool {
    let (changed, again) = s.tick();
    if let Some(after) = again {
        tx.wake_after(after);
    }
    if changed {
        tx.instant();
    }
    changed
}

fn on_key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.mods.alt || ev.mods.ctrl {
        return false;
    }
    let shift = ev.mods.shift;
    let cmd = match &ev.key {
        Key::Text(t) => match (t.to_lowercase().as_str(), shift) {
            (" ", false) => Cmd::Play,
            (" ", true) | ("r", _) => Cmd::Record,
            ("l", _) => Cmd::Loop,
            ("=" | "+", _) => Cmd::ZoomIn,
            ("-" | "_", _) => Cmd::ZoomOut,
            ("\\", _) => Cmd::ZoomFit,
            _ => return false,
        },
        Key::Command(c) => match (*c, shift) {
            ('n', _) => Cmd::New,
            ('o', _) => Cmd::Open,
            ('s', false) => Cmd::Save,
            ('s', true) => Cmd::SaveAs,
            ('z', false) => Cmd::Undo,
            ('z', true) => Cmd::Redo,
            ('a', _) => Cmd::SelectAll,
            ('t', _) => Cmd::Crop,
            ('=' | '+', _) => Cmd::ZoomIn,
            ('-', _) => Cmd::ZoomOut,
            ('0', _) => Cmd::ZoomFit,
            _ => return false,
        },
        Key::Backspace | Key::Delete => Cmd::Delete,
        Key::Home => Cmd::ToStart,
        Key::End => Cmd::ToEnd,
        Key::Left | Key::Right => {
            // Nudge the playhead a twentieth of the view.
            let step = (s.spp() * s.wave_w as f64 / 20.0).max(1.0) as usize;
            let at = if ev.key == Key::Left { s.playhead.saturating_sub(step) } else { s.playhead + step };
            s.stop_play();
            s.sel = None;
            s.move_playhead(at);
            tx.instant();
            return true;
        }
        Key::Escape => {
            if s.device_menu {
                s.device_menu = false;
            } else if s.pending.is_some() {
                s.pending = None;
            } else if s.transport != Transport::Stopped {
                s.halt();
            } else {
                s.sel = None;
            }
            tx.instant();
            return true;
        }
        _ => return false,
    };
    // Holding a key down doesn't start and stop the transport over and over.
    if !(tx.key_repeat() && matches!(cmd, Cmd::Play | Cmd::Record | Cmd::Loop)) {
        s.run(cmd, tx);
    }
    true
}

#[cfg(not(target_arch = "wasm32"))]
fn on_close(s: &mut App, _: &mut Tx) -> rune::CloseResponse {
    use rune::CloseResponse;
    s.halt();
    if s.unsaved() {
        s.pending = Some(After::Close);
        CloseResponse::Defer
    } else {
        CloseResponse::Close
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn on_quit(s: &mut App, _: &mut Tx) -> rune::QuitResponse {
    use rune::QuitResponse;
    s.halt();
    if s.unsaved() {
        s.pending = Some(After::Quit);
        QuitResponse::Defer
    } else {
        QuitResponse::Quit
    }
}

/// The macOS menu bar. Every item is also a key in `on_key`, which hears it first.
#[cfg(not(target_arch = "wasm32"))]
fn with_menus(app: rune::App<App>) -> rune::App<App> {
    use rune::{MenuItem, Shortcut};
    fn item(title: &str, menu: &str, keys: &str, action: fn(&mut App, &mut Tx)) -> MenuItem<App> {
        let item = MenuItem::new(title, action).id(format!("{menu}.{title}").to_lowercase()).menu(menu);
        match keys.parse::<Shortcut>() {
            Ok(shortcut) => item.key_equivalent(shortcut).keys_first(),
            Err(_) => item,
        }
    }
    let items = [
        item("New", "File", "mod+n", |s, tx| s.run(Cmd::New, tx)),
        item("Open…", "File", "mod+o", |s, tx| s.run(Cmd::Open, tx)),
        MenuItem::separator().menu("File"),
        item("Save", "File", "mod+s", |s, tx| s.run(Cmd::Save, tx)),
        item("Save As…", "File", "mod+shift+s", |s, tx| s.run(Cmd::SaveAs, tx)),
        MenuItem::separator().menu("Edit"),
        item("Delete Selection", "Edit", "", |s, tx| s.run(Cmd::Delete, tx)),
        item("Crop to Selection", "Edit", "mod+t", |s, tx| s.run(Cmd::Crop, tx)),
        item("Play / Stop", "Transport", "", |s, tx| s.run(Cmd::Play, tx)),
        item("Record", "Transport", "", |s, tx| s.run(Cmd::Record, tx)),
        item("Loop", "Transport", "", |s, tx| s.run(Cmd::Loop, tx)),
        MenuItem::separator().menu("Transport"),
        item("Go to Start", "Transport", "", |s, tx| s.run(Cmd::ToStart, tx)),
        item("Go to End", "Transport", "", |s, tx| s.run(Cmd::ToEnd, tx)),
        item("Zoom In", "View", "mod+=", |s, tx| s.run(Cmd::ZoomIn, tx)),
        item("Zoom Out", "View", "mod+-", |s, tx| s.run(Cmd::ZoomOut, tx)),
        item("Zoom to Fit", "View", "mod+0", |s, tx| s.run(Cmd::ZoomFit, tx)),
    ];
    items.into_iter().fold(app.standard_menus(), |app, item| app.menu_item(item))
}

/// Howl in a window (`main.rs`).
#[cfg(not(target_arch = "wasm32"))]
pub fn run() {
    if std::env::args().any(|a| a == "--probe") {
        return demo::probe();
    }
    rune::set_app_id("dev.vogel.howl");
    let spec = rune::AppSpec::<App> {
        min_size: Some(MIN_SIZE),
        scenes: demo::SCENES,
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        ..rune::AppSpec::new("Howl", SIZE, App::init, view::app)
    };
    let app = rune::App::new(spec).color_scheme(rune::ColorScheme::Dark).on_close_request(on_close).on_quit_request(on_quit).on_open_files(on_open_files);
    #[cfg(target_os = "macos")]
    let app = app.titlebar(rune::Titlebar::new(view::TOP));
    with_menus(app).run();
}