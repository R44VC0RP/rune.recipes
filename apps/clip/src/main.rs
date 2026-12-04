//! Clip in the menu bar: the app is the library (`lib.rs`).

// A tray app on Windows: no console window (stderr still reaches a redirect from a script).
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() {
    clip::run();
}
