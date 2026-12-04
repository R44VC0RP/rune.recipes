//! Keyframe programs: the JSON file `roninctl play` runs and the Ronin app opens, edits and saves.
//!
//! ```json
//! {
//!   "version": 1,
//!   "name": "Slow reveal",
//!   "keyframes": [
//!     { "pan": 0, "tilt": 0, "roll": 0, "duration": 2, "hold": 1 },
//!     { "pan": -60, "tilt": -10, "duration": 6, "hold": 0.5 }
//!   ]
//! }
//! ```
//!
//! Each keyframe is an absolute target in degrees reached over `duration` seconds (0.1 to 25.5,
//! sent in tenths), then held for `hold` seconds. An axis left out keeps its current angle.
//! Unknown fields are errors, so a typo doesn't silently do nothing.

use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::gimbal::{self, Axes};

pub const VERSION: u32 = 1;
/// The longest hold a keyframe may ask for, in seconds.
pub const MAX_HOLD: f64 = 3600.0;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Program {
    #[serde(default = "version")]
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub keyframes: Vec<Keyframe>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keyframe {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pan: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tilt: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roll: Option<f64>,
    /// Seconds the move to this keyframe takes.
    pub duration: f64,
    /// Seconds to stay once there.
    #[serde(default)]
    pub hold: f64,
}

fn version() -> u32 {
    VERSION
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramError(pub String);

impl fmt::Display for ProgramError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ProgramError {}

impl Default for Keyframe {
    fn default() -> Keyframe {
        Keyframe { pan: Some(0.0), tilt: Some(0.0), roll: Some(0.0), duration: 2.0, hold: 0.0 }
    }
}

impl Keyframe {
    pub fn target(&self) -> Axes {
        Axes { pan: self.pan, tilt: self.tilt, roll: self.roll }
    }

    pub fn check(&self) -> Result<(), String> {
        let target = self.target();
        if target.is_empty() {
            return Err("sets no axis (give pan, tilt or roll)".into());
        }
        target.check("degrees")?;
        gimbal::check_move_seconds(self.duration)?;
        if !self.hold.is_finite() || !(0.0..=MAX_HOLD).contains(&self.hold) {
            return Err(format!("hold is 0 to {MAX_HOLD} seconds, not {}", self.hold));
        }
        Ok(())
    }
}

impl Default for Program {
    fn default() -> Program {
        Program { version: VERSION, name: None, keyframes: vec![Keyframe::default()] }
    }
}

impl Program {
    pub fn validate(&self) -> Result<(), ProgramError> {
        if self.version != VERSION {
            return Err(ProgramError(format!("program version {} isn't supported (expected {VERSION})", self.version)));
        }
        if self.keyframes.is_empty() {
            return Err(ProgramError("the program has no keyframes".into()));
        }
        for (i, k) in self.keyframes.iter().enumerate() {
            k.check().map_err(|e| ProgramError(format!("keyframe {}: {e}", i + 1)))?;
        }
        Ok(())
    }

    /// Parses and validates program JSON.
    pub fn from_json(json: &str) -> Result<Program, ProgramError> {
        let program: Program = serde_json::from_str(json).map_err(|e| ProgramError(format!("invalid program JSON: {e}")))?;
        program.validate()?;
        Ok(program)
    }

    pub fn to_json(&self) -> String {
        let mut s = serde_json::to_string_pretty(self).unwrap_or_default();
        s.push('\n');
        s
    }

    pub fn load(path: &Path) -> Result<Program, ProgramError> {
        let json = std::fs::read_to_string(path).map_err(|e| ProgramError(format!("can't read {}: {e}", path.display())))?;
        Program::from_json(&json).map_err(|e| ProgramError(format!("{}: {e}", path.display())))
    }

    /// Validates, then writes through a temporary file so a failed save leaves the old file.
    pub fn save(&self, path: &Path) -> Result<(), ProgramError> {
        self.validate()?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, self.to_json()).map_err(|e| ProgramError(format!("can't write {}: {e}", tmp.display())))?;
        std::fs::rename(&tmp, path).map_err(|e| ProgramError(format!("can't replace {}: {e}", path.display())))
    }

    /// Seconds the program takes: every move and hold.
    pub fn total_seconds(&self) -> f64 {
        self.keyframes.iter().map(|k| k.duration + k.hold).sum()
    }
}

/// An angle or time for people: up to one decimal, no trailing zero ("-45", "12.5").
pub fn fmt_num(v: f64) -> String {
    let r = (v * 10.0).round() / 10.0;
    let r = if r == 0.0 { 0.0 } else { r };
    if r.fract() == 0.0 { format!("{r:.0}") } else { format!("{r:.1}") }
}
