//! DJI Ronin-SC control over Bluetooth LE, shared by the `roninctl` CLI and the Ronin app.
//!
//! - [`duml`]: DJI DUML v1 frames (CRCs, encoding, a stream decoder for fragmented notifications).
//! - [`gimbal`]: the Ronin-SC's commands on top of DUML (heartbeat, speed, absolute moves, attitude).
//! - [`program`]: the keyframe program JSON that the CLI and the app both read and write.
//! - [`link`]: scanning, connecting, the heartbeat and commands over CoreBluetooth (btleplug).
//! - [`player`]: runs a program on a connected gimbal.

pub mod cancel;
pub mod duml;
pub mod error;
pub mod gimbal;
pub mod link;
pub mod player;
pub mod program;
pub mod responsible;

pub use cancel::Cancel;
pub use error::Error;
pub use gimbal::{Attitude, Axes};
pub use link::{Found, MoveAck, Reading, Ronin, Selector};
pub use player::{Outcome, PlayEvent};
pub use program::{Keyframe, Program, ProgramError};
