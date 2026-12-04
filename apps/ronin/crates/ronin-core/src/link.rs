//! The Bluetooth LE link to a Ronin-SC: scan, connect, subscribe to FFF4, write DUML frames
//! to FFF5 without response, keep the heartbeat going and route what comes back.
//!
//! No device password is asked for or sent: the DJI app fetches it over WiFi and compares it
//! locally, so the gimbal doesn't check one on this link.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use btleplug::api::bleuuid::uuid_from_u16;
use btleplug::api::{Central, CentralEvent, CentralState, Characteristic, Manager as _, Peripheral as _, ScanFilter, WriteType};
use btleplug::platform::{Adapter, Manager, Peripheral};
use futures::StreamExt;
use serde::Serialize;
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::cancel::Cancel;
use crate::duml::{Frame, StreamDecoder, hex};
use crate::error::Error;
use crate::gimbal::{self, Attitude, Axes};

pub const SERVICE: Uuid = uuid_from_u16(0xFFF0);
pub const NOTIFY: Uuid = uuid_from_u16(0xFFF4);
pub const WRITE: Uuid = uuid_from_u16(0xFFF5);

/// Speed frames go out at 50 Hz.
pub const SPEED_PERIOD: Duration = Duration::from_millis(20);
const HEARTBEAT_PERIOD: Duration = Duration::from_secs(1);
const ACK_TIMEOUT: Duration = Duration::from_millis(800);
const ACK_ATTEMPTS: usize = 3;
/// An attitude older than this is too stale to hold position on.
const FRESH: Duration = Duration::from_millis(500);

/// A device seen while scanning.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Found {
    /// The platform's identifier (a UUID on macOS), stable for this Mac.
    pub id: String,
    pub name: Option<String>,
    pub rssi: Option<i16>,
    /// It advertises the DJI FFF0 service.
    pub fff0: bool,
}

impl Found {
    pub fn looks_like_ronin(&self) -> bool {
        self.fff0 || self.name.as_deref().is_some_and(|n| n.to_ascii_lowercase().contains("ronin"))
    }

    pub fn label(&self) -> String {
        self.name.clone().unwrap_or_else(|| self.id.clone())
    }
}

/// Which device to connect to. Empty: the first that looks like a Ronin.
#[derive(Clone, Debug, Default)]
pub struct Selector {
    pub id: Option<String>,
    /// A case-insensitive part of the advertised name.
    pub name: Option<String>,
}

impl Selector {
    pub fn matches(&self, found: &Found) -> bool {
        if let Some(id) = &self.id
            && !found.id.eq_ignore_ascii_case(id)
        {
            return false;
        }
        if let Some(name) = &self.name {
            let want = name.to_ascii_lowercase();
            if !found.name.as_deref().is_some_and(|n| n.to_ascii_lowercase().contains(&want)) {
                return false;
            }
        }
        if self.id.is_none() && self.name.is_none() {
            return found.looks_like_ronin();
        }
        true
    }
}

/// An attitude and when it arrived.
#[derive(Clone, Copy, Debug)]
pub struct Reading {
    pub attitude: Attitude,
    pub at: Instant,
}

/// How the gimbal answered an absolute move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveAck {
    Accepted,
    /// A nonzero return code.
    Rejected(u8),
    /// No ACK after every attempt (it may still have moved).
    Unconfirmed,
}

/// Bluetooth's manager and first adapter.
struct Bluetooth {
    _manager: Manager,
    adapter: Adapter,
}

impl Bluetooth {
    async fn open() -> Result<Bluetooth, Error> {
        // CoreBluetooth reports no state while macOS's permission prompt is open (or the
        // permission was never answered), and the adapter waits for that state.
        let start = async {
            let manager = Manager::new().await?;
            let adapter = manager.adapters().await?.into_iter().next();
            Ok::<_, Error>((manager, adapter))
        };
        let (manager, adapter) = tokio::time::timeout(Duration::from_secs(8), start).await.map_err(|_| {
            Error::Bluetooth(
                "Bluetooth didn't answer: if macOS is asking whether this program may use Bluetooth, allow it (System Settings > Privacy & Security > Bluetooth) and run again".into(),
            )
        })??;
        let adapter = adapter.ok_or_else(|| Error::Bluetooth("no Bluetooth adapter".into()))?;
        // The state starts unknown and settles within moments of start-up.
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match adapter.adapter_state().await? {
                CentralState::PoweredOn => break,
                CentralState::PoweredOff => return Err(Error::Bluetooth("Bluetooth is off".into())),
                CentralState::Unknown if Instant::now() >= deadline => {
                    return Err(Error::Bluetooth(
                        "Bluetooth isn't ready: check it's on and that this app (or the terminal running roninctl) is allowed in System Settings > Privacy & Security > Bluetooth".into(),
                    ));
                }
                CentralState::Unknown => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
        Ok(Bluetooth { _manager: manager, adapter })
    }

    async fn found(&self, p: &Peripheral) -> Found {
        let props = p.properties().await.ok().flatten();
        let name = props.as_ref().and_then(|p| p.local_name.clone().or_else(|| p.advertisement_name.clone()));
        Found {
            id: p.id().to_string(),
            rssi: props.as_ref().and_then(|p| p.rssi),
            fff0: props.as_ref().is_some_and(|p| p.services.contains(&SERVICE)),
            name,
        }
    }

    /// Scans until `stop` returns true for a device or `duration` passes; `seen` hears each
    /// device when first seen and again when its name or FFF0 advertisement appears.
    async fn scan(
        &self,
        duration: Duration,
        mut seen: impl FnMut(&Found),
        mut stop: impl FnMut(&Found) -> bool,
        cancel: Option<&Cancel>,
    ) -> Result<(Vec<Found>, Option<Peripheral>), Error> {
        let mut events = self.adapter.events().await?;
        self.adapter.start_scan(ScanFilter::default()).await?;
        let mut all: Vec<Found> = Vec::new();
        let mut hit = None;
        let deadline = tokio::time::Instant::now() + duration;
        // Devices the system already knows show up before any event.
        let mut pending: Vec<Peripheral> = self.adapter.peripherals().await.unwrap_or_default();
        'scan: loop {
            for p in pending.drain(..) {
                let f = self.found(&p).await;
                let known = all.iter_mut().find(|x| x.id == f.id);
                let news = match known {
                    Some(x) if x.name == f.name && x.fff0 == f.fff0 => {
                        x.rssi = f.rssi.or(x.rssi);
                        false
                    }
                    Some(x) => {
                        *x = f.clone();
                        true
                    }
                    None => {
                        all.push(f.clone());
                        true
                    }
                };
                if news {
                    seen(&f);
                }
                if stop(&f) {
                    hit = Some(p);
                    break 'scan;
                }
            }
            let next = tokio::select! {
                e = events.next() => e,
                _ = tokio::time::sleep_until(deadline) => break,
                _ = async { match cancel { Some(c) => c.cancelled().await, None => std::future::pending().await } } => {
                    let _ = self.adapter.stop_scan().await;
                    return Err(Error::Cancelled);
                }
            };
            match next {
                Some(CentralEvent::DeviceDiscovered(id) | CentralEvent::DeviceUpdated(id)) => {
                    if let Ok(p) = self.adapter.peripheral(&id).await {
                        pending.push(p);
                    }
                }
                Some(CentralEvent::StateUpdate(CentralState::PoweredOff)) => {
                    let _ = self.adapter.stop_scan().await;
                    return Err(Error::Bluetooth("Bluetooth turned off".into()));
                }
                Some(_) => {}
                None => break,
            }
        }
        let _ = self.adapter.stop_scan().await;
        Ok((all, hit))
    }
}

/// Lists nearby devices for `duration`, calling `seen` as they appear.
pub async fn scan(duration: Duration, seen: impl FnMut(&Found)) -> Result<Vec<Found>, Error> {
    let bt = Bluetooth::open().await?;
    let (all, _) = bt.scan(duration, seen, |_| false, None).await?;
    Ok(all)
}

/// How to connect.
#[derive(Clone, Debug)]
pub struct Options {
    pub selector: Selector,
    pub scan_timeout: Duration,
    /// Log every frame sent and received, in hex, to stderr.
    pub trace: bool,
}

impl Default for Options {
    fn default() -> Options {
        Options { selector: Selector::default(), scan_timeout: Duration::from_secs(10), trace: false }
    }
}

struct Shared {
    seq: AtomicU16,
    trace: bool,
    connected: AtomicBool,
    gone: Cancel,
    attitude: watch::Sender<Option<Reading>>,
    acks: Mutex<HashMap<u16, oneshot::Sender<Frame>>>,
    received: AtomicU64,
}

impl Shared {
    fn acks(&self) -> MutexGuard<'_, HashMap<u16, oneshot::Sender<Frame>>> {
        self.acks.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn mark_gone(&self) {
        self.connected.store(false, Ordering::SeqCst);
        self.gone.cancel();
    }

    fn handle(&self, frame: Frame) {
        self.received.fetch_add(1, Ordering::Relaxed);
        if self.trace {
            eprintln!("rx {frame}");
        }
        if let Some(attitude) = gimbal::attitude(&frame) {
            self.attitude.send_replace(Some(Reading { attitude, at: Instant::now() }));
        } else if gimbal::is_absolute_ack(&frame)
            && let Some(waiter) = self.acks().remove(&frame.seq)
        {
            let _ = waiter.send(frame);
        }
    }
}

/// A connected Ronin-SC. Dropping it stops the heartbeat; call [`Ronin::disconnect`] to close
/// the link cleanly.
pub struct Ronin {
    bt: Bluetooth,
    peripheral: Peripheral,
    write: Characteristic,
    shared: Arc<Shared>,
    tasks: Vec<JoinHandle<()>>,
    pub info: Found,
}

impl Drop for Ronin {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

async fn write_frame(peripheral: &Peripheral, ch: &Characteristic, shared: &Shared, frame: &Frame) -> Result<(), Error> {
    let bytes = frame.encode();
    if shared.trace {
        eprintln!("tx {frame}  | {}", hex(&bytes));
    }
    // The DJI app negotiates a large MTU and writes each frame whole; macOS negotiates one too.
    peripheral.write(ch, &bytes, WriteType::WithoutResponse).await?;
    Ok(())
}

impl Ronin {
    /// Scans for the gimbal `options.selector` names, connects, subscribes and starts the
    /// heartbeat. `cancel` stops a scan or connection in progress.
    pub async fn connect(options: &Options, cancel: Option<&Cancel>) -> Result<Ronin, Error> {
        let bt = Bluetooth::open().await?;
        let selector = options.selector.clone();
        let (_, hit) = bt.scan(options.scan_timeout, |_| {}, |f| selector.matches(f), cancel).await?;
        let Some(peripheral) = hit else {
            let what = match (&options.selector.id, &options.selector.name) {
                (Some(id), _) => format!("device {id}"),
                (None, Some(name)) => format!("a device named like \"{name}\""),
                (None, None) => "a Ronin (a device advertising FFF0 or named Ronin)".into(),
            };
            return Err(Error::NotFound(format!(
                "no {what} found in {:.0} s; is the gimbal on and not connected to the Ronin app? (`roninctl scan --all` lists everything nearby)",
                options.scan_timeout.as_secs_f64()
            )));
        };
        let info = bt.found(&peripheral).await;
        let step = async {
            tokio::time::timeout(Duration::from_secs(15), peripheral.connect()).await.map_err(|_| Error::Timeout("the connection"))??;
            tokio::time::timeout(Duration::from_secs(10), peripheral.discover_services())
                .await
                .map_err(|_| Error::Timeout("GATT service discovery"))??;
            Ok::<_, Error>(())
        };
        let connected = match cancel {
            Some(c) => tokio::select! { r = step => r, _ = c.cancelled() => Err(Error::Cancelled) },
            None => step.await,
        };
        if let Err(e) = connected {
            let _ = peripheral.disconnect().await;
            return Err(e);
        }
        let chars = peripheral.characteristics();
        let find = |uuid: Uuid| chars.iter().find(|c| c.uuid == uuid && c.service_uuid == SERVICE).cloned();
        let (Some(notify), Some(write)) = (find(NOTIFY), find(WRITE)) else {
            let _ = peripheral.disconnect().await;
            return Err(Error::Gatt(format!("{} has no FFF0 service with FFF4 and FFF5", info.label())));
        };
        let (attitude, _) = watch::channel(None);
        let shared = Arc::new(Shared {
            seq: AtomicU16::new(rand_seq()),
            trace: options.trace,
            connected: AtomicBool::new(true),
            gone: Cancel::new(),
            attitude,
            acks: Mutex::new(HashMap::new()),
            received: AtomicU64::new(0),
        });
        let mut notifications = peripheral.notifications().await?;
        if let Err(e) = peripheral.subscribe(&notify).await {
            let _ = peripheral.disconnect().await;
            return Err(e.into());
        }
        let mut tasks = Vec::new();
        // Notifications: reassemble frames, route attitude and ACKs.
        tasks.push(tokio::spawn({
            let shared = shared.clone();
            async move {
                let mut decoder = StreamDecoder::new();
                while let Some(n) = notifications.next().await {
                    if n.uuid == NOTIFY {
                        for frame in decoder.push(&n.value) {
                            shared.handle(frame);
                        }
                    }
                }
                shared.mark_gone();
            }
        }));
        // Disconnects the adapter reports.
        if let Ok(mut events) = bt.adapter.events().await {
            let shared = shared.clone();
            let id = peripheral.id();
            tasks.push(tokio::spawn(async move {
                while let Some(e) = events.next().await {
                    if matches!(&e, CentralEvent::DeviceDisconnected(d) if *d == id) {
                        shared.mark_gone();
                        break;
                    }
                }
            }));
        }
        // The heartbeat, once a second while connected.
        tasks.push(tokio::spawn({
            let (shared, peripheral, write) = (shared.clone(), peripheral.clone(), write.clone());
            async move {
                let mut tick = tokio::time::interval(HEARTBEAT_PERIOD);
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                loop {
                    tokio::select! {
                        _ = tick.tick() => {}
                        _ = shared.gone.cancelled() => break,
                    }
                    let seq = shared.seq.fetch_add(1, Ordering::Relaxed);
                    if let Err(e) = write_frame(&peripheral, &write, &shared, &gimbal::heartbeat(seq)).await {
                        if shared.trace {
                            eprintln!("heartbeat: {e}");
                        }
                        if matches!(e, Error::Disconnected) {
                            shared.mark_gone();
                            break;
                        }
                    }
                }
            }
        }));
        let ronin = Ronin { bt, peripheral, write, shared, tasks, info };
        // Give the link a moment to come alive (the first push usually lands within a second).
        ronin.wait_for_frames(Duration::from_millis(1500)).await;
        Ok(ronin)
    }

    pub fn is_connected(&self) -> bool {
        self.shared.connected.load(Ordering::SeqCst)
    }

    /// Frames received since connecting.
    pub fn received(&self) -> u64 {
        self.shared.received.load(Ordering::Relaxed)
    }

    pub fn attitude(&self) -> Option<Reading> {
        *self.shared.attitude.borrow()
    }

    /// Every new attitude as it arrives.
    pub fn watch_attitude(&self) -> watch::Receiver<Option<Reading>> {
        self.shared.attitude.subscribe()
    }

    /// Resolves when the link drops.
    pub async fn closed(&self) {
        self.shared.gone.cancelled().await;
    }

    pub fn next_seq(&self) -> u16 {
        self.shared.seq.fetch_add(1, Ordering::Relaxed)
    }

    pub async fn send(&self, frame: &Frame) -> Result<(), Error> {
        if !self.is_connected() {
            return Err(Error::Disconnected);
        }
        write_frame(&self.peripheral, &self.write, &self.shared, frame).await
    }

    async fn wait_for_frames(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while self.received() == 0 && self.is_connected() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Waits for `d`, or fails early on `cancel` or a dropped link.
    pub async fn sleep(&self, d: Duration, cancel: &Cancel) -> Result<(), Error> {
        tokio::select! {
            _ = tokio::time::sleep(d) => Ok(()),
            _ = cancel.cancelled() => Err(Error::Cancelled),
            _ = self.shared.gone.cancelled() => Err(Error::Disconnected),
        }
    }

    /// Moves to absolute angles over `seconds` (0.1 to 25.5), retrying until the gimbal
    /// acknowledges. Returns once acknowledged, not once there.
    pub async fn move_to(&self, target: &Axes, seconds: f64) -> Result<MoveAck, Error> {
        if target.is_empty() {
            return Err(Error::Invalid("give at least one of pan, tilt and roll".into()));
        }
        target.check("degrees").map_err(Error::Invalid)?;
        gimbal::check_move_seconds(seconds).map_err(Error::Invalid)?;
        for _ in 0..ACK_ATTEMPTS {
            let seq = self.next_seq();
            let (tx, rx) = oneshot::channel();
            self.shared.acks().insert(seq, tx);
            if let Err(e) = self.send(&gimbal::absolute(seq, target, seconds)).await {
                self.shared.acks().remove(&seq);
                return Err(e);
            }
            let answer = tokio::select! {
                r = tokio::time::timeout(ACK_TIMEOUT, rx) => r.ok().and_then(Result::ok),
                _ = self.shared.gone.cancelled() => None,
            };
            self.shared.acks().remove(&seq);
            if let Some(frame) = answer {
                return Ok(match frame.payload.first() {
                    None | Some(0) => MoveAck::Accepted,
                    Some(&code) => MoveAck::Rejected(code),
                });
            }
            if !self.is_connected() {
                return Err(Error::Disconnected);
            }
        }
        Ok(MoveAck::Unconfirmed)
    }

    /// Drives the axes at `speed` (degrees per second) for `seconds`, at 50 Hz, then stops
    /// with zero speed and the permission released. Stops the same way on `cancel`.
    pub async fn drive(&self, speed: &Axes, seconds: f64, cancel: &Cancel) -> Result<(), Error> {
        speed.check("degrees per second").map_err(Error::Invalid)?;
        if !seconds.is_finite() || seconds <= 0.0 {
            return Err(Error::Invalid(format!("drive for a positive number of seconds, not {seconds}")));
        }
        let (pan, tilt, roll) = (speed.pan.unwrap_or(0.0), speed.tilt.unwrap_or(0.0), speed.roll.unwrap_or(0.0));
        let end = Instant::now() + Duration::from_secs_f64(seconds);
        let mut tick = tokio::time::interval(SPEED_PERIOD);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let result = loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = cancel.cancelled() => break Err(Error::Cancelled),
                _ = self.shared.gone.cancelled() => break Err(Error::Disconnected),
            }
            if Instant::now() >= end {
                break Ok(());
            }
            if let Err(e) = self.send(&gimbal::speed(self.next_seq(), pan, tilt, roll, true)).await {
                break Err(e);
            }
        };
        self.stop_speed().await;
        result
    }

    /// Zero speed with the permission released, a few times over (speed frames aren't ACKed).
    pub async fn stop_speed(&self) {
        for _ in 0..5 {
            if self.send(&gimbal::stop(self.next_seq())).await.is_err() {
                return;
            }
            tokio::time::sleep(SPEED_PERIOD).await;
        }
    }

    /// Holds the gimbal where it is now: a 0.1 s absolute move to the latest attitude. False when
    /// no fresh attitude is known, in which case a move in flight runs to its end.
    pub async fn hold_here(&self) -> bool {
        match self.attitude() {
            Some(r) if r.at.elapsed() < FRESH => self.move_to(&Axes::from(r.attitude), gimbal::MOVE_MIN_SECONDS).await.is_ok(),
            _ => false,
        }
    }

    pub async fn disconnect(&self) {
        self.shared.mark_gone();
        let _ = self.peripheral.disconnect().await;
        let _ = &self.bt;
    }
}

fn rand_seq() -> u16 {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    (nanos ^ std::process::id()) as u16
}
