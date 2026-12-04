//! The gimbal side of the app: a background thread with its own async runtime that owns the
//! Bluetooth link, so scanning, the heartbeat and playback never block the window. The view
//! sends [`Command`]s; [`Event`]s come back through a channel and the Rune waker.

use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ronin_core::link::Options;
use ronin_core::{Attitude, Cancel, Error, Keyframe, MoveAck, Outcome, PlayEvent, Program, Ronin, player};
use tokio::sync::mpsc as amsc;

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
    Failed(String),
    Attitude(Attitude),
    Step { index: usize, count: usize, phase: Phase, seconds: f64 },
    Ended { text: String, error: bool },
    Notice { text: String, error: bool },
}

pub struct Engine {
    commands: amsc::UnboundedSender<Command>,
    events: mpsc::Receiver<Event>,
}

#[derive(Clone)]
struct Out {
    tx: mpsc::Sender<Event>,
    wake: rune::Waker,
}

impl Out {
    fn send(&self, e: Event) {
        if self.tx.send(e).is_ok() {
            (self.wake)();
        }
    }
}

enum Internal {
    Connected(Result<Ronin, Error>),
    PlayDone(Result<Outcome, Error>),
}

impl Engine {
    pub fn start(wake: rune::Waker) -> Engine {
        let (commands, rx) = amsc::unbounded_channel();
        let (tx, events) = mpsc::channel();
        let out = Out { tx, wake };
        std::thread::Builder::new()
            .name("ronin-engine".into())
            .spawn(move || match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
                Ok(rt) => rt.block_on(run(rx, out)),
                Err(e) => out.send(Event::Failed(format!("couldn't start the Bluetooth engine: {e}"))),
            })
            .ok();
        Engine { commands, events }
    }

    pub fn send(&self, c: Command) {
        let _ = self.commands.send(c);
    }

    pub fn try_recv(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }
}

async fn closed(link: &Option<Arc<Ronin>>) {
    match link {
        Some(r) => r.closed().await,
        None => std::future::pending().await,
    }
}

async fn run(mut commands: amsc::UnboundedReceiver<Command>, out: Out) {
    let (internal_tx, mut internal) = amsc::unbounded_channel::<Internal>();
    let mut link: Option<Arc<Ronin>> = None;
    let mut connecting: Option<Cancel> = None;
    let mut playing: Option<Cancel> = None;
    loop {
        tokio::select! {
            cmd = commands.recv() => {
                let Some(cmd) = cmd else { break };
                match cmd {
                    Command::Connect => {
                        if link.is_some() || connecting.is_some() {
                            continue;
                        }
                        let cancel = Cancel::new();
                        connecting = Some(cancel.clone());
                        out.send(Event::Scanning);
                        let tx = internal_tx.clone();
                        tokio::spawn(async move {
                            let r = Ronin::connect(&Options::default(), Some(&cancel)).await;
                            let _ = tx.send(Internal::Connected(r));
                        });
                    }
                    Command::Disconnect => {
                        if let Some(c) = connecting.take() {
                            c.cancel();
                        }
                        if let Some(c) = playing.take() {
                            c.cancel();
                        }
                        if let Some(r) = link.take() {
                            r.disconnect().await;
                        }
                        out.send(Event::Disconnected);
                    }
                    Command::Play(program) => {
                        let Some(r) = link.clone() else {
                            out.send(Event::Ended { text: "Connect to the gimbal first".into(), error: true });
                            continue;
                        };
                        if playing.is_some() {
                            continue;
                        }
                        let cancel = Cancel::new();
                        playing = Some(cancel.clone());
                        let (tx, out) = (internal_tx.clone(), out.clone());
                        tokio::spawn(async move {
                            let result = player::play(&r, &program, &cancel, |e| match e {
                                PlayEvent::Moving { index, count, seconds, ack } => {
                                    out.send(Event::Step { index, count, phase: Phase::Moving, seconds });
                                    if let Some(text) = ack_warning(ack, index) {
                                        out.send(Event::Notice { text, error: false });
                                    }
                                }
                                PlayEvent::Holding { index, count, seconds } => {
                                    out.send(Event::Step { index, count, phase: Phase::Holding, seconds });
                                }
                            })
                            .await;
                            let _ = tx.send(Internal::PlayDone(result));
                        });
                    }
                    Command::Stop => {
                        if let Some(c) = &playing {
                            c.cancel();
                        }
                    }
                    Command::GoTo(k) => {
                        let Some(r) = link.clone() else { continue };
                        if playing.is_some() {
                            continue;
                        }
                        let out = out.clone();
                        tokio::spawn(async move {
                            match r.move_to(&k.target(), k.duration).await {
                                Ok(ack) => {
                                    if let Some(text) = ack_warning(ack, usize::MAX) {
                                        out.send(Event::Notice { text, error: false });
                                    }
                                }
                                Err(e) => out.send(Event::Notice { text: e.to_string(), error: true }),
                            }
                        });
                    }
                }
            }
            msg = internal.recv() => {
                let Some(msg) = msg else { break };
                match msg {
                    Internal::Connected(result) => {
                        let cancelled = connecting.take().is_none_or(|c| c.is_cancelled());
                        match result {
                            Ok(r) if cancelled => r.disconnect().await,
                            Ok(r) => {
                                let r = Arc::new(r);
                                out.send(Event::Connected(r.info.label()));
                                tokio::spawn(forward_attitude(r.clone(), out.clone()));
                                link = Some(r);
                            }
                            Err(Error::Cancelled) => out.send(Event::Disconnected),
                            Err(e) => out.send(Event::Failed(e.to_string())),
                        }
                    }
                    Internal::PlayDone(result) => {
                        playing = None;
                        let (text, error) = match result {
                            Ok(Outcome::Finished) => ("Finished".to_string(), false),
                            Ok(Outcome::Stopped { held: true }) => ("Stopped and held in place".to_string(), false),
                            Ok(Outcome::Stopped { held: false }) => ("Stopped".to_string(), false),
                            Err(e) => (e.to_string(), true),
                        };
                        out.send(Event::Ended { text, error });
                    }
                }
            }
            _ = closed(&link) => {
                link = None;
                if let Some(c) = playing.take() {
                    c.cancel();
                }
                out.send(Event::Failed("The gimbal disconnected".into()));
            }
        }
    }
}

/// Attitude to the window, at most 30 times a second.
async fn forward_attitude(r: Arc<Ronin>, out: Out) {
    let mut rx = r.watch_attitude();
    let mut last = Instant::now() - Duration::from_secs(1);
    while rx.changed().await.is_ok() {
        let Some(reading) = *rx.borrow_and_update() else { continue };
        if last.elapsed() >= Duration::from_millis(33) {
            last = Instant::now();
            out.send(Event::Attitude(reading.attitude));
        }
        if !r.is_connected() {
            break;
        }
    }
}

fn ack_warning(ack: MoveAck, index: usize) -> Option<String> {
    let which = if index == usize::MAX { "the move".to_string() } else { format!("keyframe {}", index + 1) };
    match ack {
        MoveAck::Accepted => None,
        MoveAck::Rejected(code) => Some(format!("The gimbal answered {which} with code {code}")),
        MoveAck::Unconfirmed => Some(format!("No ACK for {which}; it may still move")),
    }
}
