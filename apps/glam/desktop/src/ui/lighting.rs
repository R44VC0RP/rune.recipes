//! Lighting: one control card for the chosen target and a list of lights to pick from.

use rune::{Align, El, Tx, col, el, icon, row, text};
use rune_kit::{Kit, SegmentedControl, Spinner, State};

use crate::app::{App, ColourField, DraftMode, Tab, Tone};
use crate::model::{Caps, Fixture};
use crate::ui::widgets::{
    self, Field, MenuOption, card_box, control_row, divider, dropdown, empty_state, faint, inline_note,
    primary, secondary, slider, value_note,
};

pub fn view(s: &App, k: &Kit, layer: &mut Vec<El>) -> El {
    let base = widgets::page(16.0);
    if s.snapshot.is_none() {
        return base.child(match &s.load_error {
            Some(error) => empty_state(
                k,
                &crate::icons::WARNING,
                "The lighting engine isn't responding",
                &widgets::short(error, 240),
                Some(secondary(k, "Try again", true, |s: &mut App| s.request_snapshot())),
            ),
            None => empty_state(k, &crate::icons::LAMP, "Starting the lighting engine", "This usually takes a few seconds.", None),
        });
    }
    if s.fixtures().is_empty() {
        return base.child(empty_state(
            k,
            &crate::icons::LAMP,
            "No lights yet",
            "Import your lights from amaran Desktop, or scan for lights nearby.",
            Some(
                row()
                    .gap(8.0)
                    .child(primary(k, "Import from amaran Desktop", true, |s: &mut App| s.tab = Tab::Settings))
                    .child(secondary(k, "Scan nearby", true, |s: &mut App| {
                        s.tab = Tab::Devices;
                        s.scan();
                    })),
            ),
        ));
    }
    base.child(
        row()
            .key("lighting-body")
            .w_full()
            .gap(16.0)
            .items_start()
            .flex_wrap()
            .child(control_card(s, k, layer))
            .child(lights_card(s, k)),
    )
}

fn control_card(s: &App, k: &Kit, layer: &mut Vec<El>) -> El {
    let caps = s.target_caps();
    let offline = s.target_offline().is_some();
    let single = s.target != "all";
    let mut card = card_box(k).key("control").grow(20.0).shrink().min_w(400.0).padding(18.0).gap(12.0);

    let mut head = row().w_full().gap(12.0).center_y().child(target_menu(s, k, layer)).child(el().grow(1.0));
    if let Some(status) = &s.control_status {
        head = head.child(if status.busy {
            row()
                .gap(6.0)
                .center_y()
                .child(Spinner::new().size(10.0).color(k.c.text_muted).build(k))
                .child(text(status.label.clone()).font(k.ty.text_xsmall_medium).color(k.c.text_muted))
        } else {
            widgets::status(k, status.label.clone(), status.tone)
        });
    }
    card = card.child(col().key("head").w_full().gap(6.0).child(head).child(target_summary(s, k, caps.as_ref())));
    if offline {
        card = card.child(
            row()
                .key("offline")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(inline_note(k, Tone::Warning, "This light is offline. Its controls return when it reports again.").grow(1.0).shrink())
                .child(secondary(k, "Read status", true, |s: &mut App| {
                    let target = s.target.clone();
                    s.request_status(&target);
                })),
        );
    }
    card = card.child(divider(k));

    // Power and brightness.
    let power_index = match s.draft.on {
        Some(true) => Some(0),
        Some(false) => Some(1),
        None => None,
    };
    let mut power = SegmentedControl::new(&["On", "Off"], power_index).width(Some(150.0));
    if offline {
        power = power.segment_state(0, State::Disabled).segment_state(1, State::Disabled);
    }
    let power = power
        .on_pick(|s: &mut App, index: usize, tx: &mut Tx| {
            s.set_power(index == 0);
            tx.instant();
        })
        .build(k);
    let power_note = match (s.draft.on, single) {
        (None, true) => Some(value_note(k, "Unknown")),
        (None, false) => Some(value_note(k, "Mixed")),
        _ => None,
    };
    let mut power_row = row().grow(1.0).shrink().center_y().child(power).child(el().grow(1.0));
    if let Some(note) = power_note {
        power_row = power_row.child(note);
    }
    card = card.child(control_row(k, "Power", power_row, None));
    let brightness_value = if s.draft.mixed { None } else { Some(format!("{:.0}%", s.draft.brightness)) };
    let brightness = slider(k, "Brightness", s.draft.brightness, 0.0, 100.0, None, offline, |s: &mut App, value, phase| {
        s.drag_brightness(value.round(), phase)
    });
    card = card.child(match brightness_value {
        Some(value) => control_row(k, "Brightness", brightness, Some(value)),
        None => control_row(k, "Brightness", brightness, None).child(value_note(k, "Mixed")),
    });
    card = card.child(divider(k));

    // Colour.
    let (cct_ok, hsi_ok) = caps.as_ref().map(|caps| (caps.supports_cct(), caps.supports_hsi())).unwrap_or((true, true));
    let mut modes = SegmentedControl::new(&["CCT", "HSI"], Some(if s.draft.mode == DraftMode::Hsi { 1 } else { 0 })).width(Some(150.0));
    if !cct_ok {
        modes = modes.segment_state(0, State::Disabled);
    }
    if !hsi_ok {
        modes = modes.segment_state(1, State::Disabled);
    }
    let modes = modes
        .on_pick(|s: &mut App, index: usize, tx: &mut Tx| {
            s.set_mode(if index == 1 { DraftMode::Hsi } else { DraftMode::Cct });
            tx.instant();
        })
        .build(k);
    let swatch_color = match s.draft.mode {
        DraftMode::Cct => widgets::temperature_color(s.draft.cct),
        DraftMode::Hsi => widgets::hsi_color(s.draft.hue, s.draft.saturation),
    };
    let swatch = row()
        .w(widgets::VALUE_W)
        .child(el().grow(1.0))
        .child(el().size(34.0, 20.0).radius(k.radius.sm).fill(swatch_color).border(1.0, k.c.border_base));
    card = card.child(control_row(k, "Colour", row().grow(1.0).shrink().child(modes), None).child(swatch));

    let mode_ok = match s.draft.mode {
        DraftMode::Cct => cct_ok,
        DraftMode::Hsi => hsi_ok,
    };
    let colour_off = offline || !mode_ok;
    let gm = caps.as_ref().is_some_and(Caps::supports_gm);
    match s.draft.mode {
        DraftMode::Cct => {
            let (min, max) = caps.as_ref().map(|caps| (caps.cct_min as f32, caps.cct_max as f32)).unwrap_or((2000.0, 10000.0));
            let temperature = slider(k, "Temperature", s.draft.cct, min, max, None, colour_off, |s: &mut App, value, phase| {
                s.drag_colour(ColourField::Cct, value.round(), phase)
            });
            card = card.child(if s.draft.mixed_colour {
                control_row(k, "Temperature", temperature, None).child(value_note(k, "Mixed"))
            } else {
                control_row(k, "Temperature", temperature, Some(format!("{:.0} K", s.draft.cct)))
            });
            if gm {
                let tint = slider(k, "Green–magenta", s.draft.gm, -10.0, 10.0, None, colour_off, |s: &mut App, value, phase| {
                    s.drag_colour(ColourField::Gm, value.round(), phase)
                });
                card = card.child(control_row(k, "Green–magenta", tint, Some(signed(s.draft.gm))));
            }
        }
        DraftMode::Hsi => {
            let hue = slider(k, "Hue", s.draft.hue, 0.0, 360.0, None, colour_off, |s: &mut App, value, phase| {
                s.drag_colour(ColourField::Hue, value.round(), phase)
            });
            card = card.child(control_row(k, "Hue", hue, Some(format!("{:.0}°", s.draft.hue))));
            let saturation = slider(k, "Saturation", s.draft.saturation, 0.0, 100.0, None, colour_off, |s: &mut App, value, phase| {
                s.drag_colour(ColourField::Saturation, value.round(), phase)
            });
            card = card.child(control_row(k, "Saturation", saturation, Some(format!("{:.0}%", s.draft.saturation))));
        }
    }
    if !mode_ok && !offline {
        let message = match s.draft.mode {
            DraftMode::Cct if single => "This light doesn't report CCT. Use HSI instead.",
            DraftMode::Cct => "None of these lights report CCT.",
            DraftMode::Hsi if single => "This light doesn't report HSI or RGB. Use CCT instead.",
            DraftMode::Hsi => "None of these lights report HSI or RGB.",
        };
        card = card.child(inline_note(k, Tone::Info, message).key("mode-note"));
    } else if let Some(reach) = s.colour_reach() {
        card = card.child(row().key("reach-note").pl(widgets::LABEL_W + 14.0).child(faint(k, reach)));
    }
    if s.draft.colour_pending && mode_ok {
        let label = match s.draft.mode {
            DraftMode::Cct => "Apply CCT",
            DraftMode::Hsi => "Apply HSI",
        };
        card = card.child(
            row()
                .key("apply")
                .w_full()
                .pl(widgets::LABEL_W + 14.0)
                .gap(10.0)
                .center_y()
                .child(faint(k, "The light changes mode when you apply or move a slider.").grow(1.0).shrink())
                .child(primary(k, label, !offline, |s: &mut App| s.apply_colour())),
        );
    }

    if single && let Some(fixture) = s.target_fixture() {
        if let Some(more) = more_section(s, k, fixture, offline, layer) {
            card = card.child(divider(k).key("more-divider")).child(more.key("more"));
        }
    }
    card
}

fn signed(value: f32) -> String {
    let rounded = value.round() as i32;
    match rounded {
        0 => "0".into(),
        v if v > 0 => format!("+{v}"),
        v => format!("−{}", v.abs()),
    }
}

fn target_menu(s: &App, k: &Kit, layer: &mut Vec<El>) -> El {
    let live = s.is_live();
    let mut options = vec![MenuOption {
        label: "All lights".into(),
        detail: Some(widgets::plural(s.fixtures().len(), "light", "lights")),
        dot: None,
    }];
    for fixture in s.fixtures() {
        options.push(MenuOption {
            label: fixture.display_name().to_owned(),
            detail: Some(fixture.model.clone()),
            dot: Some(online_color(k, if live { fixture.online() } else { None })),
        });
    }
    dropdown(k, s, "target", &s.target_name(), options, Some(s.target_index()), 280.0, true, layer, |s: &mut App, index| {
        s.menu_choose("target", index)
    })
}

fn target_summary(s: &App, k: &Kit, caps: Option<&Caps>) -> El {
    let live = s.is_live();
    let line = match s.target_fixture() {
        None => {
            let total = s.fixtures().len();
            if live {
                let online = s.fixtures().iter().filter(|fixture| fixture.online() == Some(true)).count();
                format!("{} · {online} online", widgets::plural(total, "light", "lights"))
            } else {
                format!("{} · not connected, showing the last known state", widgets::plural(total, "light", "lights"))
            }
        }
        Some(fixture) => {
            let mut parts = vec![fixture.model.clone()];
            if live {
                parts.push(
                    match fixture.online() {
                        Some(true) => "Online",
                        Some(false) => "Offline",
                        None => "Status unknown",
                    }
                    .into(),
                );
            } else {
                parts.push("Last known state".into());
            }
            if let Some(caps) = caps.filter(|caps| caps.supports_cct() && caps.cct_range_reported && caps.provenance().is_none()) {
                parts.push(format!("{:.0}–{:.0} K", caps.cct_min, caps.cct_max));
            } else if let Some(caps) = caps.filter(|caps| caps.provenance().is_some()) {
                parts.push(if caps.known == Some(false) { "capabilities unknown" } else { "vendor defaults, unverified" }.into());
            }
            parts.join(" · ")
        }
    };
    text(line).font(k.ty.text_xsmall).color(k.c.text_muted).wrap()
}

/// Effects, Identify (only when the light reports it) and the named route to the Mesh SDK
/// for fan and boost: only for one light, and only what that light supports.
fn more_section(s: &App, k: &Kit, fixture: &Fixture, offline: bool, layer: &mut Vec<El>) -> Option<El> {
    let caps = fixture.caps();
    let mut block = col().w_full().gap(8.0);
    let mut any = false;
    if !caps.effects.is_empty() {
        any = true;
        let options = caps
            .effects
            .iter()
            .map(|effect| MenuOption { label: effect_label(effect), detail: None, dot: None })
            .collect();
        let selected = s.draft.effect.as_deref().and_then(|effect| caps.effects.iter().position(|known| known == effect));
        let current = selected.map(|index| effect_label(&caps.effects[index])).unwrap_or_else(|| "Choose an effect".into());
        let picker = row()
            .grow(1.0)
            .shrink()
            .gap(8.0)
            .center_y()
            .flex_wrap()
            .child(dropdown(k, s, "effect", &current, options, selected, 240.0, !offline, layer, |s: &mut App, index| {
                s.menu_choose("effect", index)
            }))
            .child(secondary(k, "Run effect", !offline && selected.is_some(), |s: &mut App| s.apply_effect()))
            .child(faint(k, widgets::plural(caps.effects.len(), "effect", "effects")));
        block = block.child(control_row(k, "Effect", picker, None)).child(control_row(
            k,
            "Options",
            Field::new(&s.draft.parameters)
                .placeholder("Optional · advanced parameters as JSON")
                .mono()
                .on_edit(|s: &mut App| &mut s.draft.parameters)
                .build(k)
                .grow(1.0)
                .shrink(),
            None,
        ));
    }
    let mut actions = row().grow(1.0).shrink().gap(8.0).center_y().flex_wrap();
    if caps.supports_identify() {
        any = true;
        actions = actions.child(secondary(k, "Identify", !offline, |s: &mut App| s.identify()));
    }
    if caps.supports_fan() || caps.supports_boost() {
        any = true;
        actions = actions
            .child(secondary(k, "Open Mesh SDK", true, |s: &mut App| s.tab = Tab::Sdk))
            .child(faint(k, "Fan and boost are set there, as advanced SDK calls."));
    }
    if caps.supports_identify() || caps.supports_fan() || caps.supports_boost() {
        block = block.child(control_row(k, "Advanced", actions, None));
    }
    any.then_some(block)
}

/// "tv_2" reads as "TV 2", "systemfx_fault_bulb" as "Fault bulb".
fn effect_label(effect: &str) -> String {
    let base = effect
        .trim_start_matches("systemfx_")
        .trim_start_matches("magic_pixelfx_")
        .trim_start_matches("pixelfx_")
        .trim_start_matches("send");
    let words: Vec<String> = base
        .split('_')
        .filter(|word| !word.is_empty())
        .map(|word| if word.eq_ignore_ascii_case("tv") { "TV".to_owned() } else { word.to_owned() })
        .collect();
    let joined = words.join(" ");
    let mut chars = joined.chars();
    chars.next().map(|first| first.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
}

fn online_color(k: &Kit, online: Option<bool>) -> rune::Color {
    match online {
        Some(true) => k.c.success.fg,
        Some(false) => k.c.warning.fg,
        None => k.c.border_strong,
    }
}

// rune-kit's legacy button sizes: the heights, padding and radii Glam was drawn with (ControlSize
// pads wider and rounds more).
#[allow(deprecated)]
fn lights_card(s: &App, k: &Kit) -> El {
    let live = s.is_live();
    let mut list = card_box(k).key("lights").w(280.0).grow(1.0).padding(6.0).gap(1.0).child(
        row()
            .w_full()
            .h(32.0)
            .pl(10.0)
            .pr(4.0)
            .center_y()
            .child(text("Lights").font(k.ty.ui_medium).color(k.c.text_base).grow(1.0))
            .child(
                rune_kit::Button::new("Devices")
                    .variant(rune_kit::ButtonVariant::GhostMuted)
                    .size(rune_kit::ButtonSize::Small)
                    .on_press(|s: &mut App| s.tab = Tab::Devices)
                    .build(k),
            ),
    );
    let online = s.fixtures().iter().filter(|fixture| fixture.online() == Some(true)).count();
    list = list.child(light_row(
        k,
        "light-all",
        s.target == "all",
        el().w(10.0).center().child(icon(&crate::icons::GROUPS, 13.0).color(k.c.icon_muted)),
        "All lights",
        None,
        if live { format!("{online}/{}", s.fixtures().len()) } else { s.fixtures().len().to_string() },
        "all".into(),
    ));
    for fixture in s.fixtures() {
        let online = if live { fixture.online() } else { None };
        let state = match fixture.state.as_ref() {
            _ if online == Some(false) => "Offline".to_owned(),
            Some(state) => match (state.on, state.brightness) {
                (Some(false), _) => "Off".into(),
                (_, Some(level)) => format!("{level:.0}%"),
                (Some(true), None) => "On".into(),
                _ => "—".into(),
            },
            None => "—".into(),
        };
        list = list.child(light_row(
            k,
            &format!("light-{}", fixture.id),
            s.target == fixture.target(),
            el().w(10.0).center().child(widgets::dot(online_color(k, online))),
            fixture.display_name(),
            Some(fixture.model.as_str()),
            state,
            fixture.target().to_owned(),
        ));
    }
    list
}

#[allow(clippy::too_many_arguments)]
fn light_row(k: &Kit, key: &str, active: bool, lead: El, name: &str, model: Option<&str>, state: String, target: String) -> El {
    let mut words = col().grow(1.0).shrink().gap(0.0).child(text(name.to_owned()).font(k.ty.ui).color(k.c.text_base).truncate());
    if let Some(model) = model {
        words = words.child(text(model.to_owned()).font(k.ty.small).color(k.c.text_faint).truncate());
    }
    row()
        .key(key.to_owned())
        .role("button")
        .label(name.to_owned())
        .w_full()
        .min_h(40.0)
        .px(10.0)
        .gap(10.0)
        .center_y()
        .radius(k.radius.md)
        .fill(if active { k.c.layer_03 } else { rune::Color::TRANSPARENT })
        .hover(k.c.hover)
        .press(k.c.pressed)
        .on_press(move |s: &mut App| s.select_target(target.clone()))
        .child(lead)
        .child(words)
        .child(text(state).font(k.ty.mono).color(k.c.text_muted).align(Align::End))
}
