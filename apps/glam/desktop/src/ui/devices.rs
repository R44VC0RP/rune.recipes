//! Devices: every configured light, what it reported last and what it supports, with
//! network setup, pairing, local management and firmware below.

use rune::{El, Tx, col, el, row, text};
use rune_kit::{Kit, SegmentedControl, Spinner};
use serde_json::Value;

use crate::app::{App, DeviceConfirmKind, FirmwareScope, Tab, Tone};
use crate::model::{Caps, Fixture, compact};
use crate::sim::MacOnly;
use crate::ui::widgets::{
    self, Field, card, card_box, caption, chip, control_row, danger, divider, empty_state, fact, faint, ghost,
    inline_note, primary, primary_tx, secondary, status,
};

pub fn view(s: &App, k: &Kit) -> El {
    let base = widgets::page(16.0);
    let Some(snapshot) = s.snapshot.as_ref() else {
        return base.child(empty_state(
            k,
            &crate::icons::DEVICES,
            "Waiting for the lighting engine",
            s.load_error.as_deref().unwrap_or("The engine has not sent its snapshot yet."),
            Some(secondary(k, "Try again", true, |s: &mut App| s.request_snapshot())),
        ));
    };
    if s.fixtures().is_empty() {
        // One card says what to do next: create the network, or pair the first light.
        return base.child(lifecycle_card(s, k).key("lifecycle"));
    }
    let live = s.is_live();
    let total = s.fixtures().len();
    let summary = if live {
        let online = s.fixtures().iter().filter(|f| f.online() == Some(true)).count();
        let offline = s.fixtures().iter().filter(|f| f.online() == Some(false)).count();
        let mut parts = vec![widgets::plural(total, "light", "lights"), format!("{online} online")];
        if offline > 0 {
            parts.push(format!("{offline} offline"));
        }
        parts.join(" · ")
    } else {
        format!("{} · not connected, showing the last known state", widgets::plural(total, "light", "lights"))
    };
    let toolbar = row()
        .key("toolbar")
        .w_full()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(
            col().grow(1.0).shrink().min_w(200.0).child(
                Field::new(&s.search)
                    .placeholder("Filter lights")
                    .icon(&crate::icons::SEARCH)
                    .on_edit(|s: &mut App| &mut s.search)
                    .build(k),
            ),
        )
        .child(secondary(
            k,
            "Scan for lights",
            !s.is_pending("devices.scan") && !s.is_pending("devices.pair") && s.needs_mac(MacOnly::Pairing).is_none(),
            |s: &mut App| s.scan(),
        ))
        .child(secondary(k, "Read status", !s.is_pending("status"), |s: &mut App| s.request_status("all")));

    let mut page = base.child(toolbar);
    if let Some(reason) = s.needs_mac(MacOnly::Pairing) {
        page = page.child(inline_note(k, Tone::Info, reason).key("pairing-note"));
    }
    page = page.child(
        row()
            .key("devices-body")
            .w_full()
            .gap(16.0)
            .items_start()
            .flex_wrap()
            .child(table(s, k, &summary))
            .child(detail(s, k)),
    );
    let pairing_open = !s.scan_devices.is_empty()
        || s.scan_error.is_some()
        || s.pair_target.is_some()
        || s.pair_error.is_some()
        || s.scan_cleanup.is_some()
        || s.is_pending("devices.scan")
        || !snapshot.network.configured;
    if pairing_open {
        page = page.child(lifecycle_card(s, k).key("lifecycle"));
    }
    page = page.child(firmware_card(s, k).key("firmware"));
    if let Some(jobs) = jobs_card(s, k) {
        page = page.child(jobs.key("jobs"));
    }
    page
}

fn table(s: &App, k: &Kit, summary: &str) -> El {
    let filter = s.search.text.trim().to_ascii_lowercase();
    let matches = |fixture: &Fixture| {
        filter.is_empty() || format!("{} {} {}", fixture.display_name(), fixture.model, fixture.key).to_ascii_lowercase().contains(&filter)
    };
    let mut table = card_box(k).grow(20.0).shrink().min_w(420.0).padding(6.0).gap(1.0).child(
        row()
            .w_full()
            .h(30.0)
            .px(10.0)
            .gap(12.0)
            .center_y()
            .child(text(summary.to_owned()).font(k.ty.text_xsmall).color(k.c.text_muted).grow(1.0).shrink().truncate())
            .child(text("State").font(k.ty.small_medium).color(k.c.text_faint).w(92.0))
            .child(text("Supports").font(k.ty.small_medium).color(k.c.text_faint).w(132.0)),
    );
    let mut shown = 0;
    for fixture in s.fixtures().iter().filter(|fixture| matches(fixture)) {
        table = table.child(device_row(s, k, fixture));
        shown += 1;
    }
    if shown == 0 {
        table = table.child(row().w_full().py(28.0).center().child(caption(k, "No light matches this filter")));
    }
    table
}

fn state_text(s: &App, k: &Kit, fixture: &Fixture) -> (String, rune::Color) {
    let live = s.is_live();
    if live && fixture.online() == Some(false) {
        return ("Offline".into(), k.c.warning.fg);
    }
    let on_color = if live { k.c.text_base } else { k.c.text_muted };
    match fixture.state.as_ref() {
        Some(state) => match (state.on, state.brightness) {
            (Some(true), Some(level)) => (format!("On · {level:.0}%"), on_color),
            (Some(true), None) => ("On".into(), on_color),
            (Some(false), _) => ("Off".into(), k.c.text_muted),
            _ => ("Unknown".into(), k.c.text_faint),
        },
        None => ("Unknown".into(), k.c.text_faint),
    }
}

fn online_color(s: &App, k: &Kit, fixture: &Fixture) -> rune::Color {
    match s.online_now(fixture) {
        Some(true) => k.c.success.fg,
        Some(false) => k.c.warning.fg,
        None => k.c.border_strong,
    }
}

fn device_row(s: &App, k: &Kit, fixture: &Fixture) -> El {
    let active = s.selected_fixture.as_deref() == Some(fixture.id.as_str());
    let (state, ink) = state_text(s, k, fixture);
    let id = fixture.id.clone();
    row()
        .key(format!("device-{}", fixture.id))
        .role("button")
        .label(fixture.display_name().to_owned())
        .w_full()
        .min_h(44.0)
        .px(10.0)
        .gap(12.0)
        .center_y()
        .radius(k.radius.md)
        .fill(if active { k.c.layer_03 } else { rune::Color::TRANSPARENT })
        .hover(k.c.hover)
        .press(k.c.pressed)
        .on_press(move |s: &mut App| s.select_fixture(&id))
        .child(
            row()
                .grow(1.0)
                .shrink()
                .gap(10.0)
                .center_y()
                .child(widgets::dot(online_color(s, k, fixture)))
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .child(text(fixture.display_name().to_owned()).font(k.ty.ui).color(k.c.text_base).truncate())
                        .child(text(fixture.model.clone()).font(k.ty.small).color(k.c.text_faint).truncate()),
                ),
        )
        .child(text(state).font(k.ty.text_xsmall).color(ink).w(92.0).truncate())
        .child(text(capability_summary(&fixture.caps())).font(k.ty.text_xsmall).color(k.c.text_muted).w(132.0).truncate())
}

fn capability_summary(caps: &Caps) -> String {
    if caps.known == Some(false) {
        return "Unknown".into();
    }
    let mut parts = Vec::new();
    if caps.supports_cct() {
        parts.push("CCT");
    }
    if caps.supports_hsi() {
        parts.push("HSI");
    }
    if caps.supports_gm() {
        parts.push("GM");
    }
    if caps.supports_fan() {
        parts.push("Fan");
    }
    if caps.has_effects() {
        parts.push("Effects");
    }
    if parts.is_empty() { "Not reported".into() } else { parts.join(", ") }
}

fn detail(s: &App, k: &Kit) -> El {
    let mut block = card_box(k).key("detail").w(300.0).min_w(300.0).grow(1.0).padding(16.0).gap(10.0);
    let Some(fixture) = s.selected() else {
        return block.child(caption(k, "Select a light to see its details."));
    };
    let caps = fixture.caps();
    let state = fixture.state.as_ref();
    let (status_label, tone) = if !s.is_live() {
        ("Last known state", Tone::Info)
    } else {
        match fixture.online() {
            Some(true) => ("Online", Tone::Good),
            Some(false) => ("Offline", Tone::Warning),
            None => ("Status unknown", Tone::Info),
        }
    };
    let colour = match state {
        Some(state) if state.mode.as_deref() == Some("hsi") => match (state.hue, state.saturation) {
            (Some(hue), Some(saturation)) => format!("HSI · {hue:.0}° · {saturation:.0}%"),
            _ => "HSI".into(),
        },
        Some(state) => match (state.cct, state.gm) {
            (Some(cct), Some(gm)) if gm.abs() >= 0.5 => format!("{cct:.0} K · GM {gm:+.0}"),
            (Some(cct), _) => format!("{cct:.0} K"),
            _ => "Unknown".into(),
        },
        None => "Unknown".into(),
    };
    let (power, _) = state_text(s, k, fixture);
    block = block
        .child(
            col()
                .gap(2.0)
                .child(text(fixture.display_name().to_owned()).font(k.ty.body_medium).color(k.c.text_base).wrap())
                .child(text(fixture.model.clone()).font(k.ty.text_xsmall).color(k.c.text_muted)),
        )
        .child(status(k, status_label, tone))
        .child(
            col()
                .w_full()
                .child(fact(k, "State", &power))
                .child(fact(k, "Colour", &colour))
                .child(fact(k, "Last seen", &widgets::observed(state.and_then(|state| state.observed_at.as_deref())))),
        )
        .child(
            row()
                .gap(8.0)
                .child(primary(k, "Control", true, {
                    let target = fixture.target().to_owned();
                    move |s: &mut App| {
                        s.select_target(target.clone());
                        s.tab = Tab::Lighting;
                    }
                }))
                .child(secondary(k, "Read status", true, {
                    let target = fixture.target().to_owned();
                    move |s: &mut App| s.request_status(&target)
                })),
        )
        .child(divider(k))
        .child(text("Supports").font(k.ty.small_medium).color(k.c.text_faint));
    let support = |value: Option<bool>, yes: String| match value {
        Some(true) => yes,
        Some(false) => "No".into(),
        None => "Not reported".into(),
    };
    let cct = if caps.cct_range_reported {
        format!("{:.0}–{:.0} K", caps.cct_min, caps.cct_max)
    } else {
        "Yes, range not reported".into()
    };
    let mut supports = col()
        .w_full()
        .child(fact(k, "CCT", &support(caps.cct, cct)))
        .child(fact(k, "HSI / RGB", &support(caps.hsi.or(caps.rgb), "Yes".into())))
        .child(fact(
            k,
            "Green–magenta",
            &if caps.gm_unverified { "Range unverified, in Mesh SDK".to_owned() } else { support(caps.gm, "Yes".into()) },
        ));
    // Only what the light reports: an unreported extra is left out rather than listed as missing.
    if caps.fan.is_some() {
        supports = supports.child(fact(k, "Fan", &support(caps.fan, "Yes, in Mesh SDK".into())));
    }
    if caps.boost.is_some() {
        supports = supports.child(fact(k, "Boost", &support(caps.boost, "Yes, in Mesh SDK".into())));
    }
    if caps.supports_identify() {
        supports = supports.child(fact(k, "Identify", "Yes"));
    }
    if !caps.effects.is_empty() {
        supports = supports.child(fact(k, "Effects", &caps.effects.len().to_string()));
    }
    block = block.child(supports);
    if let Some(note) = caps.provenance() {
        block = block.child(faint(k, note));
    }
    block = block
        .child(faint(k, format!("Mesh address {} · {}", fixture.address, fixture.target())))
        .child(divider(k))
        .child(manage_section(s, k, fixture));
    block
}

/// Rename, forget on this Mac, or reset and remove. Each confirmation opens in place.
fn manage_section(s: &App, k: &Kit, fixture: &Fixture) -> El {
    let mut block = col().key("manage").w_full().gap(8.0).child(text("Manage").font(k.ty.small_medium).color(k.c.text_faint));
    let confirm = s.device_confirm.as_ref().filter(|confirm| confirm.id == fixture.id);
    match confirm {
        Some(confirm) if confirm.kind == DeviceConfirmKind::Remove => {
            let removing = s.is_pending("devices.remove");
            block = block.child(
                col()
                    .key("remove-confirm")
                    .w_full()
                    .gap(8.0)
                    .padding(12.0)
                    .radius(k.radius.md)
                    .fill(k.c.danger.bg)
                    .border(1.0, k.c.danger.border)
                    .child(text(format!("Reset and remove {}?", confirm.name)).font(k.ty.text_small_medium).color(k.c.danger.fg).wrap())
                    .child(caption(
                        k,
                        "This sends a factory reset. Its record is removed only once the light is seen again as unpaired; otherwise the record is kept.",
                    ))
                    .child(
                        row()
                            .gap(6.0)
                            .flex_wrap()
                            .child(ghost(k, "Cancel", !removing, |s: &mut App| s.cancel_device_confirm()))
                            .child(danger(k, if removing { "Resetting…" } else { "Reset and remove" }, !removing, |s: &mut App| {
                                s.confirm_device_action()
                            })),
                    ),
            );
        }
        Some(confirm) => {
            let forgetting = s.is_pending("devices.forget");
            block = block.child(
                col()
                    .key("forget-confirm")
                    .w_full()
                    .gap(8.0)
                    .padding(12.0)
                    .radius(k.radius.md)
                    .fill(k.c.layer_02)
                    .border(1.0, k.c.border_muted)
                    .child(text(format!("Forget {} on this Mac?", confirm.name)).font(k.ty.text_small_medium).color(k.c.text_base).wrap())
                    .child(caption(
                        k,
                        "Only this Mac's record is removed. The light isn't reset, stays on the mesh and can be paired again.",
                    ))
                    .child(
                        row()
                            .gap(6.0)
                            .flex_wrap()
                            .child(ghost(k, "Cancel", !forgetting, |s: &mut App| s.cancel_device_confirm()))
                            .child(secondary(k, if forgetting { "Forgetting…" } else { "Forget" }, !forgetting, |s: &mut App| {
                                s.confirm_device_action()
                            })),
                    ),
            );
        }
        None => {
            let typed = s.rename_edit.text.trim();
            let can_rename = !typed.is_empty() && typed != fixture.display_name() && !s.is_pending("devices.rename");
            block = block
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(
                            Field::new(&s.rename_edit)
                                .placeholder("Light name")
                                .on_edit(|s: &mut App| &mut s.rename_edit)
                                .on_submit(|s: &mut App, _tx: &mut Tx| s.rename_fixture())
                                .build(k)
                                .grow(1.0)
                                .shrink(),
                        )
                        .child(secondary(k, "Rename", can_rename, |s: &mut App| s.rename_fixture())),
                )
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .flex_wrap()
                        .child(secondary(k, "Forget…", true, |s: &mut App| s.ask_forget()))
                        .child(danger(k, "Reset and remove…", s.needs_mac(MacOnly::Reset).is_none(), |s: &mut App| s.ask_remove())),
                );
            if let Some(reason) = s.needs_mac(MacOnly::Reset) {
                block = block.child(faint(k, reason));
            }
            if let Some(error) = &s.rename_error {
                block = block.child(inline_note(k, Tone::Error, error.clone()));
            }
        }
    }
    if let Some(error) = &s.device_error {
        block = block.child(inline_note(k, Tone::Warning, error.clone()));
    }
    block
}

/// Network setup when there is none; otherwise scanning and pairing.
fn lifecycle_card(s: &App, k: &Kit) -> El {
    let network = s.snapshot.as_ref().map(|snapshot| snapshot.network.clone()).unwrap_or_default();
    let mut block = card(k).padding(18.0).gap(12.0);
    if !network.configured {
        let creating = s.is_pending("network.create");
        block = block
            .child(heading(
                k,
                "Set up your network",
                "Glam keeps a mesh network for your lights on this Mac. Creating it prepares the keys used for pairing and doesn't touch any light.",
            ))
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .flex_wrap()
                    .child(
                        col().grow(1.0).shrink().min_w(220.0).child(
                            Field::new(&s.network_name)
                                .placeholder("Network name")
                                .on_edit(|s: &mut App| &mut s.network_name)
                                .on_submit(|s: &mut App, _tx: &mut Tx| s.create_network())
                                .build(k),
                        ),
                    )
                    .child(primary(k, if creating { "Creating…" } else { "Create network" }, !creating, |s: &mut App| s.create_network())),
            );
        if let Some(error) = &s.network_error {
            block = block.child(inline_note(k, Tone::Error, error.clone()));
        }
        if let Some(summary) = &s.network_summary {
            block = block.child(inline_note(k, Tone::Good, summary.clone()));
        }
        return block;
    }

    let scanning = s.is_pending("devices.scan");
    let pairing = s.is_pending("devices.pair");
    let first = s.fixtures().is_empty();
    let has_results = !s.scan_devices.is_empty() || s.scan_cleanup.is_some();
    let mut actions = row().gap(8.0).center_y();
    if has_results && !scanning {
        actions = actions.child(ghost(k, "Clear", !pairing, |s: &mut App| s.clear_scan_results()));
    }
    let scan_label = if scanning { "Scanning…" } else if has_results { "Scan again" } else { "Scan for lights" };
    let can_scan = !scanning && !pairing && s.needs_mac(MacOnly::Pairing).is_none();
    actions = actions.child(if first && !has_results {
        primary(k, scan_label, can_scan, |s: &mut App| s.scan())
    } else {
        secondary(k, scan_label, can_scan, |s: &mut App| s.scan())
    });
    let network_name = if network.name.is_empty() { "your network".to_owned() } else { network.name.clone() };
    block = block.child(
        row()
            .w_full()
            .gap(12.0)
            .items_start()
            .flex_wrap()
            .child(
                heading(
                    k,
                    if first { "Pair your first light" } else { "Pair a light" },
                    &format!("Put the light in pairing mode and keep it near this Mac. It joins {network_name}."),
                )
                .grow(1.0)
                .shrink()
                .min_w(260.0),
            )
            .child(actions),
    );
    if let Some(reason) = s.needs_mac(MacOnly::Pairing) {
        block = block.child(inline_note(k, Tone::Info, reason));
    }
    if scanning {
        block = block.child(
            row()
                .gap(8.0)
                .center_y()
                .child(Spinner::new().size(10.0).color(k.c.text_muted).build(k))
                .child(caption(k, "Looking for unpaired lights…")),
        );
    }
    if let Some(error) = &s.scan_error {
        block = block.child(inline_note(k, Tone::Error, error.clone()));
    }
    if !scanning {
        let mut line = Vec::new();
        if let Some(cleanup) = &s.scan_cleanup {
            line.push(cleanup.clone());
        }
        if !s.scan_warnings.is_empty() {
            line.push(s.scan_warnings.join(", "));
        }
        if !line.is_empty() {
            block = block.child(faint(k, line.join(" · ")));
        }
        if s.scan_devices.is_empty() && s.scan_cleanup.is_some() && s.pair_error.is_none() {
            block = block.child(caption(k, "No unpaired lights answered. Put the light in pairing mode, bring it closer, then scan again."));
        }
    }
    let mut list = col().key("scan-results").w_full().gap(2.0);
    for device in &s.scan_devices {
        let chosen = s.pair_target.as_ref().is_some_and(|target| target.device_ref == device.device_ref);
        let device_for_pair = device.clone();
        let mut line = row()
            .key(format!("scan-{}", device.device_ref))
            .w_full()
            .min_h(44.0)
            .px(10.0)
            .gap(12.0)
            .center_y()
            .radius(k.radius.md)
            .fill(if chosen { k.c.layer_03 } else { rune::Color::TRANSPARENT })
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .gap(1.0)
                    .child(text(device.name.clone()).font(k.ty.ui).color(k.c.text_base).truncate())
                    .child(faint(
                        k,
                        match device.rssi {
                            Some(rssi) => format!("Unpaired · signal {rssi} dBm"),
                            None => "Unpaired · signal unknown".into(),
                        },
                    )),
            );
        if !chosen {
            line = line.child(
                rune_kit::Button::new("Pair…")
                    .variant(rune_kit::ButtonVariant::Neutral)
                    .disabled(pairing || scanning)
                    .on_press_tx(move |s: &mut App, tx: &mut Tx| {
                        s.begin_pair(device_for_pair.clone());
                        tx.scroll_into_view("pair-confirm");
                    })
                    .build(k),
            );
        }
        list = list.child(line);
        if chosen {
            list = list.child(pair_confirm(s, k, &network_name));
        }
    }
    if !s.scan_devices.is_empty() {
        block = block.child(list);
    }
    if s.pair_target.is_none()
        && let Some(error) = &s.pair_error
    {
        block = block.child(inline_note(k, Tone::Error, error.clone()));
    }
    block
}

fn heading(k: &Kit, title: &str, detail: &str) -> El {
    col()
        .gap(3.0)
        .child(text(title.to_owned()).font(k.ty.body_medium).color(k.c.text_base))
        .child(caption(k, detail.to_owned()))
}

/// The pairing confirmation, directly under the light it is for.
fn pair_confirm(s: &App, k: &Kit, network_name: &str) -> El {
    let Some(target) = s.pair_target.as_ref() else { return el() };
    let pairing = s.is_pending("devices.pair");
    let mut panel = col()
        .key("pair-confirm")
        .w_full()
        .gap(10.0)
        .padding(14.0)
        .radius(k.radius.md)
        .fill(k.c.bg_base)
        .border(1.0, k.c.border_strong)
        .child(text(format!("Pair {} with {network_name}?", target.name)).font(k.ty.ui_medium).color(k.c.text_base).wrap())
        .child(caption(k, "This adds the light to your mesh over Bluetooth. Pair only the light in front of you."));
    if let Some(error) = &s.pair_error {
        return panel.child(inline_note(k, Tone::Error, error.clone())).child(
            row()
                .gap(8.0)
                .child(ghost(k, "Cancel", true, |s: &mut App| s.cancel_pair()))
                .child(primary(k, "Scan again", !s.is_pending("devices.scan"), |s: &mut App| s.scan())),
        );
    }
    panel = panel
        .child(control_row(
            k,
            "Name",
            Field::new(&s.pair_name)
                .placeholder("Name for this light (optional)")
                .on_edit(|s: &mut App| &mut s.pair_name)
                .on_submit(|s: &mut App, _tx: &mut Tx| s.confirm_pair())
                .build(k)
                .grow(1.0)
                .shrink(),
            None,
        ))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .child(ghost(k, "Cancel", !pairing, |s: &mut App| s.cancel_pair()))
                .child(primary(k, if pairing { "Pairing…" } else { "Pair light" }, !pairing, |s: &mut App| s.confirm_pair())),
        );
    panel
}

const COMPONENTS: [&str; 5] = ["ctr", "dr", "ble", "bt", "rf"];

#[derive(PartialEq)]
enum Next {
    Check,
    Download,
    Prepare,
    None,
}

fn firmware_card(s: &App, k: &Kit) -> El {
    let f = &s.firmware;
    let checking = s.is_pending("firmware.check");
    let downloading = s.is_pending("firmware.download");
    let preparing = s.is_pending("firmware.prepare");
    let pending = checking
        || downloading
        || preparing
        || ["firmware.update", "jobs.cancel", "jobs.verify"].iter().any(|action| s.is_pending(action));
    let active_job = s.firmware_busy_elsewhere();
    let unconfirmed_job = s.snapshot.as_ref().is_some_and(|snapshot| {
        snapshot.jobs.iter().any(|job| job.get("state").and_then(Value::as_str) == Some("unconfirmed"))
    });
    // With simulated lights nothing here can run: the steps stay off and the card says why.
    let unavailable = s.needs_mac(MacOnly::Firmware);
    let busy = pending || active_job || unavailable.is_some();
    let scope_picker = SegmentedControl::new(&["Selected light", "All lights"], Some(if f.scope == FirmwareScope::All { 1 } else { 0 }))
        .width(Some(240.0))
        .on_pick(|s: &mut App, index: usize, tx: &mut Tx| {
            s.firmware_set_scope(if index == 1 { FirmwareScope::All } else { FirmwareScope::Selected });
            tx.instant();
        })
        .build(k);
    let mut block = card(k).padding(18.0).gap(12.0).child(
        row()
            .w_full()
            .gap(12.0)
            .items_start()
            .flex_wrap()
            .child(heading(k, "Firmware", &format!("For {}. Nothing is installed until you confirm a prepared plan.", firmware_scope_name(s))).grow(1.0).shrink().min_w(260.0))
            .child(scope_picker),
    );
    if s.fixtures().is_empty() || !s.snapshot.as_ref().is_some_and(|snapshot| snapshot.network.configured) {
        return block.child(caption(k, "Pair a light before checking firmware."));
    }
    let mut components = row().gap(6.0).flex_wrap();
    for component in COMPONENTS {
        let selected = f.components.iter().any(|value| value == component);
        components = components.child(chip(k, component.to_ascii_uppercase(), selected, !busy, move |s: &mut App| {
            s.firmware_toggle_component(component)
        }));
    }
    block = block.child(control_row(
        k,
        "Components",
        row().grow(1.0).shrink().gap(12.0).center_y().flex_wrap().child(components).child(faint(k, "BT and RF can be checked and downloaded, not installed.")),
        None,
    ));

    let can_check = !busy && s.firmware_selection_ready();
    let can_download = !busy && s.firmware_selection_ready();
    // After an install finishes, those packages are spent: check again rather than reinstall.
    let job_state = s.firmware_job().and_then(|job| job.get("state")).and_then(Value::as_str).map(str::to_owned);
    let can_prepare = !busy && !unconfirmed_job && s.firmware_can_prepare() && f.plan.is_empty() && job_state.as_deref() != Some("succeeded");
    let next = if job_state.is_some() {
        Next::None
    } else if f.check.is_none() && f.downloads.is_empty() {
        Next::Check
    } else if f.downloads.is_empty() {
        Next::Download
    } else if can_prepare {
        Next::Prepare
    } else {
        Next::None
    };
    let step = |label: &str, working: bool, working_label: &str, enabled: bool, is_next: bool, action: fn(&mut App)| {
        let shown = if working { working_label.to_owned() } else { label.to_owned() };
        if is_next { primary(k, shown, enabled, action) } else { secondary(k, shown, enabled, action) }
    };
    let mut pipeline = row()
        .key("firmware-steps")
        .w_full()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(step("Check for updates", checking, "Checking…", can_check, next == Next::Check, |s: &mut App| s.firmware_check()))
        .child(step("Download", downloading, "Downloading…", can_download, next == Next::Download, |s: &mut App| s.firmware_download()))
        .child(step("Prepare install", preparing, "Preparing…", can_prepare, next == Next::Prepare, |s: &mut App| s.firmware_prepare()));
    if pending {
        pipeline = pipeline.child(Spinner::new().size(10.0).color(k.c.text_muted).build(k));
    }
    block = block.child(pipeline);
    if let Some(reason) = unavailable {
        block = block.child(inline_note(k, Tone::Info, reason));
    }
    if f.components.iter().all(|component| !["ctr", "dr", "ble"].contains(&component.as_str())) {
        block = block.child(inline_note(k, Tone::Info, "Only BT or RF is selected, so this can be checked and downloaded but not installed."));
    }
    if unconfirmed_job {
        block = block.child(inline_note(k, Tone::Warning, "A previous install is unconfirmed. Verify its versions before installing again."));
    }
    if active_job && s.firmware_job().is_none() {
        block = block.child(inline_note(k, Tone::Warning, "Another firmware job is running. Wait for it to finish, or cancel it, first."));
    }
    if let Some(error) = &f.error {
        let waiting = matches!(error.code.as_str(), "busy" | "unconfirmed" | "stale_plan" | "download_required" | "selection_required" | "download_only");
        block = block.child(inline_note(k, if waiting { Tone::Warning } else { Tone::Error }, error.message.clone()));
    }
    if let Some(stale) = &f.stale {
        block = block.child(inline_note(k, Tone::Warning, stale.clone()));
    }
    if let Some(check) = &f.check {
        block = block.child(divider(k)).child(firmware_check_view(s, k, check));
    }
    if !f.downloads.is_empty() {
        block = block.child(divider(k)).child(firmware_downloads_view(s, k));
    }
    if !f.plan.is_empty() {
        block = block.child(divider(k)).child(firmware_plan_view(s, k));
    }
    if let Some(job) = s.firmware_job() {
        block = block.child(divider(k)).child(firmware_job_view(s, k, job));
    }
    block
}

fn firmware_scope_name(s: &App) -> String {
    match s.firmware.scope {
        FirmwareScope::Selected => s
            .selected()
            .map(|fixture| fixture.display_name().to_owned())
            .unwrap_or_else(|| "the selected light".into()),
        FirmwareScope::All => format!("all {}", widgets::plural(s.fixtures().len(), "light", "lights")),
    }
}

fn firmware_fixture_name(s: &App, id: Option<&str>) -> String {
    id.and_then(|id| s.fixtures().iter().find(|fixture| fixture.id == id))
        .map(|fixture| fixture.display_name().to_owned())
        .or_else(|| id.map(str::to_owned))
        .unwrap_or_else(|| "Unknown light".into())
}

fn section_title(k: &Kit, title: &str, badge: El, note: Option<String>) -> El {
    let mut line = row()
        .w_full()
        .gap(10.0)
        .center_y()
        .flex_wrap()
        .child(text(title.to_owned()).font(k.ty.text_small_medium).color(k.c.text_base))
        .child(badge);
    if let Some(note) = note {
        line = line.child(faint(k, note));
    }
    line
}

fn name_cell(k: &Kit, name: String) -> El {
    text(name).font(k.ty.ui).color(k.c.text_base).w(200.0).shrink().truncate()
}

fn component_cell(k: &Kit, component: &str) -> El {
    text(component.to_ascii_uppercase()).font(k.ty.small_medium).color(k.c.text_muted).w(40.0)
}

fn relation_label(relation: &str, package: Option<bool>) -> &'static str {
    match (relation, package) {
        ("newer", Some(false)) => "Newer version, no package",
        ("newer", _) => "Update available",
        ("same", _) => "Up to date",
        ("older", _) => "Installed is newer",
        _ => "Unknown",
    }
}

fn firmware_check_view(s: &App, k: &Kit, value: &Value) -> El {
    let summary = value.get("summary");
    let count = |key: &str| summary.and_then(|summary| summary.get(key)).and_then(Value::as_u64).unwrap_or(0);
    let (errors, updates, unknown) = (count("errors"), count("updates_available"), count("unknown"));
    let (label, tone) = if updates > 0 {
        (widgets::plural(updates as usize, "update available", "updates available"), Tone::Info)
    } else if unknown > 0 {
        (format!("{unknown} unknown"), Tone::Warning)
    } else {
        ("No update found".to_owned(), Tone::Good)
    };
    let note = if errors > 0 { Some(format!("{} couldn't be checked", widgets::plural(errors as usize, "light", "lights"))) } else { None };
    let mut block = col().key("firmware-check").w_full().gap(6.0).child(section_title(k, "Check", status(k, label, tone), note));
    for entry in value.get("fixtures").and_then(Value::as_array).into_iter().flatten() {
        let name = firmware_fixture_name(s, entry.get("id").and_then(Value::as_str));
        let checks: Vec<&Value> = entry
            .get("result")
            .and_then(|result| result.get("checks"))
            .and_then(Value::as_array)
            .map(|checks| checks.iter().collect())
            .unwrap_or_default();
        if let Some(error) = entry.get("error") {
            let message = error.get("message").and_then(Value::as_str).unwrap_or("The check failed.");
            block = block.child(
                row().w_full().min_h(26.0).gap(10.0).center_y().child(name_cell(k, name)).child(
                    text(message.to_owned()).font(k.ty.text_xsmall).color(k.c.danger.fg).grow(1.0).shrink().wrap(),
                ),
            );
            continue;
        }
        if checks.is_empty() {
            block = block.child(
                row().w_full().min_h(26.0).gap(10.0).center_y().child(name_cell(k, name.clone())).child(faint(k, "No component versions reported")),
            );
        }
        for (index, check) in checks.iter().enumerate() {
            let kind = check.get("kind").and_then(Value::as_str).unwrap_or("component");
            let current = check.get("current_version").and_then(Value::as_str).filter(|v| !v.is_empty()).unwrap_or("unknown");
            let remote = check.get("remote_version").and_then(Value::as_str).filter(|v| !v.is_empty()).unwrap_or("unknown");
            let relation = check.get("version_relation").and_then(Value::as_str).unwrap_or("unknown");
            let package = check.get("package_available").and_then(Value::as_bool);
            block = block.child(
                row()
                    .w_full()
                    .min_h(26.0)
                    .gap(10.0)
                    .center_y()
                    .child(name_cell(k, if index == 0 { name.clone() } else { String::new() }))
                    .child(component_cell(k, kind))
                    .child(text(format!("{current} → {remote}")).font(k.ty.mono).color(k.c.text_base).w(110.0))
                    .child(faint(k, relation_label(relation, package))),
            );
        }
        let unknown = entry
            .get("metadata")
            .and_then(|metadata| metadata.get("unknown"))
            .and_then(Value::as_array)
            .map(|unknown| unknown.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))
            .unwrap_or_default();
        if !unknown.is_empty() {
            block = block.child(row().pl(210.0).child(faint(k, format!("Not reported by the light: {unknown}"))));
        }
    }
    block
}

fn firmware_downloads_view(s: &App, k: &Kit) -> El {
    let mut block = col().key("firmware-downloads").w_full().gap(6.0).child(section_title(
        k,
        "Downloaded",
        status(k, widgets::plural(s.firmware.downloads.len(), "package", "packages"), Tone::Info),
        Some("Saved on this Mac. Nothing installed.".into()),
    ));
    for artifact in &s.firmware.downloads {
        let component = artifact.get("component").and_then(Value::as_str).unwrap_or("component");
        let version = artifact.get("version").and_then(Value::as_str).unwrap_or("unknown");
        let size = artifact.get("size").and_then(Value::as_f64).unwrap_or(0.0);
        let sha = artifact.get("sha256").and_then(Value::as_str).unwrap_or("");
        let primary_path = artifact.get("primary").and_then(Value::as_str).unwrap_or("");
        let filename = std::path::Path::new(primary_path).file_name().and_then(|name| name.to_str()).unwrap_or(primary_path);
        let installable = artifact.get("installable").and_then(Value::as_bool) == Some(true);
        block = block.child(
            row()
                .w_full()
                .min_h(26.0)
                .gap(10.0)
                .center_y()
                .child(name_cell(k, firmware_fixture_name(s, artifact.get("fixture_id").and_then(Value::as_str))))
                .child(component_cell(k, component))
                .child(text(version.to_owned()).font(k.ty.mono).color(k.c.text_base).w(110.0))
                .child(faint(k, format!("{} · {:.1} MB · sha256 {}", widgets::short(filename, 28), size / 1_048_576.0, widgets::short(sha, 13))).grow(1.0).shrink())
                .child(if installable { status(k, "Installable", Tone::Good) } else { status(k, "Download only", Tone::Info) }),
        );
    }
    block
}

fn firmware_plan_view(s: &App, k: &Kit) -> El {
    let plan = &s.firmware.plan;
    let lights = plan
        .iter()
        .filter_map(|step| step.get("fixture_id").and_then(Value::as_str))
        .collect::<std::collections::HashSet<_>>()
        .len();
    let current = s.firmware_plan_current();
    let blocked = s.firmware_busy_elsewhere()
        || s.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.jobs.iter().any(|job| job.get("state").and_then(Value::as_str) == Some("unconfirmed"))
        });
    let mut block = col().key("firmware-plan").w_full().gap(6.0).child(section_title(
        k,
        "Install plan",
        status(k, "Prepared · not installed", Tone::Warning),
        Some(format!("{} · {}", widgets::plural(lights, "light", "lights"), widgets::plural(plan.len(), "step", "steps"))),
    ));
    let mut lines = Vec::new();
    for step in plan {
        let name = firmware_fixture_name(s, step.get("fixture_id").and_then(Value::as_str));
        let component = step.get("component").and_then(Value::as_str).unwrap_or("component");
        let version = step.get("version").and_then(Value::as_str).unwrap_or("unknown");
        let installed = step.get("current_version").and_then(Value::as_str).unwrap_or("unknown");
        lines.push(format!("{name} · {} {installed} → {version}", component.to_ascii_uppercase()));
        block = block.child(
            row()
                .w_full()
                .min_h(26.0)
                .gap(10.0)
                .center_y()
                .child(name_cell(k, name))
                .child(component_cell(k, component))
                .child(text(format!("{installed} → {version}")).font(k.ty.mono).color(k.c.text_base)),
        );
    }
    if !current {
        return block.child(inline_note(k, Tone::Warning, "This plan was prepared for a different selection, so it can't be installed. Prepare it again."));
    }
    if s.firmware.confirm_install {
        let installing = s.is_pending("firmware.update");
        let mut confirm = col()
            .key("firmware-confirm")
            .w_full()
            .gap(8.0)
            .padding(14.0)
            .radius(k.radius.md)
            .fill(k.c.danger.bg)
            .border(1.0, k.c.danger.border)
            .child(
                text(format!("Install firmware on {}?", widgets::plural(lights, "light", "lights")))
                    .font(k.ty.ui_medium)
                    .color(k.c.danger.fg),
            );
        for line in lines {
            confirm = confirm.child(text(line).font(k.ty.text_xsmall_medium).color(k.c.text_base).wrap());
        }
        confirm = confirm
            .child(caption(
                k,
                "Keep these lights powered and near this Mac until the job ends. A step counts only after it reports done and its new version is read back.",
            ))
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .justify_end()
                    .child(ghost(k, "Cancel", !installing, |s: &mut App| s.firmware_cancel_install()))
                    .child(danger(k, if installing { "Starting…" } else { "Install firmware" }, !blocked && !installing, |s: &mut App| {
                        s.firmware_confirm_install()
                    })),
            );
        return block.child(confirm);
    }
    block.child(
        row()
            .w_full()
            .gap(10.0)
            .center_y()
            .child(faint(k, "Nothing is installed until you confirm.").grow(1.0).shrink())
            .child(primary_tx(k, "Review install", !blocked, |s: &mut App, tx: &mut Tx| {
                s.firmware_request_install();
                tx.scroll_into_view("firmware-confirm");
            })),
    )
}

fn job_state(state: &str) -> (&'static str, Tone) {
    match state {
        "queued" => ("Queued", Tone::Info),
        "running" => ("Running", Tone::Info),
        "succeeded" => ("Succeeded", Tone::Good),
        "failed" => ("Failed", Tone::Error),
        "unconfirmed" => ("Unconfirmed", Tone::Warning),
        "partial" => ("Partial", Tone::Warning),
        "cancelled" => ("Cancelled", Tone::Info),
        "finished" => ("Finished", Tone::Info),
        _ => ("Unknown", Tone::Info),
    }
}

fn error_text(error: &Value) -> String {
    error
        .get("message")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| widgets::short(&compact(error), 160))
}

fn firmware_job_view(s: &App, k: &Kit, job: &Value) -> El {
    let state = job.get("state").and_then(Value::as_str).unwrap_or("unknown");
    let (label, tone) = job_state(state);
    let steps = job.get("steps").and_then(Value::as_u64).unwrap_or(0);
    let step = job.get("step").and_then(Value::as_u64).unwrap_or(0);
    let result = job.get("result").unwrap_or(&Value::Null);
    let attempted = result.get("steps").and_then(Value::as_array).map(Vec::len).unwrap_or(0) as u64;
    let unattempted = result.get("unattempted").and_then(Value::as_u64).unwrap_or_else(|| steps.saturating_sub(attempted));
    let terminal = !matches!(state, "queued" | "running");
    let mut block = col().key("firmware-job").w_full().gap(8.0).child(section_title(
        k,
        "Install job",
        status(k, label, tone),
        Some(format!("Step {step} of {steps}")),
    ));
    let meaning = match state {
        "queued" => "Queued. No step has started yet.".to_owned(),
        "running" => "Installing. A step counts only after it reports done and its new version is read back.".to_owned(),
        "succeeded" => "Every step reported done and its new version was read back.".to_owned(),
        "failed" => "A step failed and the remaining steps did not run. Nothing after it was installed.".to_owned(),
        "unconfirmed" => "The SDK didn't prove the install finished. Verify the versions before trusting it.".to_owned(),
        "partial" => format!(
            "{} finished and verified; {} not attempted.",
            widgets::plural(attempted as usize, "step", "steps"),
            widgets::plural(unattempted as usize, "step was", "steps were")
        ),
        "cancelled" => "Cancelled before any step started. Nothing was installed.".to_owned(),
        _ => "The engine reported a state this window doesn't recognise.".to_owned(),
    };
    let meaning_tone = match state {
        "succeeded" => Tone::Good,
        "failed" => Tone::Error,
        "unconfirmed" | "partial" => Tone::Warning,
        _ => Tone::Info,
    };
    block = block.child(inline_note(k, meaning_tone, meaning));
    if s.firmware.cancel_requested && !terminal {
        block = block.child(inline_note(k, Tone::Warning, "Cancel requested. The job keeps going until the engine reports it stopped."));
    }
    if let Some(error) = job.get("error").filter(|error| !error.is_null()) {
        block = block.child(text(error_text(error)).font(k.ty.small).color(k.c.danger.fg).wrap());
    }
    for step_value in result.get("steps").and_then(Value::as_array).into_iter().flatten() {
        let name = firmware_fixture_name(s, step_value.get("fixture_id").and_then(Value::as_str));
        let component = step_value.get("component").and_then(Value::as_str).unwrap_or("component");
        let expected = step_value.get("expected_version").and_then(Value::as_str).unwrap_or("unknown");
        let response = step_value.get("response");
        let flag = |key: &str| response.and_then(|response| response.get(key)).and_then(Value::as_bool);
        let reported = if flag("success") == Some(true) && flag("completed") == Some(true) {
            "Reported done"
        } else if flag("success") == Some(false) {
            "Failed"
        } else if flag("accepted") == Some(true) {
            "In progress"
        } else {
            "No report"
        };
        let verification = step_value.get("verification");
        let verified = verification.and_then(|v| v.get("verified")).and_then(Value::as_bool);
        let observed = verification.and_then(|v| v.get("observed_version")).and_then(Value::as_str);
        let (check, check_tone) = match verified {
            Some(true) => (format!("Verified {expected}"), Tone::Good),
            Some(false) => (
                observed.map(|value| format!("Not verified · reads {value}")).unwrap_or_else(|| "Not verified".into()),
                Tone::Warning,
            ),
            None => ("Not verified yet".into(), Tone::Info),
        };
        block = block.child(
            row()
                .w_full()
                .min_h(26.0)
                .gap(10.0)
                .center_y()
                .child(name_cell(k, name))
                .child(component_cell(k, component))
                .child(text(expected.to_owned()).font(k.ty.mono).color(k.c.text_base).w(110.0))
                .child(faint(k, reported).w(96.0))
                .child(status(k, check, check_tone)),
        );
    }
    let mut actions = row().w_full().gap(8.0).flex_wrap();
    if !terminal {
        let requested = s.firmware.cancel_requested;
        actions = actions.child(danger(k, if requested { "Cancel requested" } else { "Cancel job" }, !requested && !s.is_pending("jobs.cancel"), |s: &mut App| {
            s.firmware_cancel_job()
        }));
    } else if attempted > 0 {
        let verifying = s.is_pending("jobs.verify");
        actions = actions.child(secondary(k, if verifying { "Reading versions…" } else { "Verify versions" }, !verifying, |s: &mut App| {
            s.firmware_verify_job()
        }));
    }
    block = block.child(actions);
    let verification = s.firmware.verify.as_ref().and_then(|value| value.get("verification")).or_else(|| job.get("verification"));
    if let Some(checks) = verification.and_then(Value::as_array).filter(|checks| !checks.is_empty()) {
        block = block.child(firmware_verify_view(s, k, checks));
    }
    block
}

fn firmware_verify_view(s: &App, k: &Kit, checks: &[Value]) -> El {
    let verified_all = checks.iter().all(|check| check.get("verified").and_then(Value::as_bool) == Some(true));
    let mut block = col().key("firmware-verify").w_full().gap(4.0).child(section_title(
        k,
        "Version read back",
        status(k, if verified_all { "All verified" } else { "Not all verified" }, if verified_all { Tone::Good } else { Tone::Warning }),
        None,
    ));
    for check in checks {
        let name = firmware_fixture_name(s, check.get("fixture_id").and_then(Value::as_str));
        let component = check.get("component").and_then(Value::as_str).unwrap_or("component");
        let expected = check.get("expected_version").and_then(Value::as_str).unwrap_or("unknown");
        let observed = check.get("observed_version").and_then(Value::as_str).unwrap_or("unknown");
        let verified = check.get("verified").and_then(Value::as_bool) == Some(true);
        block = block.child(
            row()
                .w_full()
                .min_h(26.0)
                .gap(10.0)
                .center_y()
                .child(name_cell(k, name))
                .child(component_cell(k, component))
                .child(text(format!("expected {expected} · reads {observed}")).font(k.ty.mono).color(k.c.text_base).grow(1.0).shrink())
                .child(status(k, if verified { "Verified" } else { "Not verified" }, if verified { Tone::Good } else { Tone::Warning })),
        );
        if let Some(reason) = check.get("error").and_then(|error| error.get("message")).and_then(Value::as_str) {
            block = block.child(row().pl(210.0).child(faint(k, reason.to_owned())));
        }
    }
    block
}

fn jobs_card(s: &App, k: &Kit) -> Option<El> {
    let jobs = s.snapshot.as_ref().map(|snapshot| snapshot.jobs.as_slice()).unwrap_or(&[]);
    let current = s.firmware.job_id.as_deref();
    let visible: Vec<&Value> = jobs
        .iter()
        .rev()
        .filter(|job| job.get("id").and_then(Value::as_str) != current)
        .take(8)
        .collect();
    if visible.is_empty() {
        return None;
    }
    let mut block = card(k).padding(18.0).gap(8.0).child(
        row()
            .w_full()
            .gap(12.0)
            .center_y()
            .child(heading(k, "Other jobs", "SDK work the engine is running or has finished.").grow(1.0).shrink())
            .child(secondary(k, "Refresh", true, |s: &mut App| s.request_snapshot())),
    );
    for job in visible {
        let method = job.get("method").and_then(Value::as_str).unwrap_or("operation");
        let (label, tone) = job_state(job.get("state").and_then(Value::as_str).unwrap_or("unknown"));
        let mut line = row()
            .w_full()
            .min_h(30.0)
            .gap(12.0)
            .center_y()
            .child(text(method.to_owned()).font(k.ty.mono).color(k.c.text_base).w(220.0).shrink().truncate())
            .child(status(k, label, tone))
            .child(el().grow(1.0));
        if let Some(error) = job.get("error").filter(|value| !value.is_null()) {
            line = line.child(text(widgets::short(&error_text(error), 80)).font(k.ty.small).color(k.c.danger.fg).shrink().truncate());
        }
        if let Some(started) = job.get("started_at").and_then(Value::as_str) {
            line = line.child(text(widgets::observed(Some(started))).font(k.ty.small).color(k.c.text_faint));
        }
        block = block.child(line);
    }
    Some(block)
}
