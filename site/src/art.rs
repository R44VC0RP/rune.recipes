//! What `build.sh` renders headless besides the page: the 1200×630 card link previews show
//! (`--scene card`: his picture, the site's name and his byline over the sentence and the apps'
//! names) and the icon (`--scene icon`, at each size it's taken). `--scene icons` lays the apps'
//! icons out at rest and hot, to judge their drawing at each `--scale`.

use rune::{Cx, El, TextStyle, col, row, text};

use crate::icons::{self, Icon};
use crate::tokens::{ICON, SMALL, ink};
use crate::view::{byline, portrait};
use crate::{CATALOG, State};

pub fn card(s: &State, cx: &mut Cx<State>) -> El {
    let ink = ink(cx.system_dark());
    let mut names = row().key("names").w_full().flex_wrap().gap(36.0);
    for app in &CATALOG.apps {
        names = names.child(text(app.name.as_str()).key(format!("card-{}", app.slug)).font(TextStyle::new(34.0, 500.0).lh(44.0)).color(ink.text));
    }
    // The root lays out at its content's height (`web_document`), so the card inside it takes
    // its own: 1200×630 at any width.
    let w = cx.layout_size("art").map_or(1200.0, |s| s[0]);
    // Whose it is first: his picture, the site's name, and the byline.
    let who = col().key("card-who")
        .child(text(CATALOG.site.name.as_str()).key("card-name").font(TextStyle::new(60.0, 500.0).lh(72.0).tracking(-1.0)).color(ink.text))
        .child(byline("card-byline", TextStyle::new(32.0, 400.0).lh(40.0), ink).mt(4.0));
    let top = col().key("card-top").w_full()
        .child(row().key("card-head").gap(28.0).center_y().child(portrait(s, "card-portrait", 112.0, ink)).child(who))
        .child(text(CATALOG.site.intro_plain()).key("card-intro").font(TextStyle::new(34.0, 400.0).lh(48.0)).color(ink.text2).wrap().max_w(1000.0).mt(36.0));
    col().key("art").w_full().child(col().key("card").w_full().h(w * 630.0 / 1200.0).justify_between().fill(ink.bg).padding(80.0).child(top).child(names))
}

/// The site's mark, a dark square with "r.", as wide as the window is.
pub fn icon(cx: &mut Cx<State>) -> El {
    let ink = ink(false);
    let side = cx.layout_size("art").map_or(512.0, |s| s[0]);
    col().key("art").w_full().child(row().key("icon").w_full().h(side).center().fill(ink.text)
        .child(text("r.").key("mark").font(TextStyle::new(side * 0.58, 500.0).lh(side * 0.7).tracking(-side * 0.02)).color(ink.bg)))
}
/// Every icon beside its name, at rest and then hot.
pub fn icons(cx: &mut Cx<State>) -> El {
    let ink = ink(cx.system_dark());
    let names = ["waveform", "record", "branch", "light", "gimbal", "app"];
    let mut sheet = col().key("art").w_full().fill(ink.bg).padding(24.0).gap(20.0);
    for hot in [false, true] {
        let mut line = row().key(format!("icons-{hot}")).gap(28.0);
        for (which, name) in Icon::ALL.into_iter().zip(names) {
            let key = format!("{name}-{hot}");
            line = line.child(
                col().key(format!("{key}-cell")).gap(6.0).items_center()
                    .child(icons::icon(which, &key, ICON, ink.text, hot, 0))
                    .child(text(name).key(format!("{key}-name")).font(SMALL).color(ink.text2)),
            );
        }
        sheet = sheet.child(line);
    }
    sheet
}
