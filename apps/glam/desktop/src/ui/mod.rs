//! The window: a left rail, a slim page header and the working surface. Notices float in the
//! overlay layer so they never push the page around.

pub mod collections;
pub mod devices;
pub mod lighting;
pub mod live;
pub mod sdk;
pub mod settings;
pub mod widgets;

use rune::{Align, El, ScrollSpec, col, el, icon, row, text};
use rune_kit::{Kit, Spinner};

use crate::app::{App, CollectionKind, Tab, Tone};
use crate::theme;
use widgets::SIDEBAR;

pub fn view(s: &App, cx: &mut rune::Cx<App>) -> El {
    // The engine's saved Appearance wins; "system" (or no setting) follows macOS.
    let dark = match s.snapshot.as_ref().and_then(|snapshot| snapshot.settings.get("theme")).and_then(|theme| theme.as_str()) {
        Some("light") => false,
        Some("dark") => true,
        _ => cx.system_dark(),
    };
    let k = theme::kit(dark);
    let mut layer = Vec::new();
    let body = row()
        .key("shell")
        .w_full()
        .h_full()
        .fill(k.c.page)
        .child(sidebar(s, k))
        .child(el().w(1.0).h_full().fill(k.c.border_muted))
        .child(main(s, k, &mut layer));
    if let Some(notice) = &s.notice {
        layer.push(
            col()
                .key("notices")
                .role("region")
                .label("Notifications")
                .pin(None, None, Some(20.0), Some(20.0))
                .child(widgets::toast(k, notice, s.notice_fraction())),
        );
    }
    rune_kit::root(body, layer)
}

fn sidebar(s: &App, k: &Kit) -> El {
    let mut rail = col()
        .key("sidebar")
        .w(SIDEBAR)
        .h_full()
        .padding(10.0)
        .gap(1.0)
        .fill(k.c.layer_01);

    rail = rail.child(
        row()
            .key("brand")
            .h(46.0)
            .px(6.0)
            .mb(6.0)
            .gap(9.0)
            .center_y()
            .child(
                el().size(26.0, 26.0).pixels(crate::icons::brand()),
            )
            .child(text("Glam").font(k.ty.ui_medium).color(k.c.text_base)),
    );

    for tab in [Tab::Lighting, Tab::Devices, Tab::LiveView] {
        rail = rail.child(nav_item(k, tab, s));
    }
    rail = rail.child(
        row().h(30.0).px(9.0).pt(12.0).center_y().child(text("Saved").font(k.ty.small_medium).color(k.c.text_faint)),
    );
    for tab in [Tab::Scenes, Tab::Groups, Tab::Presets, Tab::QuickActions, Tab::Workspace] {
        rail = rail.child(nav_item(k, tab, s));
    }
    rail = rail.child(el().grow(1.0));
    rail = rail.child(nav_item(k, Tab::Settings, s));
    rail = rail.child(el().h(8.0)).child(connection_footer(s, k));
    rail
}

fn nav_item(k: &Kit, tab: Tab, s: &App) -> El {
    // The SDK is a page inside Settings, so Settings stays lit while it is open.
    let active = s.tab == tab || (tab == Tab::Settings && s.tab == Tab::Sdk);
    let fg = if active { k.c.text_base } else { k.c.text_muted };
    let icon_color = if active { k.c.icon_accent } else { k.c.icon_muted };
    let mut item = row()
        .key(format!("nav-{}", tab.label()))
        .role("button")
        .label(tab.label().to_owned())
        .h(30.0)
        .px(9.0)
        .gap(9.0)
        .center_y()
        .radius(k.radius.md)
        .fill(if active { k.c.layer_03 } else { rune::Color::TRANSPARENT })
        .hover(k.c.hover)
        .press(k.c.pressed)
        .on_press(move |s: &mut App| {
            s.tab = tab;
            s.form = None;
            s.confirm_delete = None;
            s.open = None;
            s.search = rune::TextEdit::new("");
            if tab == Tab::LiveView && s.camera_devices.is_none() {
                s.refresh_cameras();
            }
        })
        .child(icon(tab.icon(), 16.0).color(icon_color))
        .child(text(tab.label().to_owned()).font(k.ty.ui).color(fg).grow(1.0).shrink().truncate());
    let count = match tab {
        Tab::Devices => Some(s.fixtures().len()),
        Tab::Scenes => Some(s.collection(CollectionKind::Scenes).len()),
        Tab::Groups => Some(s.collection(CollectionKind::Groups).len()),
        Tab::Presets => Some(s.collection(CollectionKind::Presets).len()),
        Tab::QuickActions => Some(s.collection(CollectionKind::QuickActions).len()),
        Tab::Workspace => Some(s.collection(CollectionKind::Workspaces).len()),
        _ => None,
    };
    if let Some(count) = count.filter(|count| *count > 0) {
        item = item.child(text(count.to_string()).font(k.ty.small).color(k.c.text_faint).align(Align::End));
    }
    item
}

/// The one place the connection lives, including the demo: a dot, a word and the action.
// rune-kit's legacy button sizes: the heights, padding and radii Glam was drawn with (ControlSize
// pads wider and rounds more).
#[allow(deprecated)]
fn connection_footer(s: &App, k: &Kit) -> El {
    let connection = s.snapshot.as_ref().map(|snapshot| &snapshot.connection);
    let busy = connection.is_some_and(|c| c.is_busy()) || s.is_pending("connect");
    let (label, tone, detail): (String, Tone, Option<String>) = if s.demo {
        ("Demo".into(), Tone::Warning, Some("Sample lights. Nothing is sent.".into()))
    } else if s.simulated() {
        // rune.recipes: the lights live in the page, and the window says so wherever it is.
        let state = if connection.is_some_and(|c| c.is_connected()) { "In this page only." } else { "Not connected. In this page only." };
        ("Simulated lights".into(), Tone::Warning, Some(format!("{state} Nothing is sent.")))
    } else if let Some(error) = &s.load_error {
        ("Engine unavailable".into(), Tone::Error, Some(widgets::short(error, 90)))
    } else if busy {
        ("Connecting".into(), Tone::Info, None)
    } else if let Some(connection) = connection {
        if connection.is_connected() {
            let detail = if connection.state == "sdk_ready" { Some("Mesh SDK has Bluetooth".to_owned()) } else { None };
            ("Connected".into(), Tone::Good, detail)
        } else {
            let detail = connection.error.clone().filter(|error| !error.is_empty());
            ("Not connected".into(), if detail.is_some() { Tone::Error } else { Tone::Info }, detail)
        }
    } else {
        ("Starting engine".into(), Tone::Info, None)
    };
    let lead = if !s.demo && !s.simulated() && (busy || (connection.is_none() && s.load_error.is_none())) {
        Spinner::new().size(10.0).color(k.c.text_muted).build(k)
    } else {
        widgets::dot(widgets::tone_color(k, tone))
    };
    // Stacked: the state reads in full at any rail width, and its action sits on its own line.
    let top = row()
        .w_full()
        .h(24.0)
        .gap(8.0)
        .center_y()
        .child(el().w(10.0).center().child(lead))
        .child(text(label.clone()).font(k.ty.ui_medium).color(k.c.text_base).grow(1.0).shrink().truncate());
    let mut footer = col()
        .key("connection")
        .role("status")
        .label(label)
        .w_full()
        .px(8.0)
        .py(6.0)
        .gap(2.0)
        .radius(k.radius.md)
        .border(1.0, k.c.border_muted)
        .child(top);
    if let Some(detail) = detail {
        let ink = if tone == Tone::Error { k.c.danger.fg } else { k.c.text_faint };
        footer = footer.child(row().w_full().pl(18.0).child(text(detail).font(k.ty.small).color(ink).wrap().grow(1.0).shrink()));
    }
    let action = if s.demo || s.simulated() || busy {
        None
    } else if let Some(connection) = connection {
        Some(if connection.is_connected() {
            rune_kit::Button::new("Disconnect")
                .variant(rune_kit::ButtonVariant::GhostMuted)
                .size(rune_kit::ButtonSize::Small)
                .on_press(|s: &mut App| s.disconnect())
                .build(k)
        } else {
            rune_kit::Button::new("Connect")
                .variant(rune_kit::ButtonVariant::Neutral)
                .size(rune_kit::ButtonSize::Small)
                .on_press(|s: &mut App| s.connect())
                .build(k)
        })
    } else if s.load_error.is_some() {
        Some(
            rune_kit::Button::new("Retry")
                .variant(rune_kit::ButtonVariant::Neutral)
                .size(rune_kit::ButtonSize::Small)
                .on_press(|s: &mut App| s.request_snapshot())
                .build(k),
        )
    } else {
        None
    };
    if let Some(action) = action {
        // The ghost button's own 9 pt inset lines its text up with the label above.
        footer = footer.child(row().w_full().pl(9.0).pt(2.0).child(action));
    }
    footer
}

fn main(s: &App, k: &Kit, layer: &mut Vec<El>) -> El {
    let mut surface = col().key("main").grow(1.0).shrink().h_full().fill(k.c.page);
    surface = surface.child(header(s, k)).child(widgets::divider(k));
    let page = match s.tab {
        Tab::Lighting => lighting::view(s, k, layer),
        Tab::Devices => devices::view(s, k),
        Tab::LiveView => live::view(s, k, layer),
        Tab::Scenes => collections::view(s, k, CollectionKind::Scenes),
        Tab::Groups => collections::view(s, k, CollectionKind::Groups),
        Tab::Presets => collections::view(s, k, CollectionKind::Presets),
        Tab::QuickActions => collections::view(s, k, CollectionKind::QuickActions),
        Tab::Workspace => collections::view(s, k, CollectionKind::Workspaces),
        Tab::Sdk => sdk::view(s, k, layer),
        Tab::Settings => settings::view(s, k),
    };
    surface.child(
        col()
            .key(format!("page-{}", s.tab.label()))
            .grow(1.0)
            .shrink()
            .w_full()
            .fill(k.c.page)
            .scroll(ScrollSpec { stick_bottom: false })
            .clip_fade(0.0, 12.0, 0.0, 24.0)
            .child(page),
    )
}

// rune-kit's legacy button sizes: the heights, padding and radii Glam was drawn with (ControlSize
// pads wider and rounds more).
#[allow(deprecated)]
fn header(s: &App, k: &Kit) -> El {
    let mut right = row().gap(10.0).center_y();
    if let Some(label) = s.pending_label() {
        right = right.child(
            row()
                .gap(6.0)
                .center_y()
                .child(Spinner::new().size(11.0).color(k.c.text_muted).build(k))
                .child(text(label.to_owned()).font(k.ty.text_xsmall).color(k.c.text_muted)),
        );
    }
    right = right.child(widgets::icon_button(k, &crate::icons::REFRESH, "Refresh", |s: &mut App| s.refresh()));
    let title = if s.tab == Tab::Sdk {
        row()
            .gap(4.0)
            .center_y()
            .child(
                rune_kit::Button::new("Settings")
                    .variant(rune_kit::ButtonVariant::GhostMuted)
                    .size(rune_kit::ButtonSize::Small)
                    .on_press(|s: &mut App| s.tab = Tab::Settings)
                    .build(k),
            )
            .child(icon(&crate::icons::CHEVRON, 12.0).color(k.c.icon_faint))
            .child(text(s.tab.label()).font(k.ty.body_medium).color(k.c.text_base).pl(4.0))
    } else {
        row().child(text(s.tab.label()).font(k.ty.body_medium).color(k.c.text_base))
    };
    row()
        .key("header")
        .w_full()
        .h(52.0)
        .px(widgets::PAGE_PAD)
        .center_y()
        .justify_between()
        .child(title)
        .child(right)
}
