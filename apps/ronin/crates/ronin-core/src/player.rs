//! Runs a keyframe program on a connected gimbal.

use std::time::Duration;

use crate::cancel::Cancel;
use crate::error::Error;
use crate::link::{MoveAck, Ronin};
use crate::program::Program;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PlayEvent {
    /// Moving to keyframe `index` (0-based) of `count`.
    Moving { index: usize, count: usize, seconds: f64, ack: MoveAck },
    /// Holding at keyframe `index`.
    Holding { index: usize, count: usize, seconds: f64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Finished,
    /// Cancelled; `held` says whether the gimbal was frozen where it was.
    Stopped {
        held: bool,
    },
}

/// Moves to each keyframe in turn, waits out its duration, then its hold. On `cancel` it holds
/// the gimbal where it is (when telemetry is fresh) and returns `Stopped`.
pub async fn play(ronin: &Ronin, program: &Program, cancel: &Cancel, mut on_event: impl FnMut(PlayEvent)) -> Result<Outcome, Error> {
    program.validate()?;
    let count = program.keyframes.len();
    for (index, k) in program.keyframes.iter().enumerate() {
        if cancel.is_cancelled() {
            return Ok(Outcome::Stopped { held: ronin.hold_here().await });
        }
        let ack = ronin.move_to(&k.target(), k.duration).await?;
        on_event(PlayEvent::Moving { index, count, seconds: k.duration, ack });
        let wait = |seconds: f64| ronin.sleep(Duration::from_secs_f64(seconds), cancel);
        match wait(k.duration).await {
            Ok(()) => {}
            Err(Error::Cancelled) => return Ok(Outcome::Stopped { held: ronin.hold_here().await }),
            Err(e) => return Err(e),
        }
        if k.hold > 0.0 {
            on_event(PlayEvent::Holding { index, count, seconds: k.hold });
            match wait(k.hold).await {
                Ok(()) => {}
                Err(Error::Cancelled) => return Ok(Outcome::Stopped { held: false }),
                Err(e) => return Err(e),
            }
        }
    }
    Ok(Outcome::Finished)
}
