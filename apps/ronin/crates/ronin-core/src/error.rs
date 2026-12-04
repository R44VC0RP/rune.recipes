use std::fmt;

use crate::program::ProgramError;

#[derive(Debug)]
pub enum Error {
    /// The adapter is missing, off, or this process has no Bluetooth permission.
    Bluetooth(String),
    /// No matching gimbal was seen while scanning.
    NotFound(String),
    /// The gimbal connected but its GATT service or characteristics are missing.
    Gatt(String),
    /// The link dropped.
    Disconnected,
    /// A step didn't finish in time.
    Timeout(&'static str),
    /// The caller cancelled (Ctrl-C, Stop).
    Cancelled,
    /// A command's values are out of range.
    Invalid(String),
    Program(ProgramError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Bluetooth(m) => write!(f, "Bluetooth: {m}"),
            Error::NotFound(m) => write!(f, "{m}"),
            Error::Gatt(m) => write!(f, "GATT: {m}"),
            Error::Disconnected => write!(f, "the gimbal disconnected"),
            Error::Timeout(what) => write!(f, "timed out waiting for {what}"),
            Error::Cancelled => write!(f, "cancelled"),
            Error::Invalid(m) => write!(f, "{m}"),
            Error::Program(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<btleplug::Error> for Error {
    fn from(e: btleplug::Error) -> Error {
        match e {
            btleplug::Error::NotConnected => Error::Disconnected,
            btleplug::Error::PermissionDenied => Error::Bluetooth(
                "permission denied: allow Bluetooth for this app (or the terminal running roninctl) in System Settings > Privacy & Security > Bluetooth".into(),
            ),
            other => Error::Bluetooth(other.to_string()),
        }
    }
}

impl From<ProgramError> for Error {
    fn from(e: ProgramError) -> Error {
        Error::Program(e)
    }
}
