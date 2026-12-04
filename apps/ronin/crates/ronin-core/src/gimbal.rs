//! The Ronin-SC's commands on top of DUML.
//!
//! Axis names follow camera language: pan is the gimbal's yaw, tilt its pitch, roll its roll.
//! Angles and speeds travel as signed 16-bit tenths (degrees, or degrees per second), so the
//! reachable range is ±3276.7.

use serde::{Deserialize, Serialize};

use crate::duml::{FLAG_NEED_ACK, FLAG_NO_ACK, FLAG_RESPONSE, Frame, address};

/// This controller, as the DJI app addresses itself.
pub const APP: u8 = address(2, 0);
/// The SC's centre board (type 5, index 7), which receives the heartbeat.
pub const CENTER: u8 = address(5, 7);
/// The gimbal (type 4, index 0).
pub const GIMBAL: u8 = address(4, 0);

pub const CMD_SET_GENERAL: u8 = 0x00;
pub const CMD_HEARTBEAT: u8 = 0x0E;
pub const CMD_SET_GIMBAL: u8 = 0x04;
pub const CMD_ATTITUDE: u8 = 0x05;
pub const CMD_SPEED: u8 = 0x0C;
pub const CMD_ABSOLUTE: u8 = 0x14;

/// The speed command's last byte while the controller drives the axes.
pub const SPEED_PERMISSION: u8 = 0x80;

/// The absolute command's control byte.
pub const CTRL_ABSOLUTE: u8 = 0x01;
pub const CTRL_YAW_INVALID: u8 = 0x02;
pub const CTRL_ROLL_INVALID: u8 = 0x04;
pub const CTRL_PITCH_INVALID: u8 = 0x08;

/// The largest angle or speed a 16-bit tenth carries.
pub const LIMIT: f64 = i16::MAX as f64 / 10.0;
/// An absolute move's duration travels in tenths of a second, 1..=255.
pub const MOVE_MIN_SECONDS: f64 = 0.1;
pub const MOVE_MAX_SECONDS: f64 = 25.5;

/// The gimbal's reported angles, in degrees.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Attitude {
    pub pan: f64,
    pub tilt: f64,
    pub roll: f64,
}

/// A value per axis; `None` leaves that axis alone.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Axes {
    pub pan: Option<f64>,
    pub tilt: Option<f64>,
    pub roll: Option<f64>,
}

impl Axes {
    pub fn is_empty(&self) -> bool {
        self.pan.is_none() && self.tilt.is_none() && self.roll.is_none()
    }

    /// Every axis given is finite and fits the wire's range.
    pub fn check(&self, unit: &str) -> Result<(), String> {
        for (name, value) in [("pan", self.pan), ("tilt", self.tilt), ("roll", self.roll)] {
            if let Some(v) = value {
                check_value(name, v, unit)?;
            }
        }
        Ok(())
    }
}

impl From<Attitude> for Axes {
    fn from(a: Attitude) -> Axes {
        Axes { pan: Some(a.pan), tilt: Some(a.tilt), roll: Some(a.roll) }
    }
}

pub fn check_value(name: &str, value: f64, unit: &str) -> Result<(), String> {
    if !value.is_finite() || value.abs() > LIMIT {
        return Err(format!("{name} {value} {unit} is out of range (±{LIMIT})"));
    }
    Ok(())
}

pub fn check_move_seconds(seconds: f64) -> Result<(), String> {
    if !seconds.is_finite() || !(MOVE_MIN_SECONDS..=MOVE_MAX_SECONDS).contains(&seconds) {
        return Err(format!("a move takes {MOVE_MIN_SECONDS} to {MOVE_MAX_SECONDS} seconds, not {seconds}"));
    }
    Ok(())
}

/// A value in signed tenths, saturating at the wire's range.
pub fn tenths(value: f64) -> i16 {
    if !value.is_finite() {
        return 0;
    }
    (value * 10.0).round().clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16
}

/// A move's duration in tenths of a second, capped to 1..=255.
pub fn move_tenths(seconds: f64) -> u8 {
    if !seconds.is_finite() {
        return 1;
    }
    (seconds * 10.0).round().clamp(1.0, 255.0) as u8
}

fn gimbal_frame(seq: u16, flags: u8, cmd_id: u8, payload: Vec<u8>) -> Frame {
    Frame { sender: APP, receiver: GIMBAL, seq, flags, cmd_set: CMD_SET_GIMBAL, cmd_id, payload }
}

/// Yaw, roll, pitch as signed tenths: the order both motion commands use.
fn yaw_roll_pitch(pan: f64, tilt: f64, roll: f64) -> Vec<u8> {
    let mut p = Vec::with_capacity(8);
    for v in [pan, roll, tilt] {
        p.extend_from_slice(&tenths(v).to_le_bytes());
    }
    p
}

/// The once-a-second keepalive: APP to CENTER, sent as a response frame, cmd 00/0E, payload 00.
pub fn heartbeat(seq: u16) -> Frame {
    Frame { sender: APP, receiver: CENTER, seq, flags: FLAG_RESPONSE, cmd_set: CMD_SET_GENERAL, cmd_id: CMD_HEARTBEAT, payload: vec![0x00] }
}

/// Speed control (04/0C, no ACK): degrees per second per axis. `active` sets the permission
/// byte; a frame of zeros without it hands the axes back.
pub fn speed(seq: u16, pan: f64, tilt: f64, roll: f64, active: bool) -> Frame {
    let mut payload = yaw_roll_pitch(pan, tilt, roll);
    payload.push(if active { SPEED_PERMISSION } else { 0x00 });
    gimbal_frame(seq, FLAG_NO_ACK, CMD_SPEED, payload)
}

/// Zero speed, permission released.
pub fn stop(seq: u16) -> Frame {
    speed(seq, 0.0, 0.0, 0.0, false)
}

/// Absolute position control (04/14, ACK requested): go to `target` over `seconds`. Axes left
/// `None` are marked invalid so the gimbal keeps them.
pub fn absolute(seq: u16, target: &Axes, seconds: f64) -> Frame {
    let mut control = CTRL_ABSOLUTE;
    if target.pan.is_none() {
        control |= CTRL_YAW_INVALID;
    }
    if target.roll.is_none() {
        control |= CTRL_ROLL_INVALID;
    }
    if target.tilt.is_none() {
        control |= CTRL_PITCH_INVALID;
    }
    let mut payload = yaw_roll_pitch(target.pan.unwrap_or(0.0), target.tilt.unwrap_or(0.0), target.roll.unwrap_or(0.0));
    payload.push(control);
    payload.push(move_tenths(seconds));
    gimbal_frame(seq, FLAG_NEED_ACK, CMD_ABSOLUTE, payload)
}

/// The attitude push (04/05): pitch, roll, yaw as signed tenths at offsets 0, 2 and 4.
pub fn attitude(frame: &Frame) -> Option<Attitude> {
    if frame.cmd_set != CMD_SET_GIMBAL || frame.cmd_id != CMD_ATTITUDE || frame.payload.len() < 6 {
        return None;
    }
    let p = &frame.payload;
    let at = |o: usize| f64::from(i16::from_le_bytes([p[o], p[o + 1]])) / 10.0;
    Some(Attitude { tilt: at(0), roll: at(2), pan: at(4) })
}

/// Whether `frame` acknowledges an absolute move.
pub fn is_absolute_ack(frame: &Frame) -> bool {
    frame.is_response() && frame.cmd_set == CMD_SET_GIMBAL && frame.cmd_id == CMD_ABSOLUTE
}
