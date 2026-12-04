//! The review's player: a recording's (`playback.rs`, the window's) or the demo take's
//! (`demo.rs`, the browser's and the headless scenes'), behind one set of calls.

use rune::{Pixels, PlayerState};

pub enum Player {
    #[cfg(not(target_arch = "wasm32"))]
    File(crate::playback::Playback),
    Demo(crate::demo::Player),
}

/// Runs `$e` with `$p` bound to whichever player it is.
macro_rules! each {
    ($self:ident, $p:ident => $e:expr) => {
        match $self {
            #[cfg(not(target_arch = "wasm32"))]
            Player::File($p) => $e,
            Player::Demo($p) => $e,
        }
    };
}

impl Player {
    pub fn pixels(&self) -> &Pixels {
        each!(self, p => p.pixels())
    }

    pub fn time(&self) -> f64 {
        each!(self, p => p.time())
    }

    pub fn duration(&self) -> Option<f64> {
        each!(self, p => p.duration())
    }

    pub fn natural_size(&self) -> Option<(u32, u32)> {
        each!(self, p => p.natural_size())
    }

    pub fn is_playing(&self) -> bool {
        each!(self, p => p.is_playing())
    }

    pub fn state(&self) -> PlayerState {
        each!(self, p => p.state())
    }

    pub fn play(&self) {
        each!(self, p => p.play())
    }

    pub fn pause(&self) {
        each!(self, p => p.pause())
    }

    pub fn seek(&self, t: f64) {
        each!(self, p => p.seek(t))
    }

    pub fn set_rate(&self, rate: f32) {
        each!(self, p => p.set_rate(rate))
    }

    pub fn set_looping(&self, looping: bool) {
        each!(self, p => p.set_looping(looping))
    }

    /// The take has no sound; a recording's follows `muted`.
    pub fn set_muted(&self, muted: bool) {
        match self {
            #[cfg(not(target_arch = "wasm32"))]
            Player::File(p) => p.set_muted(muted),
            Player::Demo(_) => { let _ = muted; }
        }
    }

    /// The app's frame clock (`poll`'s seconds): the demo take moves on and draws. A recording
    /// keeps its own clock on its thread.
    pub fn tick(&self, now: f64) {
        match self {
            #[cfg(not(target_arch = "wasm32"))]
            Player::File(_) => {}
            Player::Demo(p) => p.tick(now),
        }
    }

    pub fn is_demo(&self) -> bool {
        matches!(self, Player::Demo(_))
    }
}