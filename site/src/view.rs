//! The page: the site's name and its one sentence, then each app in the catalog (its name, platforms
//! and status beside its tagline, description, links and screenshot), then the repo's link.

use rune::{Cx, El, Link, LinkPaint, Span, SurfaceFit, Tx, col, el, rich, row, text};

use crate::catalog::App;
use crate::tokens::*;
use crate::{CATALOG, State};

pub fn page(s: &State, cx: &mut Cx<State>) -> El {
    let ink = ink(cx.system_dark());
    let bp = cx.layout_with("page", |r| Bp::of(r[2])).unwrap_or(Bp::Wide);
    let gutter = bp.gutter();
    let mut apps = col().key("apps").role("main").w_full();
    for (i, app) in CATALOG.apps.iter().enumerate() {
        let shot = s.shots.get(i).and_then(Option::as_ref);
        apps = apps.child(hairline(&format!("{}-rule", app.slug), ink)).child(entry(app, shot, bp, ink));
    }
    let frame = col().key("frame").w_full().max_w(CONTENT + 2.0 * gutter).px(gutter)
        .child(header(bp, ink))
        .child(apps)
        .child(hairline("end-rule", ink))
        .child(footer(bp, ink));
    let page = col().key("page").w_full().items_center().fill(ink.bg).child(frame);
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

fn header(bp: Bp, ink: Ink) -> El {
    let site = &CATALOG.site;
    let name = text(site.name.as_str()).key("name").role("heading").level(1).font(NAME).color(ink.text).selectable(true);
    let intro = linked("intro", &site.intro, LEAD, ink).max_w(MEASURE);
    let (top, bottom) = if bp.wide() { (56.0, 40.0) } else { (32.0, 28.0) };
    split("top", bp, col().key("top-label").child(name), col().key("top-body").child(intro)).role("banner").pt(top).pb(bottom)
}

fn entry(app: &App, shot: Option<&rune::Image>, bp: Bp, ink: Ink) -> El {
    let slug = &app.slug;
    let platforms = app.platforms.join(", ");
    let name = text(app.name.as_str()).key(format!("{slug}-name")).role("heading").level(2).font(NAME).color(ink.text).selectable(true);
    let meta = if bp.wide() {
        col().key(format!("{slug}-meta"))
            .child(text(platforms).key(format!("{slug}-platforms")).font(SMALL).color(ink.text2).wrap().selectable(true))
            .child(text(app.status.as_str()).key(format!("{slug}-status")).font(SMALL).color(ink.text2).selectable(true))
    } else {
        col().key(format!("{slug}-meta"))
            .child(text(format!("{platforms} · {}", app.status)).key(format!("{slug}-platforms")).font(SMALL).color(ink.text2).wrap().selectable(true))
    };
    let label = col().key(format!("{slug}-label")).child(name).child(meta.mt(2.0));

    let mut links = row().key(format!("{slug}-links")).gap(20.0).center_y().mt(12.0);
    if let Some(url) = &app.download {
        links = links.child(
            row().key(format!("{slug}-download")).href(url.as_str()).label(format!("Download {}", app.name)).h(36.0).px(16.0).center_y()
                .radius(RADIUS).fill(ink.text).hover(ink.button_hover)
                .child(text("Download").font(LINK).color(ink.bg)),
        );
    }
    links = links.child(link(&format!("{slug}-source"), "Source", &format!("{} source", app.name), &app.source, LINK, ink));
    let tagline = if bp == Bp::Phone { LEAD_PHONE } else { LEAD };
    let mut body = col().key(format!("{slug}-body"))
        .child(text(app.tagline.as_str()).key(format!("{slug}-tagline")).font(tagline).color(ink.text).wrap().selectable(true).max_w(MEASURE))
        .child(text(app.description.as_str()).key(format!("{slug}-description")).font(BODY).color(ink.text2).wrap().selectable(true).max_w(MEASURE).mt(4.0))
        .child(links);
    if let Some(info) = &app.shot {
        let mut pic = el().key(format!("{slug}-shot")).role("image").label(info.alt.as_str()).w_full().aspect_ratio(info.width as f32 / info.height as f32)
            .radius(RADIUS).fill(ink.line).mt(24.0);
        if let Some(image) = shot {
            pic = pic.pixels_fit(image.pixels(), SurfaceFit::Fill);
        }
        body = body.child(pic.border(1.0, ink.line));
    }
    let (py, body) = if bp.wide() { (32.0, body) } else { (24.0, body.mt(8.0)) };
    split(slug, bp, label, body).role("article").label(app.name.as_str()).py(py)
}

fn footer(bp: Bp, ink: Ink) -> El {
    let repo = &CATALOG.site.repo;
    let shown = repo.trim_start_matches("https://");
    let label = col().key("end-label");
    let body = col().key("end-body").child(link("repo", shown, shown, repo, SMALL, ink));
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