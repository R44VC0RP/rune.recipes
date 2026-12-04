//! DJI Ronin-SC control over Bluetooth LE, shared by the `roninctl` CLI and the Ronin app.
//!
//! - [`duml`]: DJI DUML v1 frames (CRCs, encoding, a stream decoder for fragmented notifications).
//! - [`gimbal`]: the Ronin-SC's commands on top of DUML (heartbeat, speed, absolute moves, attitude).
//! - [`program`]: the keyframe program JSON that the CLI and the app both read and write.
//! - [`link`]: scanning, connecting, the heartbeat and commands over CoreBluetooth (btleplug).
//! - [`player`]: runs a program on a connected gimbal.
//!
//! Built for a browser (wasm32), it is the program format and the gimbal's numbers alone: no
//! Bluetooth, no async runtime.

#[cfg(not(target_arch = "wasm32"))]
pub mod cancel;
pub mod duml;
#[cfg(not(target_arch = "wasm32"))]
pub mod error;
pub mod gimbal;
#[cfg(not(target_arch = "wasm32"))]
pub mod link;
#[cfg(not(target_arch = "wasm32"))]
pub mod player;
pub mod program;
#[cfg(not(target_arch = "wasm32"))]
pub mod responsible;

#[cfg(not(target_arch = "wasm32"))]
pub use cancel::Cancel;
#[cfg(not(target_arch = "wasm32"))]
pub use error::Error;
pub use gimbal::{Attitude, Axes};
#[cfg(not(target_arch = "wasm32"))]
pub use link::{Found, MoveAck, Reading, Ronin, Selector};
#[cfg(not(target_arch = "wasm32"))]
pub use player::{Outcome, PlayEvent};
pub use program::{Keyframe, Program, ProgramError};
