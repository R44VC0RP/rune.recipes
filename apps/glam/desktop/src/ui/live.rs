//! Live View: a camera monitor for framing and light checks. Nothing opens until Start is
//! pressed; leaving the page stops capture. Frames are rune::Pixels, at most 640 by 480.

use rune::{El, col, el, icon, row, text};
use rune_kit::{Kit, Spinner};

use crate::app::{App, Tone};
use crate::sim::MacOnly;
use crate::ui::widgets::{self, MenuOption, card, caption, dropdown, faint, ghost, inline_note, primary, secondary};

pub fn view(s: &App, k: &Kit, layer: &mut Vec<El>) -> El {
    let running = s.camera_running();
    let pending = s.camera_pending.as_deref();
    // With simulated lights (rune.recipes) there is no camera to open, and the page says so.
    let unavailable = s.needs_mac(MacOnly::Camera);
    let live = !s.demo && unavailable.is_none();

    let cameras = s.cameras();
    let selected = cameras.iter().position(|device| Some(device.id.as_str()) == s.camera_selected.as_deref());
    let current = selected
        .and_then(|index| cameras.get(index))
        .map(|device| device.name.clone())
        .unwrap_or_else(|| if cameras.is_empty() { "No camera found".into() } else { "Choose a camera".into() });
    let options = cameras.iter().map(|device| MenuOption { label: device.name.clone(), detail: None, dot: None }).collect();
    let picker = dropdown(
        k,
        s,
        "camera",
        &current,
        options,
        selected,
        260.0,
        live && !running && pending.is_none() && !cameras.is_empty(),
        layer,
        |s: &mut App, index| s.menu_choose("camera", index),
    );
    let action = if running {
        secondary(k, "Stop", pending.is_none() || pending == Some("Opening camera"), |s: &mut App| s.stop_camera())
    } else {
        primary(
            k,
            match pending {
                Some("Opening camera") => "Starting",
                Some("Stopping camera") => "Stopping",
                _ => "Start",
            },
            live && pending.is_none() && s.camera_selected.is_some(),
            |s: &mut App| s.start_camera(),
        )
    };
    let mut toolbar = row().w_full().gap(8.0).center_y().flex_wrap().child(picker);
    if live {
        toolbar = toolbar.child(ghost(k, "Find cameras", !running && pending.is_none(), |s: &mut App| s.refresh_cameras()));
    }
    if let Some(label) = pending {
        toolbar = toolbar.child(
            row()
                .gap(6.0)
                .center_y()
                .child(Spinner::new().size(10.0).color(k.c.text_muted).build(k))
                .child(caption(k, label.to_owned())),
        );
    }
    toolbar = toolbar.child(el().grow(1.0)).child(action);

    let mut page = widgets::page(14.0).child(toolbar);
    if let Some(error) = &s.camera_error {
        page = page.child(inline_note(k, Tone::Error, error.clone()).key("camera-error"));
    }

    let mut stage = card(k).key("stage").padding(12.0).gap(10.0);
    let frame = s.camera_pixels.as_ref().filter(|pixels| {
        let (width, height) = pixels.size();
        running && width > 0 && height > 0
    });
    stage = stage.child(match frame {
        Some(pixels) => row()
            .w_full()
            .center()
            .child(el().key("camera-frame").size(640.0, 480.0).radius(k.radius.md).pixels(pixels)),
        None => {
            let (title, detail) = if s.demo {
                ("Camera preview isn't part of the demo", "Run the app normally to monitor a camera.")
            } else if let Some(reason) = unavailable {
                ("Live View needs the Mac app", reason)
            } else if running {
                ("Waiting for the first frame", "")
            } else {
                ("Camera off", "Choose a camera and press Start.")
            };
            col()
                .w_full()
                .h(360.0)
                .gap(6.0)
                .center()
                .radius(k.radius.md)
                .fill(k.c.layer_01)
                .child(icon(&crate::icons::PLAY, 22.0).color(k.c.icon_faint))
                .child(text(title).font(k.ty.ui_medium).color(k.c.text_muted))
                .child(faint(k, detail))
        }
    });
    let mut footer = row().w_full().gap(10.0).center_y().child(
        faint(k, "Frames stay in this window. Nothing is recorded or uploaded.").grow(1.0).shrink(),
    );
    if let Some(status) = s.camera_status.as_ref().filter(|_| running) {
        footer = footer.child(
            text(format!("{} × {} · {}", status.width, status.height, widgets::plural(status.frames as usize, "frame", "frames")))
                .font(k.ty.mono)
                .color(k.c.text_muted),
        );
    }
    stage = stage.child(footer);
    page.child(stage)
}
