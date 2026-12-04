//! Small compositions over rune-kit's design system. They stay flat: one card surface, hairlines,
//! type and the working accent. No gradients, sheen, glow or side rules; kit controls that paint
//! a sheen (text fields, select, switch) have flat stand-ins here.

use rune::{Align, Color, Drag, El, Icon, Phase, ScrollSpec, Side, TextEdit, Tx, col, el, icon, row, text, text_input};
// rune-kit's legacy button sizes: the heights, padding and radii Glam was drawn with (ControlSize
// pads wider and rounds more).
#[allow(deprecated)]
use rune_kit::{Button, ButtonSize, ButtonVariant, Kit};

use crate::app::{App, Notice, Tone};

pub const SIDEBAR: f32 = 204.0;
pub const PAGE_PAD: f32 = 20.0;
pub const LABEL_W: f32 = 116.0;
pub const VALUE_W: f32 = 64.0;

/// The one card surface: card fill and a hairline. Callers choose padding and gap.
pub fn card(k: &Kit) -> El {
    card_box(k).w_full()
}

/// A card without a width, for cards that share a wrapping row and size by flex.
pub fn card_box(k: &Kit) -> El {
    col().radius(k.radius.lg).fill(k.c.bg_base).border(1.0, k.c.border_muted)
}

/// The page column every view starts from.
pub fn page(gap: f32) -> El {
    col().w_full().padding(PAGE_PAD).gap(gap)
}

/// A card heading: title, an optional one-line detail, and actions on the right.
pub fn card_header(k: &Kit, title: &str, detail: Option<&str>, actions: Option<El>) -> El {
    let mut left = col().grow(1.0).shrink().gap(2.0).child(text(title.to_owned()).font(k.ty.ui_medium).color(k.c.text_base));
    if let Some(detail) = detail {
        left = left.child(text(detail.to_owned()).font(k.ty.text_xsmall).color(k.c.text_muted).wrap());
    }
    let mut header = row().w_full().gap(12.0).center_y().child(left);
    if let Some(actions) = actions {
        header = header.child(actions);
    }
    header
}

pub fn divider(k: &Kit) -> El {
    el().w_full().h(1.0).fill(k.c.border_muted)
}

pub fn caption(k: &Kit, value: impl Into<String>) -> El {
    text(value.into()).font(k.ty.text_xsmall).color(k.c.text_muted).wrap()
}

pub fn faint(k: &Kit, value: impl Into<String>) -> El {
    text(value.into()).font(k.ty.small).color(k.c.text_faint).wrap()
}

/// The accent action. Flat fill; rune-kit's Submit variant paints a sheen this product leaves out.
pub fn primary(k: &Kit, label: impl Into<String>, enabled: bool, on_press: impl Fn(&mut App) + 'static) -> El {
    let label = label.into();
    let ink = crate::theme::primary_ink(k);
    let mut button = row()
        .role("button")
        .label(label.clone())
        .h(28.0)
        .px(12.0)
        .center()
        .radius(k.radius.md)
        .fill(k.c.bg_accent)
        .child(text(label).font(k.ty.ui_medium).color(ink));
    if enabled {
        button = button
            .hover(k.on(Color::WHITE.alpha(0.1), k.c.bg_accent))
            .press(k.on(Color::BLACK.alpha(0.1), k.c.bg_accent))
            .on_press(on_press);
    } else {
        button = button.opacity(0.4);
    }
    button
}

/// The accent action that also needs the transaction, for example to bring what it opens into
/// view.
pub fn primary_tx(k: &Kit, label: impl Into<String>, enabled: bool, on_press: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    let label = label.into();
    let ink = crate::theme::primary_ink(k);
    let button = row()
        .role("button")
        .label(label.clone())
        .h(28.0)
        .px(12.0)
        .center()
        .radius(k.radius.md)
        .fill(k.c.bg_accent)
        .child(text(label).font(k.ty.ui_medium).color(ink));
    if enabled {
        button
            .hover(k.on(Color::WHITE.alpha(0.1), k.c.bg_accent))
            .press(k.on(Color::BLACK.alpha(0.1), k.c.bg_accent))
            .on_press_tx(on_press)
    } else {
        button.opacity(0.4)
    }
}

/// The everyday filled button: card fill, hairline, base ink.
#[allow(deprecated)]
pub fn secondary(k: &Kit, label: impl Into<String>, enabled: bool, on_press: impl Fn(&mut App) + 'static) -> El {
    Button::new(label)
        .variant(ButtonVariant::Neutral)
        .size(ButtonSize::Normal)
        .disabled(!enabled)
        .on_press(on_press)
        .build(k)
}

/// A text button for low-weight actions and navigation links.
#[allow(deprecated)]
pub fn ghost(k: &Kit, label: impl Into<String>, enabled: bool, on_press: impl Fn(&mut App) + 'static) -> El {
    Button::new(label)
        .variant(ButtonVariant::Ghost)
        .size(ButtonSize::Normal)
        .disabled(!enabled)
        .on_press(on_press)
        .build(k)
}

#[allow(deprecated)]
pub fn danger(k: &Kit, label: impl Into<String>, enabled: bool, on_press: impl Fn(&mut App) + 'static) -> El {
    Button::new(label)
        .variant(ButtonVariant::Danger)
        .size(ButtonSize::Normal)
        .disabled(!enabled)
        .on_press(on_press)
        .build(k)
}

#[allow(deprecated)]
pub fn icon_button(k: &Kit, glyph: &'static Icon, label: &'static str, on_press: impl Fn(&mut App) + 'static) -> El {
    rune_kit::IconButton::new(glyph)
        .variant(rune_kit::IconButtonVariant::GhostMuted)
        .size(ButtonSize::Normal)
        .label(label)
        .on_press(on_press)
        .build(k)
}

/// A small toggle chip for picking one of a few values (effects).
pub fn chip(k: &Kit, label: impl Into<String>, selected: bool, enabled: bool, on_press: impl Fn(&mut App) + 'static) -> El {
    let label = label.into();
    let mut chip = row()
        .role("radio")
        .label(label.clone())
        .h(26.0)
        .px(10.0)
        .center()
        .radius(13.0)
        .fill(if selected { k.c.layer_03 } else { Color::TRANSPARENT })
        .border(1.0, if selected { k.c.border_strong } else { k.c.border_muted })
        .child(text(label).font(k.ty.text_xsmall_medium).color(if selected { k.c.text_base } else { k.c.text_muted }));
    if enabled {
        chip = chip.hover(k.c.hover).press(k.c.pressed).on_press(on_press);
    } else {
        chip = chip.opacity(0.45);
    }
    chip
}

pub fn tone_color(k: &Kit, tone: Tone) -> Color {
    match tone {
        Tone::Info => k.c.text_faint,
        Tone::Good => k.c.success.fg,
        Tone::Warning => k.c.warning.fg,
        Tone::Error => k.c.danger.fg,
    }
}

pub fn dot(color: Color) -> El {
    el().size(6.0, 6.0).shrink().radius(3.0).fill(color)
}

/// A status dot followed by a short label, in the tone's ink.
pub fn status(k: &Kit, label: impl Into<String>, tone: Tone) -> El {
    let label = label.into();
    let ink = match tone {
        Tone::Info => k.c.text_muted,
        _ => tone_color(k, tone),
    };
    row()
        .role("status")
        .label(label.clone())
        .gap(6.0)
        .center_y()
        .child(dot(tone_color(k, tone)))
        .child(text(label).font(k.ty.text_xsmall_medium).color(ink))
}

/// A row of label, value: used for read-only facts.
pub fn fact(k: &Kit, label: &str, value: &str) -> El {
    row()
        .w_full()
        .min_h(24.0)
        .gap(12.0)
        .center_y()
        .child(text(label.to_owned()).font(k.ty.text_xsmall).color(k.c.text_muted).w(104.0).shrink())
        .child(text(value.to_owned()).font(k.ty.text_xsmall_medium).color(k.c.text_base).grow(1.0).shrink().wrap())
}

/// A centred empty state inside a card.
pub fn empty_state(k: &Kit, glyph: &'static Icon, title: &str, detail: &str, actions: Option<El>) -> El {
    let mut block = card(k)
        .py(44.0)
        .px(24.0)
        .gap(8.0)
        .center()
        .child(icon(glyph, 20.0).color(k.c.icon_muted))
        .child(text(title.to_owned()).font(k.ty.body_medium).color(k.c.text_base).align(Align::Center))
        .child(text(detail.to_owned()).font(k.ty.text_small).color(k.c.text_muted).align(Align::Center).wrap().max_w(420.0));
    if let Some(actions) = actions {
        block = block.child(el().h(6.0)).child(actions);
    }
    block
}

/// An inline message strip for a section (warnings and errors that belong to it).
pub fn inline_note(k: &Kit, tone: Tone, message: impl Into<String>) -> El {
    let (fill, ink, glyph) = match tone {
        Tone::Info => (k.c.layer_02, k.c.text_muted, &crate::icons::INFO),
        Tone::Good => (k.c.success.bg, k.c.success.fg, &crate::icons::CHECK),
        Tone::Warning => (k.c.warning.bg, k.c.warning.fg, &crate::icons::WARNING),
        Tone::Error => (k.c.danger.bg, k.c.danger.fg, &crate::icons::WARNING),
    };
    row()
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(8.0)
        .items_start()
        .radius(k.radius.md)
        .fill(fill)
        .child(el().h(18.0).center().child(icon(glyph, 14.0).color(ink)))
        .child(text(message.into()).font(k.ty.text_xsmall).color(ink).wrap().grow(1.0).shrink())
}

type Bind = Box<dyn FnOnce(El) -> El>;

/// A flat single-line field. Focus shows as an accent hairline.
pub struct Field {
    edit: TextEdit,
    placeholder: String,
    width: Option<f32>,
    glyph: Option<&'static Icon>,
    mono: bool,
    on_edit: Option<Bind>,
    on_submit: Option<Bind>,
}

impl Field {
    pub fn new(edit: &TextEdit) -> Field {
        Field { edit: edit.clone(), placeholder: String::new(), width: None, glyph: None, mono: false, on_edit: None, on_submit: None }
    }
    pub fn placeholder(mut self, value: impl Into<String>) -> Self {
        self.placeholder = value.into();
        self
    }
    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }
    pub fn icon(mut self, glyph: &'static Icon) -> Self {
        self.glyph = Some(glyph);
        self
    }
    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }
    pub fn on_edit(mut self, f: impl for<'a> Fn(&'a mut App) -> &'a mut TextEdit + 'static) -> Self {
        self.on_edit = Some(Box::new(move |e: El| e.on_edit(f)));
        self
    }
    pub fn on_submit(mut self, f: impl Fn(&mut App, &mut Tx) + 'static) -> Self {
        self.on_submit = Some(Box::new(move |e: El| e.on_submit(f)));
        self
    }
    pub fn build(self, k: &Kit) -> El {
        let style = if self.mono { k.ty.mono } else { k.ty.ui_compact };
        let mut input = text_input(&self.edit, style)
            .key("input")
            .grow(1.0)
            .shrink()
            .color(k.c.text_base)
            .placeholder(self.placeholder.clone(), k.c.text_faint)
            .caret(k.c.text_base, k.alpha(k.c.text_accent, 0.3));
        if let Some(f) = self.on_edit {
            input = f(input);
        }
        if let Some(f) = self.on_submit {
            input = f(input);
        }
        let mut root = row()
            .role("textbox")
            .label(self.placeholder)
            .h(30.0)
            .px(9.0)
            .gap(7.0)
            .center_y()
            .radius(k.radius.md)
            .fill(k.c.bg_base)
            .border(1.0, if self.edit.focused { k.c.border_focus } else { k.c.border_base });
        if let Some(glyph) = self.glyph {
            root = root.child(icon(glyph, 14.0).color(k.c.icon_muted));
        }
        root = root.child(input);
        match self.width {
            Some(width) => root.w(width).shrink(),
            None => root.w_full(),
        }
    }
}

/// A flat multi-line field for JSON objects and notes.
pub fn text_area(
    k: &Kit,
    edit: &TextEdit,
    placeholder: &str,
    rows: usize,
    on_edit: impl for<'a> Fn(&'a mut App) -> &'a mut TextEdit + 'static,
) -> El {
    let style = k.ty.mono;
    let min = rows.max(1) as f32 * style.line_px() + 16.0;
    col()
        .role("textbox")
        .label(placeholder.to_owned())
        .w_full()
        .min_h(min)
        .padding(8.0)
        .radius(k.radius.md)
        .fill(k.c.bg_base)
        .border(1.0, if edit.focused { k.c.border_focus } else { k.c.border_base })
        .child(
            text_input(edit, style)
                .key("input")
                .w_full()
                .color(k.c.text_base)
                .placeholder(placeholder.to_owned(), k.c.text_faint)
                .caret(k.c.text_base, k.alpha(k.c.text_accent, 0.3))
                .on_edit(on_edit),
        )
}

/// A flat switch: accent track when on, neutral track when off, white thumb. A disabled one is
/// dimmed as a disabled slider is, and takes no press.
pub fn switch(k: &Kit, on: bool, label: &str, enabled: bool, on_toggle: impl Fn(&mut App) + 'static) -> El {
    let thumb = el()
        .key("thumb")
        .size(14.0, 14.0)
        .absolute(if on { 14.0 } else { 2.0 }, 2.0)
        .radius(7.0)
        .fill(Color::WHITE)
        .motion(k.motion.control);
    let track = row()
        .role("switch")
        .label(label.to_owned())
        .size(30.0, 18.0)
        .radius(9.0)
        .fill(if on { k.c.bg_accent } else { k.c.layer_03 })
        .child(thumb);
    if enabled { track.on_press(on_toggle) } else { track.opacity(0.4).disabled(true) }
}

/// A fluid slider: fills the space it is given, applies the hand 1:1 and reports the phase so
/// pages can stream on move and settle on release. `width` fixes it; `None` grows in a row.
pub fn slider(
    k: &Kit,
    key: &str,
    value: f32,
    min: f32,
    max: f32,
    width: Option<f32>,
    disabled: bool,
    on_change: impl Fn(&mut App, f32, Phase) + 'static,
) -> El {
    let (h, knob, bar) = (28.0, 16.0, 4.0);
    let span = (max - min).max(0.0001);
    let fraction = ((value - min) / span).clamp(0.0, 1.0);
    let to_value = move |x: f32, w: f32| {
        let travel = (w - knob).max(1.0);
        (min + ((x - knob / 2.0) / travel).clamp(0.0, 1.0) * span).clamp(min, max)
    };
    // All in flow: the rail sits knob/2 inside each end, the fill is a percentage of it and the
    // knob follows the fill with negative margins so it neither takes room nor shifts the rail.
    // (Absolute children pinned to both edges size against the window in this Rune revision.)
    let mut root = row()
        .key(key.to_owned())
        .role("slider")
        .label(key.to_owned())
        .h(h)
        .px(knob / 2.0)
        .center_y()
        .opacity(if disabled { 0.4 } else { 1.0 })
        .child(
            row()
                .key("rail")
                .grow(1.0)
                .shrink()
                .h(bar)
                .center_y()
                .radius(bar / 2.0)
                .fill(k.c.layer_03)
                .child(el().key("fill").w_frac(fraction).h(bar).radius(bar / 2.0).fill(k.c.bg_accent))
                .child(
                    el().key("knob")
                        .size(knob, knob)
                        .ml(-knob / 2.0)
                        .mr(-knob / 2.0)
                        .radius(knob / 2.0)
                        .fill(k.c.knob)
                        .border(1.0, if k.dark { k.c.border_base } else { k.alpha(k.c.text_base, 0.28) }),
                ),
        );
    root = match width {
        Some(width) => root.w(width),
        None => root.grow(1.0).shrink().min_w(96.0),
    };
    if !disabled {
        root = root.on_drag(move |s: &mut App, d: &mut Drag, tx: &mut Tx| {
            let travel = (d.w - knob).max(1.0);
            match d.phase {
                Phase::Down => {
                    let current = knob / 2.0 + fraction * travel;
                    d.data = if (d.x - current).abs() <= knob / 2.0 + 3.0 { d.x - current } else { 0.0 };
                    on_change(s, to_value(d.x - d.data, d.w), Phase::Down);
                }
                Phase::Move => on_change(s, to_value(d.x - d.data, d.w), Phase::Move),
                Phase::Up => on_change(s, to_value(d.x - d.data, d.w), Phase::Up),
            }
            tx.instant();
        });
    }
    root
}

/// One control line: a fixed label column, the control, then a fixed value column.
pub fn control_row(k: &Kit, label: &str, control: El, value: Option<String>) -> El {
    let mut line = row()
        .key(format!("row-{label}"))
        .w_full()
        .min_h(36.0)
        .gap(14.0)
        .center_y()
        .child(text(label.to_owned()).font(k.ty.text_small).color(k.c.text_muted).w(LABEL_W).shrink());
    line = line.child(control);
    if let Some(value) = value {
        line = line.child(value_text(k, value));
    }
    line
}

pub fn value_text(k: &Kit, value: impl Into<String>) -> El {
    text(value.into()).font(k.ty.mono).color(k.c.text_base).w(VALUE_W).align(Align::End)
}

/// A value that is not a number the person set: "Mixed", "Unknown".
pub fn value_note(k: &Kit, value: impl Into<String>) -> El {
    text(value.into()).font(k.ty.text_xsmall).color(k.c.text_faint).w(VALUE_W).align(Align::End)
}

/// One option in a dropdown menu.
pub struct MenuOption {
    pub label: String,
    pub detail: Option<String>,
    pub dot: Option<Color>,
}

/// A flat dropdown whose menu lives in the overlay layer. The trigger toggles it; arrows,
/// Home/End and Enter move through it via `App::menu_key`, so the highlight is app state.
pub fn dropdown(
    k: &Kit,
    s: &App,
    menu: &str,
    current: &str,
    options: Vec<MenuOption>,
    selected: Option<usize>,
    width: f32,
    enabled: bool,
    layer: &mut Vec<El>,
    on_choose: impl Fn(&mut App, usize) + Clone + 'static,
) -> El {
    let open = enabled && s.open.as_deref() == Some(menu);
    let trigger_key = format!("{menu}-trigger");
    if open {
        let menu_owned = menu.to_owned();
        layer.push(rune_kit::scrim(format!("{menu}-scrim"), move |s: &mut App| {
            if s.open.as_deref() == Some(menu_owned.as_str()) {
                s.open = None;
            }
        }));
        let mut rows = col().w_full().gap(1.0);
        for (index, option) in options.iter().enumerate() {
            let highlighted = s.menu_cursor == index;
            let chosen = selected == Some(index);
            let choose = on_choose.clone();
            let mut line = row()
                .key(format!("{menu}-option-{index}"))
                .role("option")
                .label(option.label.clone())
                .w_full()
                .min_h(if option.detail.is_some() { 40.0 } else { 30.0 })
                .px(9.0)
                .py(5.0)
                .gap(9.0)
                .center_y()
                .radius(k.radius.sm)
                .fill(if highlighted { k.c.hover } else { Color::TRANSPARENT })
                .hover(k.c.hover)
                .press(k.c.pressed)
                .on_press(move |s: &mut App| {
                    s.open = None;
                    choose(s, index);
                });
            if let Some(color) = option.dot {
                line = line.child(dot(color));
            }
            let mut words = col()
                .grow(1.0)
                .shrink()
                .gap(1.0)
                .child(text(option.label.clone()).font(k.ty.ui).color(k.c.text_base).truncate());
            if let Some(detail) = &option.detail {
                words = words.child(text(detail.clone()).font(k.ty.small).color(k.c.text_faint).truncate());
            }
            line = line
                .child(words)
                .child(icon(k.glyph.check_small, 14.0).color(k.c.icon_accent).opacity(if chosen { 1.0 } else { 0.0 }));
            rows = rows.child(line);
        }
        let mut list = col()
            .key(format!("{menu}-menu"))
            .role("listbox")
            .w(width.max(240.0))
            .padding(4.0)
            .radius(k.radius.md)
            .fill(k.c.bg_base)
            .border(1.0, k.c.border_base)
            .child(
                col()
                    .w_full()
                    .max_h(360.0)
                    .scroll(ScrollSpec { stick_bottom: false })
                    .clip_fade(0.0, 6.0, 0.0, 6.0)
                    .child(rows),
            );
        for shadow in &k.elevation.floating {
            list = list.box_shadow(*shadow);
        }
        layer.push(list.anchored(trigger_key.clone(), Side::Bottom, Align::Start, 4.0));
    }
    let menu_owned = menu.to_owned();
    let mut trigger = row()
        .key(trigger_key)
        .role("combobox")
        .label(current.to_owned())
        .w(width)
        .shrink()
        .h(30.0)
        .pl(10.0)
        .pr(7.0)
        .gap(6.0)
        .center_y()
        .radius(k.radius.md)
        .fill(k.c.bg_base)
        .border(1.0, if open { k.c.border_focus } else { k.c.border_base })
        .child(text(current.to_owned()).font(k.ty.ui).color(k.c.text_base).grow(1.0).shrink().truncate())
        .child(icon(if open { k.glyph.chevron_up } else { k.glyph.chevron_down }, 14.0).color(k.c.icon_muted));
    if enabled {
        let cursor = selected.unwrap_or(0);
        trigger = trigger.hover(k.c.hover).press(k.c.pressed).on_press(move |s: &mut App| {
            if s.open.as_deref() == Some(menu_owned.as_str()) {
                s.open = None;
            } else {
                s.open = Some(menu_owned.clone());
                s.menu_cursor = cursor;
            }
        });
    } else {
        trigger = trigger.opacity(0.45);
    }
    trigger
}

/// The floating notice. Errors stay until dismissed; everything else drains a 2 pt bar and
/// leaves on its own.
pub fn toast(k: &Kit, notice: &Notice, remaining: Option<f32>) -> El {
    let (fill, border, ink, glyph) = match notice.tone {
        Tone::Info => (k.c.bg_base, k.c.border_base, k.c.icon_muted, &crate::icons::INFO),
        Tone::Good => (k.c.bg_base, k.c.border_base, k.c.success.fg, &crate::icons::CHECK),
        Tone::Warning => (k.c.bg_base, k.c.border_base, k.c.warning.fg, &crate::icons::WARNING),
        Tone::Error => (k.on(k.c.danger.bg, k.c.bg_base), k.c.danger.border, k.c.danger.fg, &crate::icons::WARNING),
    };
    let title_ink = if notice.tone == Tone::Error { k.c.danger.fg } else { k.c.text_base };
    let mut words = col()
        .grow(1.0)
        .shrink()
        .gap(2.0)
        .clip_fade(0.0, 0.0, 12.0, 0.0)
        .child(text(notice.title.clone()).font(k.ty.ui_medium).color(title_ink).wrap());
    if !notice.detail.is_empty() {
        words = words.child(text(notice.detail.clone()).font(k.ty.text_xsmall).color(k.c.text_muted).wrap());
    }
    let mut body = col()
        .key(format!("notice-{}", notice.id))
        .role("status")
        .label(notice.title.clone())
        .w(340.0)
        .radius(k.radius.lg)
        .fill(fill)
        .border(1.0, border)
        .child(
            row()
                .w_full()
                .pl(12.0)
                .pr(6.0)
                .py(8.0)
                .gap(10.0)
                .items_start()
                .child(el().h(28.0).center().child(icon(glyph, 15.0).color(ink)))
                .child(words.py(5.0))
                .child(icon_button(k, &crate::icons::CLOSE, "Dismiss", |s: &mut App| s.dismiss_notice())),
        );
    if let Some(remaining) = remaining {
        body = body.child(
            row()
                .w_full()
                .px(12.0)
                .pb(8.0)
                .child(el().w_frac(remaining.clamp(0.0, 1.0)).h(2.0).radius(1.0).fill(k.c.border_strong)),
        );
    }
    for shadow in &k.elevation.floating {
        body = body.box_shadow(*shadow);
    }
    body.transition(rune::Transition::move_edge(rune::Edge::Bottom)).motion(rune::Spring::new(0.28, 0.0))
}

pub fn temperature_color(kelvin: f32) -> Color {
    // A compact black-body approximation for the swatch only, not a rendering target.
    let temp = kelvin.clamp(1000.0, 12000.0) / 100.0;
    let (r, g, b) = if temp <= 66.0 {
        let r = 255.0;
        let g = 99.4708025861 * temp.ln() - 161.1195681661;
        let b = if temp <= 19.0 { 0.0 } else { 138.5177312231 * (temp - 10.0).ln() - 305.0447927307 };
        (r, g, b)
    } else {
        let r = 329.698727446 * (temp - 60.0).powf(-0.1332047592);
        let g = 288.1221695283 * (temp - 60.0).powf(-0.0755148492);
        (r, g, 255.0)
    };
    Color { r: (r / 255.0).clamp(0.0, 1.0), g: (g / 255.0).clamp(0.0, 1.0), b: (b / 255.0).clamp(0.0, 1.0), a: 1.0 }
}

pub fn hsi_color(hue: f32, saturation: f32) -> Color {
    let h = hue.rem_euclid(360.0) / 60.0;
    let s = (saturation / 100.0).clamp(0.0, 1.0);
    let c = s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = 1.0 - c;
    Color { r: r + m, g: g + m, b: b + m, a: 1.0 }
}

/// When the engine last observed a state, for display. Demo states are never presented as an
/// observation.
pub fn observed(value: Option<&str>) -> String {
    match value {
        None => "Never".into(),
        Some(text) if text.starts_with("demo") => "Sample data".into(),
        Some(crate::sim::OBSERVED) => "Simulated".into(),
        Some(text) => {
            let cleaned = text.trim_end_matches('Z').replace('T', " ");
            let cleaned = cleaned.split('.').next().unwrap_or(&cleaned).to_owned();
            if cleaned.chars().count() > 19 { cleaned.chars().take(19).collect() } else { cleaned }
        }
    }
}

pub fn short(text_value: &str, limit: usize) -> String {
    if text_value.chars().count() <= limit {
        text_value.to_owned()
    } else {
        text_value.chars().take(limit.saturating_sub(1)).collect::<String>() + "…"
    }
}

pub fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}
