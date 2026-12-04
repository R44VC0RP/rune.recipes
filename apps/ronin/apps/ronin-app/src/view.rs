//! The window: keyframes in the sidebar, the gimbal, playback and the selected keyframe's editor
//! in the main pane, files and Play in the toolbar. Only rune-kit's components and tokens.

use ronin_core::Keyframe;
use ronin_core::program::fmt_num;
use rune::{Cx, El, Icon, TextStyle, col, row, text};
use rune_kit::shell::{RowStatus, Sidebar, SidebarRow, SidebarToggle, SplitView, Toolbar};
use rune_kit::{Button, ButtonVariant, ControlSize, Field, Kit, Progress, TextInput};

use crate::engine::Phase;
use crate::model::{App, Conn, FieldId, Play, parse_field};

static PLUS: Icon = Icon {
    name: "ronin-plus",
    view: 16.0,
    body: r#"<path d="M8 3.5V12.5M3.5 8H12.5" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/>"#,
};

pub fn view(s: &App, cx: &mut Cx<App>) -> El {
    let k = Kit::neutral(cx.system_dark());
    let main =
        col().key("main").w_full().padding(24.0).gap(20.0).child(gimbal(s, &k)).child(playback(s, &k)).child(editor(s, &k)).children(
            s.notice.as_ref().map(|n| {
                text(n.text.clone()).key("notice").font(k.ty.ui).color(if n.error { k.c.danger.fg } else { k.c.text_muted }).wrap().w_full()
            }),
        );
    SplitView::new(main)
        .sidebar(&s.sidebar, |s: &mut App| &mut s.sidebar, sidebar(s, &k))
        .toolbar(toolbar(s, &k))
        .titlebar_inset(cx.titlebar_inset())
        .frame_inset(8.0)
        .toolbar_in_panel()
        .sidebar_padding(18.0, 10.0)
        .sidebar_toggle(SidebarToggle::new().size(ControlSize::Large).past_lights(16.0).edge(18.0).gap(4.0).in_header())
        .reduced_motion(cx.is_reduced_motion())
        .build(&k)
}

fn toolbar(s: &App, k: &Kit) -> Toolbar {
    let button = |label: &str| Button::new(label).variant(ButtonVariant::Ghost).control_size(ControlSize::Regular);
    let open = button("Open…").shortcut("⌘O").on_press_tx(|s: &mut App, tx| s.open(tx)).build(k).key("open");
    let save = button("Save").shortcut("⌘S").on_press_tx(|s: &mut App, tx| s.save(tx)).build(k).key("save");
    let save_as = button("Save As…").shortcut("⇧⌘S").on_press_tx(|s: &mut App, tx| s.save_as(tx)).build(k).key("save-as");
    let play = if s.is_playing() {
        Button::new("Stop")
            .variant(ButtonVariant::Danger)
            .control_size(ControlSize::Regular)
            .disabled(matches!(s.play, Play::Stopping))
            .on_press(|s: &mut App| s.stop())
            .build(k)
            .key("stop")
    } else {
        Button::new("Play")
            .variant(ButtonVariant::Contrast)
            .control_size(ControlSize::Regular)
            .disabled(!s.is_connected())
            .help(if s.is_connected() { "Play the program on the gimbal" } else { "Connect to the gimbal first" })
            .on_press(|s: &mut App| s.play())
            .build(k)
            .key("play")
    };
    Toolbar::new().title(s.title()).trailing(row().gap(6.0).center_y().child(open).child(save).child(save_as).child(play))
}

fn angles(kf: &Keyframe) -> String {
    let part = |name: &str, v: Option<f64>| match v {
        Some(v) => format!("{name} {}°", fmt_num(v)),
        None => format!("{name} –"),
    };
    format!("{}  {}  {}", part("Pan", kf.pan), part("Tilt", kf.tilt), part("Roll", kf.roll))
}

fn number(n: usize, selected: bool, k: &Kit) -> El {
    row()
        .size(20.0, 20.0)
        .radius(k.radius.sm)
        .center()
        .fill(if selected { k.c.layer_03 } else { k.c.layer_02 })
        .child(text(n.to_string()).font(TextStyle { features: "'tnum' 1", ..k.ty.small_medium }).color(k.c.text_base))
}

fn keyframe_row(s: &App, i: usize, k: &Kit) -> El {
    let kf = &s.program.keyframes[i];
    let n = s.program.keyframes.len();
    let mut r = SidebarRow::new(angles(kf))
        .height(45.0)
        .avatar(number(i + 1, s.selected == i, k))
        .subtitle(format!("Move {} s · hold {} s", fmt_num(kf.duration), fmt_num(kf.hold)))
        .selected(s.selected == i)
        // By id: a drag's release selects the row after the drop has moved it.
        .on_select({
            let id = s.ids[i];
            move |s: &mut App, _| s.select_id(id)
        })
        .reorder(&s.reorder, i, n, |s: &mut App| &mut s.reorder, |s: &mut App, from, to| s.move_keyframe(from, to));
    if let Play::Running { index, .. } = s.play
        && index == i
    {
        r = r.status(RowStatus::Busy);
    }
    r.build(k).key(format!("kf-{}", s.ids[i]))
}

fn sidebar(s: &App, k: &Kit) -> El {
    let mut add = SidebarRow::new("Add keyframe").icon(&PLUS);
    // A browser keeps ⌘N (a new window) for itself.
    if !s.browser {
        add = add.detail("⌘N");
    }
    let add = add.height(32.0).on_select(|s: &mut App, _| s.add_keyframe()).build(k).key("add");
    let sb = Sidebar::new().label("Keyframes").inset(0.0).header_gap(4.0).header_padding(0.0, 12.0).row_gap(4.0).header(add);
    (0..s.program.keyframes.len()).fold(sb, |sb, i| sb.child(keyframe_row(s, i, k))).build(k)
}

/// The connection and the live angles.
fn gimbal(s: &App, k: &Kit) -> El {
    let (title, detail) = match &s.conn {
        // In a web page the gimbal is simulated (`web_engine.rs`), and the card says so.
        Conn::Off if s.browser => {
            ("Not connected".to_string(), "This page has no Bluetooth: Connect starts a gimbal simulated in the page.".to_string())
        }
        Conn::Scanning if s.browser => ("Connecting…".to_string(), "Starting the simulated gimbal.".to_string()),
        Conn::Connected(name) if s.browser => {
            (format!("Connected to {name}"), "Live angles from a gimbal simulated in this page.".to_string())
        }
        Conn::Off => {
            ("Not connected".to_string(), "Turn the Ronin-SC on and make sure the DJI Ronin app isn't connected to it.".to_string())
        }
        Conn::Scanning => ("Connecting…".to_string(), "Looking for a Ronin-SC nearby.".to_string()),
        Conn::Connected(name) => (format!("Connected to {name}"), "Live angles from the gimbal.".to_string()),
        Conn::Failed(e) => ("Couldn't connect".to_string(), e.clone()),
    };
    let action = match s.conn {
        Conn::Connected(_) | Conn::Scanning => Button::new(if s.is_connected() { "Disconnect" } else { "Cancel" })
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Regular)
            .on_press(|s: &mut App| s.disconnect())
            .build(k)
            .key("disconnect"),
        _ => Button::new("Connect")
            .variant(ButtonVariant::Contrast)
            .control_size(ControlSize::Regular)
            .on_press(|s: &mut App| s.connect())
            .build(k)
            .key("connect"),
    };
    let big = TextStyle { size: 30.0, line_height: 36.0, features: "'tnum' 1", ..k.ty.body_medium };
    let tile = |label: &str, key: &str, value: Option<f64>| {
        col()
            .key(key.to_string())
            .grow(1.0)
            .min_w(0.0)
            .gap(2.0)
            .padding(14.0)
            .radius(k.radius.md)
            .fill(k.c.layer_01)
            .border(1.0, k.c.border_weak)
            .child(text(label.to_string()).font(k.ty.small_medium).color(k.c.text_muted))
            .child(text(value.map_or("—".to_string(), |v| format!("{}°", fmt_num(v)))).key("value").font(big).color(k.c.text_base))
    };
    let a = s.attitude;
    let tiles = row()
        .key("live")
        .w_full()
        .gap(12.0)
        .child(tile("Pan", "live-pan", a.map(|a| a.pan)))
        .child(tile("Tilt", "live-tilt", a.map(|a| a.tilt)))
        .child(tile("Roll", "live-roll", a.map(|a| a.roll)));
    rune_kit::Card::new().title(title, None).description(detail).child(tiles).action(action).build(k).key("gimbal")
}

fn playback(s: &App, k: &Kit) -> El {
    let n = s.program.keyframes.len();
    let total = format!("{n} keyframe{} · {} s", if n == 1 { "" } else { "s" }, fmt_num(s.program.total_seconds()));
    let (title, detail) = match &s.play {
        Play::Idle if s.is_connected() => ("Ready to play".to_string(), total),
        Play::Idle => ("Playback".to_string(), format!("{total}. Connect to play it.")),
        Play::Running { index, count, phase, seconds, .. } => (
            format!("Keyframe {} of {count}", index + 1),
            match phase {
                Phase::Moving if *seconds > 0.0 => format!("Moving for {} s", fmt_num(*seconds)),
                Phase::Moving => "Starting…".to_string(),
                Phase::Holding => format!("Holding for {} s", fmt_num(*seconds)),
            },
        ),
        Play::Stopping => ("Stopping…".to_string(), total),
    };
    let mut card = rune_kit::Card::new().title(title, None).description(detail);
    if let Some(p) = s.progress() {
        card = card.child(Progress::new(Some(p)).build(k).key("progress"));
    }
    card.build(k).key("playback")
}

fn field(s: &App, id: FieldId, k: &Kit) -> El {
    let edit = s.edits.get(id);
    let input = TextInput::new(edit)
        .width(None)
        .placeholder(if id.is_angle() { "keep" } else { "" })
        .label(id.label())
        .invalid(parse_field(id, &edit.text).is_err())
        .disabled(s.is_playing())
        .on_edit(id.access())
        .on_change(move |s: &mut App, _tx| s.field_changed(id))
        .build(k);
    col().key(id.key()).grow(1.0).min_w(0.0).child(Field::new().label(id.label()).control(input).build(k))
}

fn editor(s: &App, k: &Kit) -> El {
    let n = s.program.keyframes.len();
    let error = FieldId::ALL.iter().find_map(|&id| parse_field(id, &s.edits.get(id).text).err());
    let fields = FieldId::ALL.iter().fold(row().key("fields").w_full().gap(12.0), |r, &id| r.child(field(s, id, k)));
    let small = |label: &str| Button::new(label).variant(ButtonVariant::Neutral).control_size(ControlSize::Small);
    let busy = s.is_playing();
    let actions = row()
        .key("keyframe-actions")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(small("Use live angles").disabled(s.attitude.is_none() || busy).on_press(|s: &mut App| s.capture()).build(k).key("capture"))
        .child(
            small("Go to")
                .disabled(!s.is_connected() || busy || error.is_some())
                .on_press(|s: &mut App| s.go_to_selected())
                .build(k)
                .key("goto"),
        )
        .child(col().grow(1.0))
        .child(small("Move up").disabled(s.selected == 0 || busy).on_press(|s: &mut App| s.nudge_selected(-1)).build(k).key("up"))
        .child(small("Move down").disabled(s.selected + 1 >= n || busy).on_press(|s: &mut App| s.nudge_selected(1)).build(k).key("down"))
        .child(
            Button::new("Delete")
                .variant(ButtonVariant::Danger)
                .control_size(ControlSize::Small)
                .disabled(n <= 1 || busy)
                .on_press(|s: &mut App| s.delete_selected())
                .build(k)
                .key("delete"),
        );
    let detail = match error {
        Some(e) => e,
        None => "Absolute angles in degrees, reached over the move time, then held. Leave an angle empty to keep that axis.".into(),
    };
    rune_kit::Card::new()
        .title(format!("Keyframe {} of {n}", s.selected + 1), None)
        .description(detail)
        .child(fields)
        .child(actions)
        .build(k)
        .key("editor")
}
