//! The page: the site's name and its one sentence, then each app in the catalog (its icon, name
//! and platforms beside its tagline, description and links, its screenshot under them), then
//! where else he is.

use rune::{Cursor, Cx, El, Link, LinkPaint, Span, SurfaceFit, Tx, col, el, rich, row, text};

use crate::catalog::App;
use crate::icons::{Icon, icon};
use crate::tokens::*;
use crate::{CATALOG, State};

pub fn page(s: &State, cx: &mut Cx<State>) -> El {
    let dark = cx.system_dark();
    let ink = ink(dark);
    let bp = cx.layout_with("page", |r| Bp::of(r[2])).unwrap_or(Bp::Wide);
    let gutter = bp.gutter();
    let mut apps = col().key("apps").role("main").w_full();
    for (i, app) in CATALOG.apps.iter().enumerate() {
        let shot = s.shots.get(i).and_then(Option::as_ref).map(|(light, night)| if dark { night.as_ref().unwrap_or(light) } else { light });
        apps = apps.child(hairline(&format!("{}-rule", app.slug), ink)).child(entry(s, i, app, shot, bp, ink));
    }
    let frame = col().key("frame").w_full().max_w(CONTENT + 2.0 * gutter).px(gutter)
        .child(header(s, bp, ink))
        .child(apps)
        .child(hairline("end-rule", ink))
        .child(footer(bp, ink));
    let page = col().key("page").w_full().items_center().fill(ink.bg).on_layout(|s: &mut State, r: [f32; 4]| s.width = r[2]).child(frame);
    // In a window the page scrolls itself; in a browser the document scrolls it (`web_document`).
    #[cfg(not(target_arch = "wasm32"))]
    let page = page.h_full().scroll(rune::ScrollSpec { stick_bottom: false });
    page
}

/// `label` beside `body` from `Bp::WIDE` up, above it under.
fn split(key: &str, bp: Bp, label: El, body: El) -> El {
    if bp.wide() {
        row().key(key).w_full().items_start().gap(GAP).child(label.w(LABEL)).child(body.w(0.0).grow(1.0))
    } else {
        col().key(key).w_full().child(label.w_full()).child(body.w_full())
    }
}

fn hairline(key: &str, ink: Ink) -> El {
    el().key(key).w_full().h(1.0).fill(ink.line).a11y_hidden()
}

/// His picture, a soft square `side` points across; the name beside it says who it is.
pub fn portrait(s: &State, key: &str, side: f32, ink: Ink) -> El {
    let mut pic = el().key(key).size(side, side).radius(side * PICTURE_RADIUS).fill(ink.line).a11y_hidden();
    if let Some(image) = &s.picture {
        pic = pic.pixels_fit(image.pixels(), SurfaceFit::Fill);
    }
    pic
}

/// "by Ryan Vogel · @ryanvogel", the handle a link to his X.
pub fn byline(key: &str, style: rune::TextStyle, ink: Ink) -> El {
    let author = &CATALOG.site.author;
    let by = format!("by {} · {}", author.name, author.handle);
    let at = by.len() - author.handle.len()..by.len();
    rich(by.clone(), vec![Span::new(at.start, at.end).color(ink.text).underline(ink.underline)])
        .key(key).font(style).color(ink.text2).wrap().selectable(true)
        .link(Link::new(at, author.x.clone()).hover(LinkPaint::new().underline(ink.text)))
        .on_link(open)
}

fn header(s: &State, bp: Bp, ink: Ink) -> El {
    let site = &CATALOG.site;
    let name = text(site.name.as_str()).key("name").role("heading").level(1).font(NAME).color(ink.text).selectable(true);
    let title = row().key("title").gap(10.0).center_y().child(portrait(s, "portrait", PORTRAIT, ink)).child(name);
    let label = col().key("top-label").child(title).child(byline("byline", SMALL, ink).mt(2.0));
    let intro = linked("intro", &site.intro, LEAD, ink).max_w(MEASURE);
    let (top, bottom) = if bp.wide() { (56.0, 40.0) } else { (32.0, 28.0) };
    let body = col().key("top-body").child(intro);
    let body = if bp.wide() { body } else { body.mt(12.0) };
    split("top", bp, label, body).role("banner").pt(top).pb(bottom)
}

/// An app: its icon, name and platforms beside its tagline, description and links, and its
/// screenshot (or a live app's still) under them, across both columns from `Bp::WIDE` up so a
/// big window stays legible. Hovering it, or focus inside it, plays its icon.
fn entry(s: &State, i: usize, app: &App, shot: Option<&rune::Image>, bp: Bp, ink: Ink) -> El {
    let slug = &app.slug;
    let name = text(app.name.as_str()).key(format!("{slug}-name")).role("heading").level(2).font(NAME).color(ink.text).selectable(true);
    let mark = icon(Icon::named(app.icon.as_deref()), &format!("{slug}-icon"), ICON, ink.text, s.hot(i), s.plays[i]);
    let title = row().key(format!("{slug}-title")).gap(10.0).center_y().child(mark).child(name);
    let platforms = text(app.platforms.join(", ")).key(format!("{slug}-platforms")).font(SMALL).color(ink.text2).wrap().selectable(true);
    let label = col().key(format!("{slug}-label")).child(title).child(platforms.mt(2.0));

    let mut links = row().key(format!("{slug}-links")).gap(20.0).center_y().mt(12.0);
    if let Some(url) = &app.download {
        links = links.child(
            row().key(format!("{slug}-download")).href(url.as_str()).label(format!("Download {}", app.name)).h(36.0).px(16.0).center_y()
                .radius(RADIUS).fill(ink.text).hover(ink.button_hover).press_scale(0.97)
                .child(text("Download").font(LINK).color(ink.bg)),
        );
    }
    // A live app runs in its box by itself (boot.js); this is its own page.
    if let Some(live) = &app.live {
        links = links.child(
            rich("Full window", vec![Span::new(0, 11).underline(ink.underline)]).key(format!("{slug}-full")).href(live.path.as_str())
                .font(LINK).color(ink.text).cursor(Cursor::Pointer),
        );
    }
    links = links.child(link(&format!("{slug}-source"), "Source", &format!("{} source", app.name), &app.source, LINK, ink));
    let tagline = if bp == Bp::Phone { LEAD_PHONE } else { LEAD };
    let body = col().key(format!("{slug}-body"))
        .child(text(app.tagline.as_str()).key(format!("{slug}-tagline")).font(tagline).color(ink.text).wrap().selectable(true).max_w(MEASURE))
        .child(text(app.description.as_str()).key(format!("{slug}-description")).font(BODY).color(ink.text2).wrap().selectable(true).max_w(MEASURE).mt(4.0))
        .child(links);
    let body = if bp.wide() { body } else { body.mt(8.0) };
    let mut entry = col().key(slug.as_str()).w_full().child(split(&format!("{slug}-text"), bp, label, body));
    if let Some(info) = &app.shot {
        let live = app.live.is_some();
        let edge = if live && s.still == Some(i) { ink.underline } else { ink.line };
        let mut pic = el().key(format!("{slug}-shot")).role("image").label(info.alt.as_str()).w_full().aspect_ratio(info.width as f32 / info.height as f32)
            .radius(RADIUS).fill(ink.line).mt(24.0);
        if let Some(image) = shot {
            pic = pic.pixels_fit(image.pixels(), SurfaceFit::Fill);
        }
        // Under a live app until it draws, and in its place where it doesn't start by itself (a
        // phone, reduced data): pressing it runs the app.
        if live {
            pic = pic.cursor(Cursor::Pointer).on_press_tx(move |s: &mut State, tx: &mut Tx| run_live(s, i, tx)).on_hover_change(move |s: &mut State, inside: bool, _: &mut Tx| {
                s.still = if inside { Some(i) } else if s.still == Some(i) { None } else { s.still };
            });
        }
        entry = entry.child(pic.border(1.0, edge));
    }
    let py = if bp.wide() { 32.0 } else { 24.0 };
    entry.role("article").label(app.name.as_str()).py(py).on_hover_change(move |s: &mut State, inside: bool, _: &mut Tx| {
        let hover = if inside { Some(i) } else if s.hover == Some(i) { None } else { s.hover };
        s.heat(hover, s.focus);
    })
}

/// The entry a focused control belongs to: its key starts with the app's slug (`howl-full`), or
/// it is the app's Source link (a link's id is its URL).
#[cfg(not(target_arch = "wasm32"))]
pub fn entry_of(key: &str) -> Option<usize> {
    CATALOG.apps.iter().position(|a| key == a.source || key.strip_prefix(a.slug.as_str()).is_some_and(|rest| rest.starts_with('-')))
}

/// Where else he is: X, YouTube, his site, and the repo on GitHub.
fn footer(bp: Bp, ink: Ink) -> El {
    let site = &CATALOG.site;
    let author = &site.author;
    let mut elsewhere = row().key("elsewhere").gap(20.0);
    for (key, label, url) in [("x", "X", &author.x), ("youtube", "YouTube", &author.youtube), ("site", "ryan.ceo", &author.site), ("github", "GitHub", &site.repo)] {
        elsewhere = elsewhere.child(link(key, label, label, url, SMALL, ink));
    }
    let label = col().key("end-label");
    let body = col().key("end-body").child(elsewhere);
    split("end", bp, label, body).role("contentinfo").pt(24.0).pb(if bp.wide() { 56.0 } else { 40.0 })
}

/// One link, `name` to assistive technology: underlined, its underline at full strength while
/// hovered.
fn link(key: &str, label: &str, name: &str, url: &str, style: rune::TextStyle, ink: Ink) -> El {
    rich(label.to_owned(), vec![Span::new(0, label.len()).underline(ink.underline)])
        .key(key).font(style).color(ink.text).selectable(true)
        .link(Link::new(0..label.len(), url.to_owned()).label(name).hover(LinkPaint::new().underline(ink.text)))
        .on_link(open)
}

/// Runs live app `i` over its still now, or, on a page too narrow to use it there, opens its own
/// page.
fn run_live(s: &mut State, i: usize, tx: &mut Tx) {
    let app = &CATALOG.apps[i];
    let Some(live) = &app.live else { return };
    if s.width >= Bp::WIDE {
        crate::bridge::open(&live.path, &app.slug, &format!("{} running in the page", app.name));
        return;
    }
    #[cfg(target_arch = "wasm32")]
    let _ = tx.open_url_same_tab(&live.path);
    #[cfg(not(target_arch = "wasm32"))]
    let _ = tx;
}

/// `s` with its `[label](url)` links, the links at full strength.
fn linked(key: &str, s: &str, style: rune::TextStyle, ink: Ink) -> El {
    let mut content = String::with_capacity(s.len());
    let mut links = Vec::new();
    let mut rest = s;
    while let Some(open) = rest.find('[') {
        let Some(mid) = rest[open..].find("](").map(|m| open + m) else { break };
        let Some(close) = rest[mid..].find(')').map(|c| mid + c) else { break };
        content.push_str(&rest[..open]);
        let at = content.len();
        content.push_str(&rest[open + 1..mid]);
        links.push((at..content.len(), rest[mid + 2..close].to_owned()));
        rest = &rest[close + 1..];
    }
    content.push_str(rest);
    let spans = links.iter().map(|(r, _)| Span::new(r.start, r.end).color(ink.text).underline(ink.underline)).collect();
    let mut t = rich(content, spans).key(key).font(style).color(ink.text2).wrap().selectable(true);
    for (r, url) in links {
        t = t.link(Link::new(r, url).hover(LinkPaint::new().underline(ink.text)));
    }
    t.on_link(open)
}

/// A link's press: a new tab, as the mirror's own link for it opens (and the static page's); a
/// window opens it in the browser.
fn open(_: &mut State, url: &str, tx: &mut Tx) {
    let _ = tx.open_url(url);
}