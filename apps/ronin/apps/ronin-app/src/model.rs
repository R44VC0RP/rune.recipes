//! The app's state and everything a handler does to it.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use ronin_core::program::fmt_num;
use ronin_core::{Attitude, Keyframe, Program, gimbal};
#[cfg(not(target_arch = "wasm32"))]
use rune::FileDialogOptions;
use rune::{Key, KeyEvent, TextEdit, Tx, Waker};
use rune_kit::shell::{PaneState, Reorder};

use crate::engine::{Command, Engine, Event, Phase};

pub enum Conn {
    Off,
    Scanning,
    Connected(String),
    Failed(String),
}

pub enum Play {
    Idle,
    Running { index: usize, count: usize, phase: Phase, seconds: f64, since: f64 },
    Stopping,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldId {
    Pan,
    Tilt,
    Roll,
    Duration,
    Hold,
}

impl FieldId {
    pub const ALL: [FieldId; 5] = [FieldId::Pan, FieldId::Tilt, FieldId::Roll, FieldId::Duration, FieldId::Hold];

    pub fn key(self) -> &'static str {
        match self {
            FieldId::Pan => "pan",
            FieldId::Tilt => "tilt",
            FieldId::Roll => "roll",
            FieldId::Duration => "duration",
            FieldId::Hold => "hold",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            FieldId::Pan => "Pan °",
            FieldId::Tilt => "Tilt °",
            FieldId::Roll => "Roll °",
            FieldId::Duration => "Move s",
            FieldId::Hold => "Hold s",
        }
    }

    pub fn is_angle(self) -> bool {
        matches!(self, FieldId::Pan | FieldId::Tilt | FieldId::Roll)
    }

    /// The field's text in the app's state.
    pub fn access(self) -> fn(&mut App) -> &mut TextEdit {
        match self {
            FieldId::Pan => |s: &mut App| &mut s.edits.pan,
            FieldId::Tilt => |s: &mut App| &mut s.edits.tilt,
            FieldId::Roll => |s: &mut App| &mut s.edits.roll,
            FieldId::Duration => |s: &mut App| &mut s.edits.duration,
            FieldId::Hold => |s: &mut App| &mut s.edits.hold,
        }
    }
}

/// What a field's text means: an angle (empty keeps the axis), a move time or a hold.
pub enum Value {
    Angle(Option<f64>),
    Seconds(f64),
}

pub fn parse_field(id: FieldId, text: &str) -> Result<Value, String> {
    let t = text.trim();
    if id.is_angle() {
        if t.is_empty() {
            return Ok(Value::Angle(None));
        }
        let v: f64 = t.parse().map_err(|_| format!("{t} isn't a number"))?;
        gimbal::check_value(id.key(), v, "degrees")?;
        return Ok(Value::Angle(Some(v)));
    }
    if id == FieldId::Hold && t.is_empty() {
        return Ok(Value::Seconds(0.0));
    }
    let v: f64 = t.parse().map_err(|_| format!("{t} isn't a number"))?;
    match id {
        FieldId::Duration => gimbal::check_move_seconds(v)?,
        _ if !v.is_finite() || !(0.0..=ronin_core::program::MAX_HOLD).contains(&v) => return Err("hold is 0 to 3600 s".into()),
        _ => {}
    }
    Ok(Value::Seconds(v))
}

#[derive(Default)]
pub struct Edits {
    pub pan: TextEdit,
    pub tilt: TextEdit,
    pub roll: TextEdit,
    pub duration: TextEdit,
    pub hold: TextEdit,
}

impl Edits {
    pub fn get(&self, id: FieldId) -> &TextEdit {
        match id {
            FieldId::Pan => &self.pan,
            FieldId::Tilt => &self.tilt,
            FieldId::Roll => &self.roll,
            FieldId::Duration => &self.duration,
            FieldId::Hold => &self.hold,
        }
    }

    fn of(k: &Keyframe) -> Edits {
        let angle = |v: Option<f64>| TextEdit::new(v.map(fmt_num).unwrap_or_default());
        Edits {
            pan: angle(k.pan),
            tilt: angle(k.tilt),
            roll: angle(k.roll),
            duration: TextEdit::new(fmt_num(k.duration)),
            hold: TextEdit::new(fmt_num(k.hold)),
        }
    }
}

pub struct Notice {
    pub text: String,
    pub error: bool,
    pub since: f64,
}

enum Io {
    Opened(PathBuf, Result<Program, String>),
    Saved(PathBuf, Result<(), String>),
}

/// The browser's gimbal (`web_engine.rs`), as the window names it once connected.
pub const SIMULATED: &str = "Ronin-SC (simulated)";

pub struct App {
    /// In a web page (rune.recipes), beside a simulated gimbal: the view says so, and leaves out
    /// what a browser keeps for itself (⌘N). The `web` scene sets it, so its still matches.
    pub browser: bool,
    pub program: Program,
    /// A stable id per keyframe, for the rows' keys while they reorder.
    pub ids: Vec<u64>,
    next_id: u64,
    pub path: Option<PathBuf>,
    pub dirty: bool,
    pub selected: usize,
    pub edits: Edits,
    pub sidebar: PaneState,
    pub reorder: Reorder,
    pub conn: Conn,
    pub attitude: Option<Attitude>,
    pub play: Play,
    pub notice: Option<Notice>,
    pub now: f64,
    waker: Option<Waker>,
    engine: Option<Engine>,
    io_tx: mpsc::Sender<Io>,
    io_rx: mpsc::Receiver<Io>,
}

const NOTICE_SECONDS: f64 = 6.0;

impl App {
    pub fn init() -> App {
        let (io_tx, io_rx) = mpsc::channel();
        let mut app = App {
            browser: false,
            program: Program::default(),
            ids: Vec::new(),
            next_id: 0,
            path: None,
            dirty: false,
            selected: 0,
            edits: Edits::default(),
            sidebar: PaneState::new(300.0).range(220.0, 480.0),
            reorder: Reorder::new().gap(4.0),
            conn: Conn::Off,
            attitude: None,
            play: Play::Idle,
            notice: None,
            now: 0.0,
            waker: None,
            engine: None,
            io_tx,
            io_rx,
        };
        // `ronin program.json` opens it; this runs before the first frame.
        if let Some(arg) = rune::extra_args().iter().find(|a| a.ends_with(".json")) {
            let path = PathBuf::from(arg);
            match Program::load(&path) {
                Ok(p) => {
                    app.program = p;
                    app.path = Some(path);
                }
                Err(e) => app.say(e.to_string(), true),
            }
        }
        app.reset_ids();
        app.load_edits();
        app
    }

    pub fn setup(s: &mut App, waker: Waker) {
        s.waker = Some(waker);
        // The browser's simulated gimbal starts as the `web` scene shows it: connected, at rest
        // at its angles.
        #[cfg(target_arch = "wasm32")]
        if matches!(s.conn, Conn::Connected(_))
            && let Some(at) = s.attitude
            && let Some(e) = s.engine()
        {
            e.resume(at);
        }
    }

    pub fn poll(s: &mut App, t: f64, tx: &mut Tx) -> bool {
        s.now = t;
        let mut changed = false;
        while let Some(e) = s.engine.as_ref().and_then(Engine::try_recv) {
            s.handle(e);
            changed = true;
        }
        while let Ok(io) = s.io_rx.try_recv() {
            s.finish_io(io);
            changed = true;
        }
        if let Some(n) = &s.notice {
            if !n.error && t - n.since > NOTICE_SECONDS {
                s.notice = None;
                changed = true;
            } else if !n.error {
                tx.wake_after(Duration::from_millis(500));
            }
        }
        if matches!(s.play, Play::Running { .. }) {
            // The progress bar moves while a keyframe plays.
            tx.wake_after(Duration::from_millis(100));
            changed = true;
        }
        changed
    }

    pub fn on_key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if rune_kit::shell::is_sidebar_toggle(ev) {
            s.sidebar.toggle();
            return true;
        }
        if ev.is_command('s') {
            if ev.mods.shift {
                s.save_as(tx)
            } else {
                s.save(tx)
            }
            return true;
        }
        if ev.is_command('o') {
            s.open(tx);
            return true;
        }
        if ev.is_command('n') {
            s.add_keyframe();
            return true;
        }
        if ev.key == Key::Escape && matches!(s.play, Play::Running { .. }) {
            s.stop();
            return true;
        }
        false
    }

    fn say(&mut self, text: impl Into<String>, error: bool) {
        self.notice = Some(Notice { text: text.into(), error, since: self.now });
    }

    fn engine(&mut self) -> Option<&Engine> {
        if self.engine.is_none() {
            let waker = self.waker.clone()?;
            self.engine = Some(Engine::start(waker));
        }
        self.engine.as_ref()
    }

    fn handle(&mut self, e: Event) {
        match e {
            Event::Scanning => self.conn = Conn::Scanning,
            Event::Connected(name) => {
                self.conn = Conn::Connected(name);
                self.notice = None;
            }
            Event::Disconnected => {
                self.conn = Conn::Off;
                self.attitude = None;
                self.play = Play::Idle;
            }
            Event::Failed(e) => {
                self.conn = Conn::Failed(e);
                self.attitude = None;
                self.play = Play::Idle;
            }
            Event::Attitude(a) => self.attitude = Some(a),
            Event::Step { index, count, phase, seconds } => {
                if !matches!(self.play, Play::Stopping) {
                    self.play = Play::Running { index, count, phase, seconds, since: self.now };
                }
            }
            Event::Ended { text, error } => {
                self.play = Play::Idle;
                self.say(text, error);
            }
            Event::Notice { text, error } => self.say(text, error),
        }
    }

    pub fn is_connected(&self) -> bool {
        matches!(self.conn, Conn::Connected(_))
    }

    pub fn is_playing(&self) -> bool {
        !matches!(self.play, Play::Idle)
    }

    pub fn connect(&mut self) {
        if let Some(e) = self.engine() {
            e.send(Command::Connect);
        } else {
            self.say("Bluetooth isn't available in this run", true);
        }
    }

    pub fn disconnect(&mut self) {
        if let Some(e) = &self.engine {
            e.send(Command::Disconnect);
        }
    }

    pub fn play(&mut self) {
        if let Err(e) = self.program.validate() {
            self.say(e.to_string(), true);
            return;
        }
        let program = self.program.clone();
        if let Some(e) = &self.engine {
            e.send(Command::Play(program));
            self.notice = None;
            self.play =
                Play::Running { index: 0, count: self.program.keyframes.len(), phase: Phase::Moving, seconds: 0.0, since: self.now };
        }
    }

    pub fn stop(&mut self) {
        if let Some(e) = &self.engine {
            e.send(Command::Stop);
            self.play = Play::Stopping;
        }
    }

    pub fn go_to_selected(&mut self) {
        let k = self.program.keyframes[self.selected];
        if let Some(e) = &self.engine {
            e.send(Command::GoTo(k));
        }
    }

    /// The selected keyframe takes the gimbal's live angles.
    pub fn capture(&mut self) {
        let Some(a) = self.attitude else { return };
        let k = &mut self.program.keyframes[self.selected];
        k.pan = Some(round1(a.pan));
        k.tilt = Some(round1(a.tilt));
        k.roll = Some(round1(a.roll));
        self.dirty = true;
        self.load_edits();
    }

    // Keyframes.

    fn reset_ids(&mut self) {
        self.ids = (0..self.program.keyframes.len() as u64).collect();
        self.next_id = self.ids.len() as u64;
    }

    pub fn load_edits(&mut self) {
        self.selected = self.selected.min(self.program.keyframes.len().saturating_sub(1));
        self.edits = Edits::of(&self.program.keyframes[self.selected]);
    }

    pub fn select_id(&mut self, id: u64) {
        if let Some(i) = self.ids.iter().position(|&x| x == id) {
            self.select(i);
        }
    }

    pub fn select(&mut self, i: usize) {
        if i < self.program.keyframes.len() && i != self.selected {
            self.selected = i;
            self.load_edits();
        }
    }

    /// A new keyframe after the selected one: the live angles when connected, else a copy.
    pub fn add_keyframe(&mut self) {
        let mut k = self.program.keyframes.get(self.selected).copied().unwrap_or_default();
        if let Some(a) = self.attitude {
            k.pan = Some(round1(a.pan));
            k.tilt = Some(round1(a.tilt));
            k.roll = Some(round1(a.roll));
        }
        let at = (self.selected + 1).min(self.program.keyframes.len());
        self.program.keyframes.insert(at, k);
        self.ids.insert(at, self.next_id);
        self.next_id += 1;
        self.selected = at;
        self.dirty = true;
        self.load_edits();
    }

    pub fn delete_selected(&mut self) {
        if self.program.keyframes.len() <= 1 {
            return;
        }
        self.program.keyframes.remove(self.selected);
        self.ids.remove(self.selected);
        self.dirty = true;
        self.load_edits();
    }

    pub fn move_keyframe(&mut self, from: usize, to: usize) {
        let n = self.program.keyframes.len();
        if from >= n || to >= n || from == to {
            return;
        }
        let k = self.program.keyframes.remove(from);
        self.program.keyframes.insert(to, k);
        let id = self.ids.remove(from);
        self.ids.insert(to, id);
        self.selected = to;
        self.dirty = true;
        self.load_edits();
    }

    pub fn nudge_selected(&mut self, delta: isize) {
        let to = self.selected as isize + delta;
        if to >= 0 {
            self.move_keyframe(self.selected, to as usize);
        }
    }

    /// A field changed: a valid value goes into the keyframe, an invalid one waits (and shows red).
    pub fn field_changed(&mut self, id: FieldId) {
        let Ok(v) = parse_field(id, &self.edits.get(id).text) else { return };
        let k = &mut self.program.keyframes[self.selected];
        match (id, v) {
            (FieldId::Pan, Value::Angle(a)) => k.pan = a,
            (FieldId::Tilt, Value::Angle(a)) => k.tilt = a,
            (FieldId::Roll, Value::Angle(a)) => k.roll = a,
            (FieldId::Duration, Value::Seconds(s)) => k.duration = s,
            (FieldId::Hold, Value::Seconds(s)) => k.hold = s,
            _ => return,
        }
        self.dirty = true;
    }

    // Files: read and written off the window's thread.

    pub fn title(&self) -> String {
        let name = self
            .program
            .name
            .clone()
            .or_else(|| self.path.as_deref().and_then(Path::file_stem).map(|s| s.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "Untitled".into());
        if self.dirty { format!("{name} — edited") } else { name }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn dialog(&self, title: &str) -> FileDialogOptions {
        FileDialogOptions {
            title: title.into(),
            directory: self.path.as_deref().and_then(Path::parent).map(Path::to_path_buf),
            file_name: Some(
                self.path.as_deref().and_then(Path::file_name).map_or("program.json".into(), |n| n.to_string_lossy().into_owned()),
            ),
            ..Default::default()
        }
        .filter("Ronin program", &["json"])
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn open(&mut self, tx: &mut Tx) {
        tx.open_file(self.dialog("Open a program"), |s: &mut App, result, _tx: &mut Tx| match result {
            Ok(Some(path)) => {
                let out = s.io_tx.clone();
                let wake = s.waker.clone();
                std::thread::spawn(move || {
                    let r = Program::load(&path).map_err(|e| e.to_string());
                    let _ = out.send(Io::Opened(path, r));
                    if let Some(w) = wake {
                        w();
                    }
                });
            }
            Ok(None) => {}
            Err(e) => s.say(e.to_string(), true),
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn save(&mut self, tx: &mut Tx) {
        match self.path.clone() {
            Some(path) => self.write_to(path),
            None => self.save_as(tx),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn save_as(&mut self, tx: &mut Tx) {
        tx.save_file(self.dialog("Save the program"), |s: &mut App, result, _tx: &mut Tx| match result {
            Ok(Some(path)) => s.write_to(path),
            Ok(None) => {}
            Err(e) => s.say(e.to_string(), true),
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn write_to(&mut self, path: PathBuf) {
        let program = self.program.clone();
        let out = self.io_tx.clone();
        let wake = self.waker.clone();
        std::thread::spawn(move || {
            let r = program.save(&path).map_err(|e| e.to_string());
            let _ = out.send(Io::Saved(path, r));
            if let Some(w) = wake {
                w();
            }
        });
    }

    // Files in a browser: the page's file picker hands over a file's text, read off the
    // window's turn, and Save hands the JSON over as a download (`web.rs`).

    #[cfg(target_arch = "wasm32")]
    pub fn open(&mut self, _tx: &mut Tx) {
        let out = self.io_tx.clone();
        let wake = self.waker.clone();
        crate::web::open(".json,application/json", move |name, text| {
            let r = text.and_then(|t| Program::from_json(&t).map_err(|e| format!("{name}: {e}")));
            let _ = out.send(Io::Opened(PathBuf::from(name), r));
            if let Some(w) = wake {
                w();
            }
        });
    }

    #[cfg(target_arch = "wasm32")]
    pub fn save(&mut self, _tx: &mut Tx) {
        self.download();
    }

    #[cfg(target_arch = "wasm32")]
    pub fn save_as(&mut self, _tx: &mut Tx) {
        self.download();
    }

    /// Save, as `Program::save` checks it, named as the file the window has open.
    #[cfg(target_arch = "wasm32")]
    fn download(&mut self) {
        let name = self.path.as_deref().and_then(Path::file_name).map_or("program.json".into(), |n| n.to_string_lossy().into_owned());
        let r = self
            .program
            .validate()
            .map_err(|e| e.to_string())
            .and_then(|()| crate::web::download(&name, "application/json", self.program.to_json().as_bytes()));
        self.finish_io(Io::Saved(PathBuf::from(name), r));
    }

    fn finish_io(&mut self, io: Io) {
        match io {
            Io::Opened(path, Ok(p)) => {
                self.program = p;
                self.path = Some(path);
                self.dirty = false;
                self.selected = 0;
                self.reset_ids();
                self.load_edits();
                self.notice = None;
            }
            Io::Opened(_, Err(e)) => self.say(e, true),
            Io::Saved(path, Ok(())) => {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.path = Some(path);
                self.dirty = false;
                self.say(format!("Saved {name}"), false);
            }
            Io::Saved(_, Err(e)) => self.say(e, true),
        }
    }

    /// The share of the program played so far, for the progress bar.
    pub fn progress(&self) -> Option<f32> {
        let Play::Running { index, phase, seconds, since, .. } = self.play else { return None };
        let total = self.program.total_seconds();
        if total <= 0.0 {
            return None;
        }
        let before: f64 = self.program.keyframes.iter().take(index).map(|k| k.duration + k.hold).sum();
        let this = self.program.keyframes.get(index).map_or(0.0, |k| if phase == Phase::Holding { k.duration } else { 0.0 });
        let elapsed = (self.now - since).clamp(0.0, seconds.max(0.0));
        Some(((before + this + elapsed) / total).clamp(0.0, 1.0) as f32)
    }
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

// Scenes for headless snapshots (`ronin --snap out.png --scene demo`): no Bluetooth.

fn demo_program(s: &mut App) {
    s.program = Program {
        version: 1,
        name: Some("Slow reveal".into()),
        keyframes: vec![
            Keyframe { pan: Some(0.0), tilt: Some(0.0), roll: Some(0.0), duration: 2.0, hold: 1.0 },
            Keyframe { pan: Some(-45.0), tilt: Some(-10.0), roll: None, duration: 6.0, hold: 0.5 },
            Keyframe { pan: Some(45.0), tilt: Some(-10.0), roll: None, duration: 10.0, hold: 0.5 },
            Keyframe { pan: Some(0.0), tilt: Some(5.0), roll: None, duration: 5.0, hold: 1.0 },
            Keyframe { pan: Some(0.0), tilt: Some(0.0), roll: Some(0.0), duration: 2.0, hold: 0.0 },
        ],
    };
    s.path = Some(PathBuf::from("program.json"));
    s.reset_ids();
}

pub fn scene_demo(s: &mut App) {
    demo_program(s);
    s.conn = Conn::Connected("Ronin-SC".into());
    s.attitude = Some(Attitude { pan: -12.3, tilt: -4.5, roll: 0.2 });
    s.selected = 1;
    s.load_edits();
}

pub fn scene_playing(s: &mut App) {
    scene_demo(s);
    s.play = Play::Running { index: 2, count: 5, phase: Phase::Moving, seconds: 10.0, since: -4.0 };
}

pub fn scene_offline(s: &mut App) {
    demo_program(s);
    s.load_edits();
}

pub fn scene_error(s: &mut App) {
    demo_program(s);
    s.conn = Conn::Failed(
        "no Ronin (a device advertising FFF0 or named Ronin) found in 10 s; is the gimbal on and not connected to the Ronin app?".into(),
    );
    s.load_edits();
    s.edits.duration = TextEdit::new("40");
}

/// rune.recipes: the app in a browser (`web.rs` starts from it) and its still. A take of a desk
/// set-up, ready to play on the simulated gimbal, parked at its first keyframe, with the tilt-up
/// reveal selected.
pub fn scene_web(s: &mut App) {
    s.browser = true;
    s.program = Program {
        version: 1,
        name: Some("Desk reveal, wide".into()),
        keyframes: vec![
            Keyframe { pan: Some(0.0), tilt: Some(-8.0), roll: Some(0.0), duration: 2.0, hold: 1.0 },
            Keyframe { pan: Some(-35.0), tilt: Some(-15.0), roll: None, duration: 6.0, hold: 0.5 },
            Keyframe { pan: Some(-35.0), tilt: Some(4.5), roll: None, duration: 4.0, hold: 1.5 },
            Keyframe { pan: Some(20.0), tilt: Some(2.0), roll: None, duration: 8.0, hold: 0.5 },
            Keyframe { pan: Some(62.5), tilt: Some(-6.0), roll: Some(-2.0), duration: 7.0, hold: 2.0 },
            Keyframe { pan: Some(0.0), tilt: Some(0.0), roll: Some(0.0), duration: 5.0, hold: 0.0 },
        ],
    };
    s.path = Some(PathBuf::from("desk-reveal.json"));
    s.reset_ids();
    s.conn = Conn::Connected(SIMULATED.into());
    s.attitude = Some(Attitude { pan: 0.0, tilt: -8.0, roll: 0.0 });
    s.selected = 2;
    s.load_edits();
}
