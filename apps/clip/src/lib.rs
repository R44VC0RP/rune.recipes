//! Clip: double-tap ⌃ to record the screen, tap ⌃ once to stop. The review window opens with
//! the recording: drag across the video to crop, across the filmstrip to trim, Return copies a
//! high-quality MP4 to the clipboard. The first run walks through permissions as Hex's does.
//!
//! One app on every platform (src/app.rs, included below) over the platform modules (capture,
//! pipeline, thumbs, gif, menubar, permissions), which have a Linux and a Windows file each
//! with the same names and signatures as the macOS ones.
//!
//! The app is this library: `main.rs` runs it, and `web/` builds it for the browser (wasm32 +
//! WebGPU, `web.rs`), where it is the review window on a demo take (`demo.rs`): no recorder,
//! menu bar, home window or export there.

// Shared by every platform and the browser: the plan, settings, the track, the shot's views,
// the zoom, the review with its player, and the demo take.
mod demo;
mod export;
mod player;
mod review;
mod settings;
mod track;
mod ui;
mod view;
mod windows;
mod zoom;

// The window's: the hotkey's tap logic, the renderer, and the app (src/app.rs, included below)
// with the modules it uses, one file per platform.
#[cfg(not(target_arch = "wasm32"))] mod hotkey;
#[cfg(not(target_arch = "wasm32"))] mod render;
#[cfg(not(target_arch = "wasm32"))] mod home;
#[cfg(not(target_arch = "wasm32"))] mod picker;
#[cfg(not(target_arch = "wasm32"))] mod playback;
#[cfg(not(target_arch = "wasm32"))] mod sound;
#[cfg(target_os = "macos")] mod capture;
#[cfg(target_os = "linux")] #[path = "capture_linux.rs"] mod capture;
#[cfg(windows)] #[path = "capture_windows.rs"] mod capture;
#[cfg(target_os = "macos")] mod gif;
#[cfg(target_os = "linux")] #[path = "gif_linux.rs"] mod gif;
#[cfg(windows)] #[path = "gif_windows.rs"] mod gif;
#[cfg(target_os = "macos")] mod menubar;
#[cfg(target_os = "linux")] #[path = "menubar_linux.rs"] mod menubar;
#[cfg(windows)] #[path = "menubar_windows.rs"] mod menubar;
#[cfg(target_os = "macos")] mod permissions;
#[cfg(target_os = "linux")] #[path = "permissions_linux.rs"] mod permissions;
#[cfg(windows)] #[path = "permissions_windows.rs"] mod permissions;
#[cfg(target_os = "macos")] mod pipeline;
#[cfg(target_os = "linux")] #[path = "pipeline_linux.rs"] mod pipeline;
#[cfg(windows)] #[path = "pipeline_windows.rs"] mod pipeline;
#[cfg(target_os = "macos")] mod thumbs;
#[cfg(target_os = "linux")] #[path = "thumbs_linux.rs"] mod thumbs;
#[cfg(windows)] #[path = "thumbs_windows.rs"] mod thumbs;
#[cfg(target_os = "macos")] mod updater;

// The browser's: the page's entry and what the review needs of the app there.
#[cfg(target_arch = "wasm32")] mod web;
#[cfg(target_arch = "wasm32")] use web::Clip;

use std::path::PathBuf;

/// The review window's size, which the browser build lays out at in place of its still, and
/// the smallest Clip's windows get.
pub const SIZE: (f32, f32) = review::SIZE;
pub const MIN_SIZE: (f32, f32) = (600.0, 480.0);

#[derive(Clone, PartialEq)]
pub enum Phase {
    Idle,
    /// The picker shows: a window, an area or the whole screen.
    Picking,
    Starting,
    Recording,
    Finishing,
    Review,
    Exporting(f32),
    Copied(PathBuf),
}

#[cfg(not(target_arch = "wasm32"))]
pub fn home() -> PathBuf {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    PathBuf::from(std::env::var(var).unwrap_or_else(|_| if cfg!(windows) { "C:\\".into() } else { "/tmp".into() }))
}

#[cfg(not(target_arch = "wasm32"))]
fn clips_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    { home().join("Movies/Clip") }
    #[cfg(windows)]
    { home().join("Videos\\Clip") }
    #[cfg(target_os = "linux")]
    { home().join("Videos/Clip") }
}

#[cfg(not(target_arch = "wasm32"))]
fn raw_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    { home().join("Library/Caches/Clip") }
    #[cfg(windows)]
    { std::env::var("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|_| home().join("AppData\\Local")).join("Clip\\Raw") }
    #[cfg(target_os = "linux")]
    {
        std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|p| p.is_absolute())
            .unwrap_or_else(|| home().join(".cache")).join("clip")
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn reveal_clips() {
    let _ = std::fs::create_dir_all(clips_dir());
    let opener = if cfg!(target_os = "macos") { "/usr/bin/open" } else if cfg!(windows) { "explorer" } else { "xdg-open" };
    let _ = std::process::Command::new(opener).arg(clips_dir()).spawn();
}

#[cfg(not(target_arch = "wasm32"))]
include!("app.rs");

/// Clip in the menu bar, with its windows (`main.rs`).
#[cfg(not(target_arch = "wasm32"))]
pub fn run() {
    app_main();
}
