//! Settings: the connection, importing from amaran Desktop, the engine's preferences, and the
//! advanced corner (Mesh SDK, engine version, runtime details).

use rune::{El, Tx, col, el, row, text};
use rune_kit::{Kit, SegmentedControl};
use serde_json::Value;

use crate::app::{App, Tab, Tone};
use crate::model::compact;
use crate::sim::MacOnly;
use crate::ui::widgets::{
    self, Field, card, card_header, divider, faint, ghost, inline_note, primary, secondary, text_area,
};

pub fn view(s: &App, k: &Kit) -> El {
    widgets::page(16.0).child(
        col()
            .w_full()
            .max_w(780.0)
            .gap(16.0)
            .child(connection_card(s, k))
            .child(import_card(s, k))
            .child(preferences_card(s, k))
            .child(advanced_card(s, k)),
    )
}

fn connection_card(s: &App, k: &Kit) -> El {
    let mut block = card(k).padding(16.0).gap(12.0);
    if s.demo {
        return block
            .child(card_header(k, "Connection", Some("Demo: sample lights only. Nothing is sent to real lights."), None));
    }
    let Some(snapshot) = s.snapshot.as_ref() else {
        let detail = s.load_error.clone().unwrap_or_else(|| "Starting the lighting engine.".into());
        return block.child(card_header(
            k,
            "Connection",
            Some(&widgets::short(&detail, 240)),
            Some(secondary(k, "Try again", true, |s: &mut App| s.request_snapshot())),
        ));
    };
    let connection = &snapshot.connection;
    let (label, tone) = if connection.is_connected() {
        ("Connected", Tone::Good)
    } else if connection.is_busy() {
        ("Connecting", Tone::Info)
    } else {
        ("Not connected", Tone::Info)
    };
    let action = if connection.is_connected() {
        secondary(k, "Disconnect", !s.is_pending("disconnect"), |s: &mut App| s.disconnect())
    } else {
        primary(k, "Connect", !s.is_pending("connect") && !connection.is_busy(), |s: &mut App| s.connect())
    };
    block = block.child(
        row()
            .w_full()
            .gap(12.0)
            .center_y()
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .gap(4.0)
                    .child(text("Connection").font(k.ty.ui_medium).color(k.c.text_base))
                    .child(
                        row()
                            .gap(10.0)
                            .center_y()
                            .child(widgets::status(k, label, tone))
                            .child(faint(k, connection.backend_label().to_owned())),
                    ),
            )
            .child(action),
    );
    let network = &snapshot.network;
    block = block.child(divider(k)).child(
        row()
            .w_full()
            .gap(12.0)
            .center_y()
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .gap(2.0)
                    .child(text("Local network").font(k.ty.text_small_medium).color(k.c.text_base))
                    .child(
                        text(if network.configured {
                            if network.name.is_empty() { "Configured".to_owned() } else { network.name.clone() }
                        } else {
                            "Not created yet".to_owned()
                        })
                        .font(k.ty.text_xsmall)
                        .color(k.c.text_muted),
                    ),
            )
            .child(secondary(k, if network.configured { "Manage lights" } else { "Set up" }, true, |s: &mut App| {
                s.tab = Tab::Devices;
            })),
    );
    block = block.child(faint(k, "Pairing, device management and firmware all run on this Mac. Nothing syncs to the cloud."));
    if let Some(error) = connection.error.as_ref().filter(|error| !error.is_empty()) {
        block = block.child(inline_note(k, Tone::Error, error.clone()));
    }
    block
}

fn import_card(s: &App, k: &Kit) -> El {
    let mut block = card(k)
        .padding(16.0)
        .gap(12.0)
        .child(card_header(
            k,
            "Import from amaran Desktop",
            Some("Copies your lights, saved looks and settings. amaran Desktop's own data is left as it is."),
            None,
        ))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    col().grow(1.0).shrink().child(
                        Field::new(&s.settings_panel.import_path)
                            .placeholder("Database location (leave empty for the default)")
                            .on_edit(|s: &mut App| &mut s.settings_panel.import_path)
                            .build(k),
                    ),
                )
                .child(secondary(k, "Import", !s.is_pending("import_desktop") && s.needs_mac(MacOnly::Import).is_none(), |s: &mut App| {
                    s.import_desktop()
                })),
        )
        .child(faint(k, s.needs_mac(MacOnly::Import).unwrap_or("Importing disconnects from the lights first.")));
    if let Some(summary) = &s.settings_panel.import_summary {
        if !summary.is_empty() {
            block = block.child(divider(k)).child(widgets::caption(k, widgets::short(summary, 400)));
        }
    }
    block
}

fn preferences_card(s: &App, k: &Kit) -> El {
    let mut block = card(k).padding(16.0).gap(4.0);
    let settings = s.snapshot.as_ref().and_then(|snapshot| snapshot.settings.as_object());
    let Some(settings) = settings.filter(|settings| !settings.is_empty()) else {
        return block.child(card_header(k, "Preferences", Some("The engine has not reported any preferences."), None));
    };
    block = block.child(
        card_header(
            k,
            "Preferences",
            None,
            Some(
                row()
                    .gap(6.0)
                    .child(ghost(k, "Reset", true, |s: &mut App| s.reload_settings()))
                    .child(primary(k, "Save", !s.is_pending("settings.set"), |s: &mut App| s.save_settings())),
            ),
        )
        .pb(6.0),
    );
    let mut first = true;
    for (key, value) in settings {
        if !first {
            block = block.child(divider(k));
        }
        first = false;
        let control: El = match value {
            Value::Bool(on) => {
                let on_value = *on;
                let current = s.settings_panel.bools.get(key).copied().unwrap_or(on_value);
                let key_toggle = key.clone();
                let locked = key == "openapi_enabled" && s.needs_mac(MacOnly::LocalApi).is_some();
                widgets::switch(k, current, &setting_title(key), !locked, move |s: &mut App| {
                    let next = !s.settings_panel.bools.get(&key_toggle).copied().unwrap_or(on_value);
                    s.settings_panel.bools.insert(key_toggle.clone(), next);
                })
            }
            Value::String(current) if key == "theme" => {
                const THEMES: [&str; 3] = ["system", "light", "dark"];
                let chosen = s.settings_panel.edits.get(key).map(|edit| edit.text.clone()).unwrap_or_else(|| current.clone());
                SegmentedControl::new(&["System", "Light", "Dark"], THEMES.iter().position(|theme| *theme == chosen))
                    .width(Some(210.0))
                    .on_pick(|s: &mut App, index: usize, tx: &mut Tx| {
                        if let Some(theme) = THEMES.get(index) {
                            s.settings_panel.edits.insert("theme".into(), rune::TextEdit::new(*theme));
                        }
                        tx.instant();
                    })
                    .build(k)
            }
            Value::Number(_) | Value::String(_) => {
                let edit = s
                    .settings_panel
                    .edits
                    .get(key)
                    .cloned()
                    .unwrap_or_else(|| rune::TextEdit::new(value.to_string().trim_matches('"').to_owned()));
                let key_edit = key.clone();
                Field::new(&edit)
                    .width(180.0)
                    .on_edit(move |s: &mut App| s.settings_panel.edits.entry(key_edit.clone()).or_insert_with(|| rune::TextEdit::new("")))
                    .build(k)
            }
            other => {
                let edit = s
                    .settings_panel
                    .json_edits
                    .get(key)
                    .cloned()
                    .unwrap_or_else(|| rune::TextEdit::new(crate::model::pretty(other)));
                let key_edit = key.clone();
                block = block.child(setting_text(k, key, None).py(8.0)).child(text_area(k, &edit, "JSON", 3, move |s: &mut App| {
                    s.settings_panel.json_edits.entry(key_edit.clone()).or_insert_with(|| rune::TextEdit::new(""))
                }));
                continue;
            }
        };
        // The local API needs the engine on a Mac: with simulated lights its switch is off and says why.
        let detail = if key == "openapi_enabled" { s.needs_mac(MacOnly::LocalApi) } else { None };
        block = block.child(row().w_full().min_h(48.0).gap(16.0).center_y().child(setting_text(k, key, detail).grow(1.0).shrink()).child(control));
    }
    block
}

fn setting_title(key: &str) -> String {
    match key {
        "auto_connect" => "Connect on launch".into(),
        "openapi_enabled" => "Local API for other apps".into(),
        "theme" => "Appearance".into(),
        other => {
            let spaced = other.replace('_', " ");
            let mut chars = spaced.chars();
            chars.next().map(|first| first.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
        }
    }
}

fn setting_text(k: &Kit, key: &str, instead: Option<&str>) -> El {
    let detail = instead.or(match key {
        "auto_connect" => Some("Connect to the lights when the engine starts."),
        "openapi_enabled" => Some("Serves the engine's compatibility API on this Mac only."),
        "theme" => Some("Takes effect when you save."),
        _ => None,
    });
    let mut block = col().gap(1.0).child(text(setting_title(key)).font(k.ty.text_small_medium).color(k.c.text_base));
    if let Some(detail) = detail {
        block = block.child(text(detail).font(k.ty.text_xsmall).color(k.c.text_muted).wrap());
    }
    block
}

fn advanced_card(s: &App, k: &Kit) -> El {
    let mut block = card(k).padding(16.0).gap(4.0).child(card_header(k, "Advanced", None, None).pb(6.0));
    block = block.child(advanced_row(
        k,
        "Mesh SDK",
        "Pairing, firmware, reset and other device operations from the vendor SDK.",
        Some(secondary(k, "Open", true, |s: &mut App| s.tab = Tab::Sdk)),
    ));
    if let Some(snapshot) = s.snapshot.as_ref() {
        let mut engine = Vec::new();
        if !snapshot.version.is_empty() {
            engine.push(format!("Version {}", snapshot.version));
        }
        if let Some(revision) = snapshot.revision {
            engine.push(format!("revision {revision}"));
        }
        engine.push(snapshot.connection.backend_label().to_owned());
        block = block.child(divider(k)).child(advanced_row(k, "Engine", &engine.join(" · "), None));
        if let Some(capabilities) = snapshot.capabilities.as_object().filter(|map| !map.is_empty()) {
            let mut keys: Vec<&String> = capabilities.keys().collect();
            keys.sort();
            let details = keys
                .into_iter()
                .map(|key| {
                    let value = match &capabilities[key] {
                        Value::Bool(true) => "yes".to_owned(),
                        Value::Bool(false) => "no".to_owned(),
                        other => widgets::short(&compact(other), 40),
                    };
                    format!("{}: {value}", key.replace('_', " "))
                })
                .collect::<Vec<_>>()
                .join(" · ");
            block = block.child(divider(k)).child(advanced_row(k, "Runtime", &details, None));
        }
    }
    block
        .child(divider(k))
        .child(advanced_row(
            k,
            "Privacy",
            "Mesh keys, light addresses and account tokens stay in the engine's private store on this Mac.",
            None,
        ))
}

fn advanced_row(k: &Kit, title: &str, detail: &str, action: Option<El>) -> El {
    let mut line = row()
        .w_full()
        .min_h(48.0)
        .py(6.0)
        .gap(16.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .shrink()
                .gap(1.0)
                .child(text(title.to_owned()).font(k.ty.text_small_medium).color(k.c.text_base))
                .child(text(detail.to_owned()).font(k.ty.text_xsmall).color(k.c.text_muted).wrap()),
        );
    if let Some(action) = action {
        line = line.child(action);
    } else {
        line = line.child(el());
    }
    line
}
