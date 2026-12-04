//! Saved groups, scenes, presets, quick actions and workspaces, edited in place.

use rune::{El, Phase, Tx, col, el, row, text};
use rune_kit::{Checkbox, Kit, SegmentedControl, Spinner};
use serde_json::{Map, Value};

use crate::app::{App, CollectionForm, CollectionKind, DraftMode, Tone};
use crate::model::{CollectionItem, compact};
use crate::ui::widgets::{
    self, Field, card, caption, control_row, danger, empty_state, ghost, icon_button, inline_note, primary, secondary,
    slider, text_area,
};

pub fn view(s: &App, k: &Kit, kind: CollectionKind) -> El {
    let items = s.collection(kind);
    let mut page = widgets::page(14.0);
    let mut toolbar = row()
        .key("toolbar")
        .w_full()
        .gap(10.0)
        .center_y()
        .flex_wrap()
        .child(caption(k, describe(kind)).grow(1.0).shrink().min_w(220.0));
    if !items.is_empty() {
        toolbar = toolbar.child(
            Field::new(&s.search)
                .placeholder(format!("Filter {}", kind.title().to_ascii_lowercase()))
                .icon(&crate::icons::SEARCH)
                .width(220.0)
                .on_edit(|s: &mut App| &mut s.search)
                .build(k),
        );
    }
    if s.form.is_none() {
        toolbar = toolbar.child(primary(k, format!("New {}", kind.singular()), true, move |s: &mut App| s.open_form(kind)));
    }
    page = page.child(toolbar);

    if kind == CollectionKind::QuickActions && !s.demo
        && let Some(error) = &s.shortcut_error
    {
        page = page.child(inline_note(k, Tone::Warning, format!("Shortcuts are not active: {error}")).key("shortcut-note"));
    }
    if s.form.as_ref().is_some_and(|form| form.kind == kind) {
        page = page.child(form_card(s, k).key("form"));
    }
    if items.is_empty() {
        if s.form.is_none() {
            page = page.child(empty_state(
                k,
                kind.icon(),
                &format!("No {} yet", kind.title().to_ascii_lowercase()),
                empty_detail(kind),
                Some(primary(k, format!("New {}", kind.singular()), true, move |s: &mut App| s.open_form(kind))),
            ));
        }
        return page;
    }
    let filter = s.search.text.trim().to_ascii_lowercase();
    let mut list = card(k).key("list").padding(6.0).gap(1.0);
    let mut shown = 0;
    for item in items.iter().filter(|item| filter.is_empty() || item.name.to_ascii_lowercase().contains(&filter)) {
        list = list.child(item_row(s, k, kind, item));
        shown += 1;
    }
    if shown == 0 {
        list = list.child(row().w_full().py(28.0).center().child(caption(k, "Nothing matches this filter")));
    }
    page.child(list)
}

fn describe(kind: CollectionKind) -> &'static str {
    match kind {
        CollectionKind::Scenes => "Lights recalled together as one look.",
        CollectionKind::Groups => "Named sets of lights to control as one.",
        CollectionKind::Presets => "Saved light settings you can apply to any target.",
        CollectionKind::QuickActions => "One-press looks, with an optional keyboard shortcut.",
        CollectionKind::Workspaces => "Saved production layouts. Opening one sends nothing to the lights.",
    }
}

fn empty_detail(kind: CollectionKind) -> &'static str {
    match kind {
        CollectionKind::Scenes => "Pick the lights that belong to a look and recall them together.",
        CollectionKind::Groups => "Group lights you usually adjust together, like a key and fill pair.",
        CollectionKind::Presets => "Save a brightness and colour you use often.",
        CollectionKind::QuickActions => "Save a look you want one press, or one shortcut, away.",
        CollectionKind::Workspaces => "Save how a set is laid out for the next shoot.",
    }
}

fn item_row(s: &App, k: &Kit, kind: CollectionKind, item: &CollectionItem) -> El {
    let confirming = s
        .confirm_delete
        .as_ref()
        .is_some_and(|(saved_kind, saved_id)| saved_kind == kind.key() && saved_id == &item.id);
    let mut actions = row().gap(6.0).center_y();
    if confirming {
        actions = actions
            .child(text(format!("Delete this {}?", kind.singular())).font(k.ty.text_xsmall_medium).color(k.c.danger.fg))
            .child(ghost(k, "Cancel", true, |s: &mut App| s.cancel_delete()))
            .child(danger(k, "Delete", !s.is_pending("collection.delete"), |s: &mut App| s.confirm_delete()));
    } else {
        if let Some(shortcut) = item.shortcut().filter(|shortcut| !shortcut.trim().is_empty()) {
            actions = actions.child(
                row()
                    .h(22.0)
                    .px(7.0)
                    .mr(4.0)
                    .center()
                    .radius(k.radius.sm)
                    .border(1.0, k.c.border_base)
                    .child(text(shortcut.to_owned()).font(k.ty.mono).color(k.c.text_muted)),
            );
        }
        if kind != CollectionKind::Workspaces {
            let (id, name) = (item.id.clone(), item.name.clone());
            actions = actions.child(secondary(
                k,
                if kind == CollectionKind::QuickActions { "Run" } else { "Apply" },
                !s.is_pending("collection.apply"),
                move |s: &mut App| s.apply_collection(kind.key(), &id, &name),
            ));
        }
        let edit = item.clone();
        let id = item.id.clone();
        actions = actions
            .child(ghost(k, "Edit", s.form.is_none(), move |s: &mut App| s.open_edit(kind, edit.clone())))
            .child(icon_button(k, &crate::icons::TRASH, "Delete", move |s: &mut App| s.ask_delete(kind.key(), &id)));
    }
    let mut line = row()
        .key(format!("item-{}", item.id))
        .w_full()
        .min_h(52.0)
        .px(12.0)
        .py(8.0)
        .gap(12.0)
        .center_y()
        .radius(k.radius.md)
        .child(
            col()
                .grow(1.0)
                .shrink()
                .gap(1.0)
                .child(text(item.name.clone()).font(k.ty.ui_medium).color(k.c.text_base).truncate())
                .child(text(summary(s, kind, item)).font(k.ty.text_xsmall).color(k.c.text_muted).truncate()),
        )
        .child(actions);
    if confirming {
        line = line.fill(k.c.danger.bg).border(1.0, k.c.danger.border);
    }
    line
}

fn summary(s: &App, kind: CollectionKind, item: &CollectionItem) -> String {
    match kind {
        CollectionKind::Groups | CollectionKind::Scenes => {
            let ids = item.fixture_ids();
            let names: Vec<String> = ids
                .iter()
                .filter_map(|id| s.fixtures().iter().find(|fixture| &fixture.id == id).map(|fixture| fixture.display_name().to_owned()))
                .collect();
            if names.is_empty() {
                return widgets::plural(ids.len(), "light", "lights");
            }
            let mut text = names.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
            if names.len() > 3 {
                text.push_str(&format!(" and {} more", names.len() - 3));
            }
            text
        }
        CollectionKind::Presets => item.control().map(control_summary).unwrap_or_else(|| "No light settings saved".into()),
        CollectionKind::QuickActions => {
            let controls = item.controls();
            let Some(first) = controls.first().and_then(Value::as_object) else {
                return "Nothing saved".into();
            };
            let target = first.get("target").and_then(Value::as_str).unwrap_or("all");
            let mut text = format!("{} · {}", control_summary(first), s.target_label(target));
            if controls.len() > 1 {
                text.push_str(&format!(" · {} more", controls.len() - 1));
            }
            text
        }
        CollectionKind::Workspaces => item.layout().map(layout_summary).unwrap_or_else(|| "Empty layout".into()),
    }
}

fn control_summary(control: &Map<String, Value>) -> String {
    let number = |key: &str| control.get(key).and_then(Value::as_f64);
    match control.get("mode").and_then(Value::as_str).unwrap_or("") {
        "power" => if control.get("on").and_then(Value::as_bool) == Some(true) { "Turn on".into() } else { "Turn off".into() },
        "brightness" => number("brightness").map(|v| format!("Brightness {v:.0}%")).unwrap_or_else(|| "Brightness".into()),
        "hsi" => {
            let mut parts = vec!["HSI".to_owned()];
            if let Some(v) = number("brightness") {
                parts.push(format!("{v:.0}%"));
            }
            if let Some(v) = number("hue") {
                parts.push(format!("{v:.0}°"));
            }
            if let Some(v) = number("saturation") {
                parts.push(format!("{v:.0}% saturation"));
            }
            parts.join(" · ")
        }
        "cct" => {
            let mut parts = vec!["CCT".to_owned()];
            if let Some(v) = number("brightness") {
                parts.push(format!("{v:.0}%"));
            }
            if let Some(v) = number("cct") {
                parts.push(format!("{v:.0} K"));
            }
            parts.join(" · ")
        }
        other if !other.is_empty() => other.to_owned(),
        _ => "Light settings".into(),
    }
}

fn layout_summary(layout: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(columns) = layout.get("columns").and_then(Value::as_u64) {
        parts.push(widgets::plural(columns as usize, "column", "columns"));
    }
    if let Some(fixtures) = layout.get("fixtures").and_then(Value::as_array) {
        parts.push(widgets::plural(fixtures.len(), "light", "lights"));
    }
    if let Some(notes) = layout.get("notes").and_then(Value::as_str).filter(|notes| !notes.is_empty()) {
        parts.push(notes.to_owned());
    }
    if parts.is_empty() { widgets::short(&compact(layout), 120) } else { parts.join(" · ") }
}

fn form_card(s: &App, k: &Kit) -> El {
    let Some(form) = s.form.as_ref() else { return el() };
    let editing = form.id.is_some();
    let saving = form.submitted && s.is_pending("collection.put");
    let mut body = card(k)
        .padding(18.0)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    text(format!("{} {}", if editing { "Edit" } else { "New" }, form.kind.singular()))
                        .font(k.ty.body_medium)
                        .color(k.c.text_base)
                        .grow(1.0),
                )
                .child(icon_button(k, &crate::icons::CLOSE, "Close", |s: &mut App| s.cancel_form())),
        )
        .child(control_row(
            k,
            "Name",
            Field::new(&form.name)
                .placeholder(format!("Name this {}", form.kind.singular()))
                .on_edit(|s: &mut App| &mut s.form.as_mut().expect("form").name)
                .on_submit(|s: &mut App, _tx: &mut Tx| s.submit_form())
                .build(k)
                .grow(1.0)
                .shrink(),
            None,
        ));
    body = match form.kind {
        CollectionKind::Groups | CollectionKind::Scenes => body.child(control_row(k, "Lights", light_picker(s, k, form), None)),
        CollectionKind::Presets => look_fields(k, form, body),
        CollectionKind::QuickActions => look_fields(k, form, body)
            .child(control_row(
                k,
                "Shortcut",
                row().grow(1.0).shrink().gap(10.0).center_y().child(
                    Field::new(&form.shortcut)
                        .placeholder("For example ⇧⌘L")
                        .width(200.0)
                        .on_edit(|s: &mut App| &mut s.form.as_mut().expect("form").shortcut)
                        .build(k),
                ),
                None,
            ))
            .child(control_row(
                k,
                "Target",
                row()
                    .grow(1.0)
                    .gap(8.0)
                    .center_y()
                    .child(text(s.target_label(&form.target)).font(k.ty.text_small_medium).color(k.c.text_base))
                    .child(text("the current Lighting target").font(k.ty.small).color(k.c.text_faint)),
                None,
            )),
        CollectionKind::Workspaces => body.child(control_row(
            k,
            "Layout",
            col().grow(1.0).shrink().child(text_area(k, &form.layout, "Layout as a JSON object", 5, |s: &mut App| {
                &mut s.form.as_mut().expect("form").layout
            })),
            None,
        )),
    };
    let mut footer = row().w_full().gap(8.0).center_y().pt(4.0).child(el().grow(1.0));
    if saving {
        footer = footer.child(
            row()
                .gap(6.0)
                .center_y()
                .mr(6.0)
                .child(Spinner::new().size(10.0).color(k.c.text_muted).build(k))
                .child(caption(k, "Saving")),
        );
    }
    footer = footer
        .child(ghost(k, "Cancel", true, |s: &mut App| s.cancel_form()))
        .child(primary(k, if editing { "Save changes".to_owned() } else { format!("Save {}", form.kind.singular()) }, !saving, |s: &mut App| {
            s.submit_form()
        }));
    body.child(footer)
}

fn light_picker(s: &App, k: &Kit, form: &CollectionForm) -> El {
    if s.fixtures().is_empty() {
        return caption(k, "No lights yet. Import or scan for lights first.").grow(1.0).shrink();
    }
    let mut grid = row().grow(1.0).shrink().gaps(6.0, 18.0).flex_wrap().py(6.0);
    for fixture in s.fixtures() {
        let selected = form.fixture_ids.contains(&fixture.id);
        let id = fixture.id.clone();
        grid = grid.child(
            el().w(230.0).shrink().child(
                Checkbox::new(selected)
                    .label(widgets::short(fixture.display_name(), 34))
                    .on_toggle(move |s: &mut App| {
                        if let Some(form) = s.form.as_mut()
                            && !form.fixture_ids.remove(&id)
                        {
                            form.fixture_ids.insert(id.clone());
                        }
                    })
                    .build(k),
            ),
        );
    }
    grid
}

fn look_fields(k: &Kit, form: &CollectionForm, mut body: El) -> El {
    let modes = SegmentedControl::new(&["CCT", "HSI"], Some(if form.mode == DraftMode::Hsi { 1 } else { 0 }))
        .width(Some(150.0))
        .on_pick(|s: &mut App, index: usize, tx: &mut Tx| {
            if let Some(form) = s.form.as_mut() {
                form.mode = if index == 1 { DraftMode::Hsi } else { DraftMode::Cct };
            }
            tx.instant();
        })
        .build(k);
    body = body
        .child(control_row(k, "Mode", row().grow(1.0).child(modes), None))
        .child(form_slider(k, "Brightness", form.brightness, 0.0, 100.0, format!("{:.0}%", form.brightness), |form, v| form.brightness = v));
    match form.mode {
        DraftMode::Cct => body
            .child(form_slider(k, "Temperature", form.cct, 2000.0, 10000.0, format!("{:.0} K", form.cct), |form, v| form.cct = v.round()))
            .child(form_slider(k, "Green–magenta", form.gm, -10.0, 10.0, format!("{:+.0}", form.gm), |form, v| form.gm = v.round())),
        DraftMode::Hsi => body
            .child(form_slider(k, "Hue", form.hue, 0.0, 360.0, format!("{:.0}°", form.hue), |form, v| form.hue = v))
            .child(form_slider(k, "Saturation", form.saturation, 0.0, 100.0, format!("{:.0}%", form.saturation), |form, v| form.saturation = v)),
    }
}

fn form_slider(
    k: &Kit,
    label: &str,
    value: f32,
    min: f32,
    max: f32,
    shown: String,
    change: impl Fn(&mut CollectionForm, f32) + 'static,
) -> El {
    let control = slider(k, &format!("form-{label}"), value, min, max, None, false, move |s: &mut App, value, _phase: Phase| {
        if let Some(form) = s.form.as_mut() {
            change(form, value);
        }
    });
    control_row(k, label, control, Some(shown))
}
