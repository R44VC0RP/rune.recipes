//! The gimbal in a browser: a simulated Ronin-SC in place of the Bluetooth engine (`engine.rs`),
//! with the same commands and events, so the window can't tell them apart. Connecting takes a
//! moment; Play walks the program as `ronin_core::player` does, each keyframe's move and then its
//! hold; Go to moves there; Stop holds where the gimbal is; and the angles follow each move as the
//! gimbal reports them, eased in and out. It asks for no permission and never leaves the page.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::f64::consts::PI;

use ronin_core::{Attitude, Keyframe, Program};
use rune::time::Instant;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::Closure;

use crate::model::SIMULATED;

pub enum Command {
    Connect,
    Disconnect,
    Play(Program),
    Stop,
    GoTo(Keyframe),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Moving,
    Holding,
}

pub enum Event {
    Scanning,
    Connected(String),
    Disconnected,
    #[allow(dead_code, reason = "the simulated gimbal is always found and never drops")]
    Failed(String),
    Attitude(Attitude),
    Step {
        index: usize,
        count: usize,
        phase: Phase,
        seconds: f64,
    },
    Ended {
        text: String,
        error: bool,
    },
    #[allow(dead_code, reason = "the simulated gimbal acknowledges every move")]
    Notice {
        text: String,
        error: bool,
    },
}

/// From Connect to connected: the scan finds it at once, then the link comes up.
const CONNECT_SECONDS: f64 = 1.2;
/// Angles go to the window at most 30 times a second, as `engine.rs` forwards them.
const ATTITUDE_SECONDS: f64 = 1.0 / 30.0;
/// A timer that fires this early still counts as fired.
const SLACK: f64 = 0.004;

pub struct Engine {
    sim: RefCell<Sim>,
}

impl Engine {
    pub fn start(wake: rune::Waker) -> Engine {
        Engine { sim: RefCell::new(Sim::new(wake)) }
    }

    pub fn send(&self, c: Command) {
        self.sim.borrow_mut().command(c);
    }

    pub fn try_recv(&self) -> Option<Event> {
        let mut sim = self.sim.borrow_mut();
        let now = sim.now();
        sim.advance(now);
        let event = sim.events.pop_front();
        if event.is_none() {
            sim.schedule(now);
        }
        event
    }

    /// Already connected and at rest at `at`, as the window starts (the `web` scene).
    pub fn resume(&self, at: Attitude) {
        let mut sim = self.sim.borrow_mut();
        sim.link = Link::Connected;
        sim.at = at;
    }
}

enum Link {
    Off,
    Scanning { until: f64 },
    Connected,
}

/// An absolute move: from where the gimbal was to the keyframe's angles over its move time.
struct Move {
    from: Attitude,
    to: Attitude,
    start: f64,
    seconds: f64,
}

impl Move {
    fn end(&self) -> f64 {
        self.start + self.seconds
    }

    fn at(&self, t: f64) -> Attitude {
        let p = ((t - self.start) / self.seconds.max(f64::EPSILON)).clamp(0.0, 1.0);
        let e = 0.5 - 0.5 * (PI * p).cos();
        let mix = |a: f64, b: f64| a + (b - a) * e;
        Attitude { pan: mix(self.from.pan, self.to.pan), tilt: mix(self.from.tilt, self.to.tilt), roll: mix(self.from.roll, self.to.roll) }
    }
}

/// A program playing: the keyframe and its phase, and when that phase began.
struct Run {
    program: Program,
    index: usize,
    phase: Phase,
    since: f64,
}

struct Sim {
    wake: rune::Waker,
    origin: Instant,
    link: Link,
    /// Where the gimbal is when no move is under way.
    at: Attitude,
    moving: Option<Move>,
    run: Option<Run>,
    events: VecDeque<Event>,
    /// When the window last had the angles.
    sent: f64,
    /// When the wake already asked for fires.
    timer: Option<f64>,
}

impl Sim {
    fn new(wake: rune::Waker) -> Sim {
        Sim {
            wake,
            origin: Instant::now(),
            link: Link::Off,
            at: Attitude::default(),
            moving: None,
            run: None,
            events: VecDeque::new(),
            sent: f64::NEG_INFINITY,
            timer: None,
        }
    }

    fn now(&self) -> f64 {
        self.origin.elapsed().as_secs_f64()
    }

    fn connected(&self) -> bool {
        matches!(self.link, Link::Connected)
    }

    fn say(&mut self, e: Event) {
        self.events.push_back(e);
    }

    fn command(&mut self, c: Command) {
        let now = self.now();
        self.advance(now);
        match c {
            Command::Connect => {
                if matches!(self.link, Link::Off) {
                    self.link = Link::Scanning { until: now + CONNECT_SECONDS };
                    self.say(Event::Scanning);
                }
            }
            Command::Disconnect => {
                let playing = self.run.take().is_some();
                self.hold(now);
                self.link = Link::Off;
                self.say(Event::Disconnected);
                if playing {
                    self.say(Event::Ended { text: "Stopped".into(), error: false });
                }
            }
            Command::Play(program) => {
                if !self.connected() {
                    self.say(Event::Ended { text: "Connect to the gimbal first".into(), error: true });
                } else if self.run.is_none() && !program.keyframes.is_empty() {
                    self.run = Some(Run { program, index: 0, phase: Phase::Moving, since: now });
                    self.begin(now);
                }
            }
            Command::Stop => {
                // As the player stops: a move holds where the gimbal is, a hold just ends.
                if let Some(run) = self.run.take() {
                    self.hold(now);
                    let text = if run.phase == Phase::Moving { "Stopped and held in place" } else { "Stopped" };
                    self.say(Event::Ended { text: text.into(), error: false });
                }
            }
            Command::GoTo(k) => {
                if self.connected() && self.run.is_none() {
                    self.move_to(&k, now);
                }
            }
        }
        self.schedule(now);
    }

    /// Where the gimbal is at `t`.
    fn pose(&self, t: f64) -> Attitude {
        self.moving.as_ref().map_or(self.at, |m| m.at(t))
    }

    /// Stops any move where the gimbal is.
    fn hold(&mut self, t: f64) {
        if self.moving.is_some() {
            self.at = self.pose(t);
            self.moving = None;
            self.say(Event::Attitude(self.at));
            self.sent = t;
        }
    }

    /// A move from where the gimbal is at `start`; an axis the keyframe leaves out stays put.
    fn move_to(&mut self, k: &Keyframe, start: f64) {
        let from = self.pose(start);
        let to = Attitude { pan: k.pan.unwrap_or(from.pan), tilt: k.tilt.unwrap_or(from.tilt), roll: k.roll.unwrap_or(from.roll) };
        self.at = from;
        self.moving = Some(Move { from, to, start, seconds: k.duration });
    }

    /// The playing keyframe's move, begun at `t`.
    fn begin(&mut self, t: f64) {
        let Some(run) = &self.run else { return };
        let (index, count) = (run.index, run.program.keyframes.len());
        let k = run.program.keyframes[index];
        self.move_to(&k, t);
        self.say(Event::Step { index, count, phase: Phase::Moving, seconds: k.duration });
    }

    /// Everything due by `now`: the link coming up, the program's phases (each at the moment it
    /// ends, so a late frame doesn't stretch them) and the angles along a move.
    fn advance(&mut self, now: f64) {
        if let Link::Scanning { until } = self.link
            && now >= until
        {
            self.link = Link::Connected;
            self.say(Event::Connected(SIMULATED.into()));
            self.say(Event::Attitude(self.at));
        }
        while let Some(run) = &mut self.run {
            let k = run.program.keyframes[run.index];
            let count = run.program.keyframes.len();
            let end = run.since + if run.phase == Phase::Moving { k.duration } else { k.hold };
            if now < end {
                break;
            }
            if run.phase == Phase::Moving && k.hold > 0.0 {
                run.phase = Phase::Holding;
                run.since = end;
                let index = run.index;
                self.arrive(end);
                self.say(Event::Step { index, count, phase: Phase::Holding, seconds: k.hold });
            } else if run.index + 1 < count {
                run.index += 1;
                run.phase = Phase::Moving;
                run.since = end;
                self.arrive(end);
                self.begin(end);
            } else {
                self.run = None;
                self.arrive(end);
                self.say(Event::Ended { text: "Finished".into(), error: false });
            }
        }
        if let Some(m) = &self.moving {
            if now >= m.end() {
                let end = m.end();
                self.arrive(end);
            } else if now - self.sent >= ATTITUDE_SECONDS {
                self.at = m.at(now);
                self.sent = now;
                self.say(Event::Attitude(self.at));
            }
        }
    }

    /// A move that ended by `t` lands on its angles.
    fn arrive(&mut self, t: f64) {
        if let Some(m) = self.moving.take_if(|m| t >= m.end()) {
            self.at = m.to;
            self.sent = t;
            self.say(Event::Attitude(self.at));
        }
    }

    /// Wakes the window when something is next due: the angles along a move, the link coming up,
    /// the end of a hold.
    fn schedule(&mut self, now: f64) {
        if self.timer.is_some_and(|t| t <= now + SLACK) {
            self.timer = None;
        }
        let due = if self.moving.is_some() {
            Some(now + ATTITUDE_SECONDS)
        } else if let Link::Scanning { until } = self.link {
            Some(until)
        } else {
            self.run.as_ref().map(|r| r.since + r.program.keyframes[r.index].hold)
        };
        let Some(due) = due else { return };
        if self.timer.is_some_and(|t| t <= due) {
            return;
        }
        let Some(window) = web_sys::window() else { return };
        let wake = self.wake.clone();
        let fire = Closure::once_into_js(move || wake());
        let ms = ((due - now) * 1000.0).ceil().clamp(0.0, f64::from(i32::MAX)) as i32;
        if window.set_timeout_with_callback_and_timeout_and_arguments_0(fire.unchecked_ref(), ms).is_ok() {
            self.timer = Some(due);
        }
    }
}
