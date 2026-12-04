//! The engine client in a browser: the same surface as `rpc.rs` (`Client`, `Event`,
//! `RpcError`, `app_home`), answered by the simulated lights in `sim.rs` instead of the engine's
//! socket. Requests are answered in order, each after roughly the engine's own time, so the
//! window shows its progress as it does with real lights. Nothing leaves the page.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;

use rune::Waker;
use serde_json::Value;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::Closure;

use crate::sim::Rig;

#[derive(Clone, Debug)]
pub struct RpcError {
    pub code: String,
    pub message: String,
}

#[derive(Debug)]
pub enum Event {
    Response { id: u64, result: Result<Value, RpcError> },
}

pub struct Client {
    rig: RefCell<Rig>,
    /// Answers in request order, each with the page time (ms) it is due.
    queue: RefCell<VecDeque<(f64, Event)>>,
    waker: RefCell<Option<Waker>>,
}

impl Client {
    pub fn new(_home: PathBuf, _autostart: bool) -> Client {
        Client { rig: RefCell::new(Rig::new()), queue: RefCell::new(VecDeque::new()), waker: RefCell::new(None) }
    }

    pub fn set_waker(&self, waker: Waker) {
        *self.waker.borrow_mut() = Some(waker);
        self.arm();
    }

    pub fn request(&self, id: u64, action: &str, args: Value) -> Result<(), String> {
        let result = self.rig.borrow_mut().handle(action, &args).map_err(|error| RpcError { code: error.code.into(), message: error.message });
        let mut queue = self.queue.borrow_mut();
        let after = queue.back().map_or(0.0, |(due, _)| *due).max(now());
        queue.push_back((after + f64::from(Rig::latency_ms(action)), Event::Response { id, result }));
        drop(queue);
        self.arm();
        Ok(())
    }

    pub fn try_recv(&self) -> Option<Event> {
        let mut queue = self.queue.borrow_mut();
        let event = queue.front().is_some_and(|(due, _)| *due <= now()).then(|| queue.pop_front()).flatten().map(|(_, event)| event);
        drop(queue);
        if event.is_none() {
            self.arm();
        }
        event
    }

    /// Wakes the window when the next answer is due.
    fn arm(&self) {
        let (Some(due), Some(waker)) = (self.queue.borrow().front().map(|(due, _)| *due), self.waker.borrow().clone()) else { return };
        let Some(window) = web_sys::window() else { return };
        let wake = Closure::once_into_js(move || waker());
        let wait = (due - now()).ceil().max(0.0) as i32 + 1;
        let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(wake.unchecked_ref(), wait);
    }
}

fn now() -> f64 {
    js_sys::Date::now()
}

/// Nothing is kept: the simulated lights live in the page.
pub fn app_home() -> PathBuf {
    PathBuf::from("simulated")
}
