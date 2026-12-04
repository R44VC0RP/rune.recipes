//! Mesh SDK: the engine's typed catalog, a form for the chosen method and its reply. Lives
//! under Settings; nothing here runs until Call is pressed.

use rune::{El, ScrollSpec, col, el, icon, row, text};
use rune_kit::Kit;

use crate::app::{App, Tone};
use crate::model::{SdkArg, SdkKind, SdkMethod};
use crate::sim::MacOnly;
use crate::ui::widgets::{
    self, Field, MenuOption, card, card_box, caption, divider, dropdown, empty_state, faint, inline_note, primary,
    text_area,
};

pub fn view(s: &App, k: &Kit, layer: &mut Vec<El>) -> El {
    let mut page = widgets::page(14.0).child(inline_note(
        k,
        Tone::Warning,
        "SDK calls go straight to the lights and can pair, reset or update firmware. Nothing runs until you press Call.",
    ));
    let Some(catalog) = s.sdk_panel.catalog.as_ref() else {
        let unavailable = s.needs_mac(MacOnly::Sdk);
        let detail = unavailable
            .map(str::to_owned)
            .or_else(|| s.sdk_panel.error.clone())
            .unwrap_or_else(|| "Load the engine's catalog to browse its methods and their parameters.".into());
        return page.child(empty_state(
            k,
            &crate::icons::SDK,
            "Catalog not loaded",
            &detail,
            Some(primary(k, "Load catalog", !s.is_pending("sdk.catalog") && unavailable.is_none(), |s: &mut App| s.load_catalog())),
        ));
    };
    if let Some(error) = &s.sdk_panel.error {
        page = page.child(inline_note(k, Tone::Error, error.clone()).key("sdk-error"));
    }

    let filter = s.sdk_panel.search.text.trim().to_ascii_lowercase();
    let visible: Vec<&SdkMethod> = catalog
        .iter()
        .filter(|method| {
            filter.is_empty() || method.name.to_ascii_lowercase().contains(&filter) || method.summary.to_ascii_lowercase().contains(&filter)
        })
        .collect();
    let mut rows = col().w_full().gap(1.0);
    if visible.is_empty() {
        rows = rows.child(row().w_full().py(20.0).center().child(caption(k, "No method matches this filter")));
    }
    for method in visible.iter().take(200) {
        rows = rows.child(method_row(s, k, method));
    }
    let list = card_box(k)
        .w(300.0)
        .grow(1.0)
        .padding(8.0)
        .gap(8.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    col().grow(1.0).shrink().child(
                        Field::new(&s.sdk_panel.search)
                            .placeholder(format!("Filter {} methods", catalog.len()))
                            .icon(&crate::icons::SEARCH)
                            .on_edit(|s: &mut App| &mut s.sdk_panel.search)
                            .build(k),
                    ),
                )
                .child(widgets::icon_button(k, &crate::icons::REFRESH, "Reload catalog", |s: &mut App| s.load_catalog())),
        )
        .child(
            el().w_full()
                .h(520.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .clip_fade(0.0, 8.0, 0.0, 12.0)
                .child(rows),
        );
    let detail = match catalog.iter().find(|method| s.sdk_panel.selected.as_deref() == Some(method.name.as_str())) {
        Some(method) => method_detail(s, k, method, layer),
        None => card(k).padding(16.0).child(caption(k, "Choose a method to see its parameters.")),
    };
    page.child(
        row()
            .key("sdk-body")
            .w_full()
            .gap(16.0)
            .items_start()
            .flex_wrap()
            .child(list)
            .child(col().grow(20.0).shrink().min_w(380.0).child(detail)),
    )
}

fn method_row(s: &App, k: &Kit, method: &SdkMethod) -> El {
    let selected = s.sdk_panel.selected.as_deref() == Some(method.name.as_str());
    let name = method.name.clone();
    let mut line = row()
        .key(format!("sdk-{}", method.name))
        .role("button")
        .label(method.name.clone())
        .w_full()
        .h(30.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(k.radius.sm)
        .fill(if selected { k.c.layer_03 } else { rune::Color::TRANSPARENT })
        .hover(k.c.hover)
        .press(k.c.pressed)
        .on_press(move |s: &mut App| s.select_sdk_method(&name))
        .child(
            text(method.name.clone())
                .font(k.ty.mono)
                .color(if selected { k.c.text_base } else { k.c.text_muted })
                .grow(1.0)
                .shrink()
                .truncate(),
        );
    if method.unsafe_note.is_some() {
        line = line.child(icon(&crate::icons::WARNING, 12.0).color(k.c.warning.fg));
    }
    line
}

fn method_detail(s: &App, k: &Kit, method: &SdkMethod, layer: &mut Vec<El>) -> El {
    let calling = s.is_pending("sdk.call");
    let mut block = card(k).padding(16.0).gap(12.0).child(
        col()
            .w_full()
            .gap(4.0)
            .child(text(method.name.clone()).font(k.ty.mono).color(k.c.text_base))
            .child(if method.summary.is_empty() {
                faint(k, "No description in the catalog.")
            } else {
                caption(k, method.summary.clone())
            }),
    );
    if let Some(note) = &method.unsafe_note {
        block = block.child(inline_note(k, Tone::Warning, note.clone()));
    }
    block = block.child(divider(k));
    if method.args.is_empty() {
        block = block.child(caption(k, "The catalog lists no typed parameters. Pass them as a JSON object.")).child(text_area(
            k,
            &s.sdk_panel.raw,
            "{}",
            5,
            |s: &mut App| &mut s.sdk_panel.raw,
        ));
    } else {
        for arg in &method.args {
            block = block.child(arg_field(s, k, method, arg, layer));
        }
    }
    block = block.child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .pt(4.0)
            .child(el().grow(1.0))
            .child(primary(k, if calling { "Calling" } else { "Call" }, !calling, |s: &mut App| s.call_sdk())),
    );
    if let Some(result) = &s.sdk_panel.result {
        let ok = s.sdk_panel.result_ok == Some(true);
        block = block
            .child(divider(k))
            .child(widgets::status(k, if ok { "Reply" } else { "Failed" }, if ok { Tone::Good } else { Tone::Error }))
            .child(text(result.clone()).font(k.ty.mono).color(k.c.text_muted).wrap());
    }
    block
}

fn arg_field(s: &App, k: &Kit, method: &SdkMethod, arg: &SdkArg, layer: &mut Vec<El>) -> El {
    let key = format!("{}.{}", method.name, arg.name);
    let mut label = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(text(arg.name.clone()).font(k.ty.mono).color(k.c.text_base))
        .child(faint(k, arg.kind.label()));
    if !arg.required {
        label = label.child(faint(k, "optional"));
    }
    let mut block = col().w_full().gap(5.0).child(label);
    if !arg.description.is_empty() {
        block = block.child(caption(k, arg.description.clone()));
    }
    let control = match arg.kind {
        SdkKind::Bool => {
            let value = s.sdk_panel.bools.get(&key).copied().unwrap_or(false);
            let toggle = key.clone();
            row().child(widgets::switch(k, value, &arg.name, true, move |s: &mut App| {
                let next = !s.sdk_panel.bools.get(&toggle).copied().unwrap_or(false);
                s.sdk_panel.bools.insert(toggle.clone(), next);
            }))
        }
        SdkKind::Enum => {
            let current = s.sdk_panel.choices.get(&key).cloned().unwrap_or_default();
            let menu = format!("sdk:{key}");
            let options = arg.choices.iter().map(|choice| MenuOption { label: choice.clone(), detail: None, dot: None }).collect();
            let selected = arg.choices.iter().position(|choice| choice == &current);
            let menu_for_choose = menu.clone();
            dropdown(
                k,
                s,
                &menu,
                if current.is_empty() { "Choose" } else { &current },
                options,
                selected,
                280.0,
                true,
                layer,
                move |s: &mut App, index| s.menu_choose(&menu_for_choose, index),
            )
        }
        SdkKind::Object | SdkKind::Array => {
            let edit = s.sdk_panel.edits.get(&key).cloned().unwrap_or_else(|| rune::TextEdit::new(if arg.kind == SdkKind::Array { "[]" } else { "{}" }));
            let edit_key = key.clone();
            text_area(k, &edit, if arg.kind == SdkKind::Array { "JSON array" } else { "JSON object" }, 3, move |s: &mut App| {
                s.sdk_panel.edits.entry(edit_key.clone()).or_insert_with(|| rune::TextEdit::new(""))
            })
        }
        _ => {
            let edit = s.sdk_panel.edits.get(&key).cloned().unwrap_or_else(|| rune::TextEdit::new(""));
            let edit_key = key.clone();
            Field::new(&edit)
                .placeholder(arg.kind.label())
                .mono()
                .on_edit(move |s: &mut App| s.sdk_panel.edits.entry(edit_key.clone()).or_insert_with(|| rune::TextEdit::new("")))
                .build(k)
        }
    };
    block.child(control)
}
