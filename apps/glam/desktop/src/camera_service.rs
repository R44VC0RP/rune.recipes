//! Camera work stays off the interface thread. Starting and stopping an AVFoundation
//! session, and waiting for a first-use permission answer, are blocking native calls, so this
//! worker owns the Camera and reports back through channels. The window only reads a
//! mutex-backed status snapshot.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rune::Pixels;

use crate::camera::{Camera, CameraDevice, CameraStatus};

pub enum Event {
    Devices(Result<Vec<CameraDevice>, String>),
    Started(Result<CameraStatus, String>),
    Stopped,
}

enum Command {
    List,
    Start { device_id: String, pixels: Pixels },
    Stop,
    Shutdown,
}

pub struct CameraService {
    tx: Sender<Command>,
    rx: Receiver<Event>,
    status: Arc<Mutex<CameraStatus>>,
    /// Set when a Stop is sent and cleared when a Start is sent. A start that
    /// finishes waiting for camera permission after a Stop is released instead
    /// of reported, so a withdrawn action cannot leave a camera running.
    stop_requested: Arc<AtomicBool>,
}

impl CameraService {
    pub fn new() -> CameraService {
        let (tx, commands) = channel();
        let (events_tx, rx) = channel();
        let status = Arc::new(Mutex::new(CameraStatus::default()));
        let stop_requested = Arc::new(AtomicBool::new(false));
        let worker_status = status.clone();
        let worker_stop = stop_requested.clone();
        std::thread::Builder::new()
            .name("amaran-camera".into())
            .spawn(move || worker(commands, events_tx, worker_status, worker_stop))
            .expect("start camera worker thread");
        CameraService {
            tx,
            rx,
            status,
            stop_requested,
        }
    }

    pub fn list(&self) {
        let _ = self.tx.send(Command::List);
    }

    pub fn start(&self, device_id: String, pixels: Pixels) {
        // A Start is the newest intent, even if a Stop precedes it in the queue.
        self.stop_requested.store(false, Ordering::Relaxed);
        let _ = self.tx.send(Command::Start { device_id, pixels });
    }

    pub fn stop(&self) {
        // Read by a start that is still waiting for the permission prompt.
        self.stop_requested.store(true, Ordering::Relaxed);
        let _ = self.tx.send(Command::Stop);
    }

    pub fn try_recv(&self) -> Option<Event> {
        self.rx.try_recv().ok()
    }

    pub fn latest(&self) -> CameraStatus {
        self.status
            .lock()
            .map(|status| status.clone())
            .unwrap_or_else(|poisoned| poisoned.into_inner().clone())
    }
}

impl Drop for CameraService {
    fn drop(&mut self) {
        self.stop_requested.store(true, Ordering::Relaxed);
        let _ = self.tx.send(Command::Shutdown);
    }
}

fn worker(
    commands: Receiver<Command>,
    events: Sender<Event>,
    shared: Arc<Mutex<CameraStatus>>,
    stop_requested: Arc<AtomicBool>,
) {
    let mut camera: Option<Camera> = None;
    loop {
        match commands.recv_timeout(Duration::from_millis(100)) {
            Ok(Command::List) => {
                let result = crate::camera::devices();
                if events.send(Event::Devices(result)).is_err() {
                    return;
                }
            }
            Ok(Command::Start { device_id, pixels }) => {
                if stop_requested.load(Ordering::Relaxed) {
                    // A Stop landed after this Start was sent, so the queued
                    // Stop clears the interface; do not ask for the camera.
                    continue;
                }
                if let Some(old) = camera.take() {
                    old.stop();
                }
                let result = Camera::start(&device_id, pixels);
                if stop_requested.load(Ordering::Relaxed) {
                    // A Stop landed while the camera waited for permission.
                    // Release the session at once instead of reporting it; the
                    // queued Stop clears the interface.
                    if let Ok(started) = result {
                        started.stop();
                    }
                } else {
                    match result {
                        Ok(started) => {
                            let status = started.status();
                            set_status(&shared, status.clone());
                            camera = Some(started);
                            if events.send(Event::Started(Ok(status))).is_err() {
                                return;
                            }
                        }
                        Err(error) => {
                            set_status(
                                &shared,
                                CameraStatus {
                                    error: Some(error.clone()),
                                    ..CameraStatus::default()
                                },
                            );
                            if events.send(Event::Started(Err(error))).is_err() {
                                return;
                            }
                        }
                    }
                }
            }
            Ok(Command::Stop) => {
                if let Some(active) = camera.take() {
                    active.stop();
                }
                set_status(&shared, CameraStatus::default());
                if events.send(Event::Stopped).is_err() {
                    return;
                }
            }
            Ok(Command::Shutdown) => return,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if let Some(active) = camera.as_ref() {
            let status = active.status();
            set_status(&shared, status.clone());
            if !status.running && status.error.is_some() {
                // A fatal session error has already stopped capture; release the device on this
                // worker rather than waiting for the next Start.
                if let Some(dead) = camera.take() {
                    dead.stop();
                }
            }
        }
    }
}

fn set_status(shared: &Mutex<CameraStatus>, status: CameraStatus) {
    if let Ok(mut slot) = shared.lock() {
        *slot = status;
    }
}
