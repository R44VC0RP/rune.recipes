#!/usr/bin/env python3
"""Writes the static page and what goes with it from the catalog (catalog.py's JSON): index.html,
robots.txt, sitemap.xml, llms.txt and manifest.webmanifest. index.html is the whole page as plain
HTML, read before (and without) the Rune app: its body here, its head and CSS in web/index.html.
Each live app gets its own page, <slug>/index.html (web/live.html), which runs the app's build
(<slug>/app.js) full window, or in place of its still with ?embed, and is plain HTML without it.

usage: page.py CATALOG_JSON TEMPLATE OUT_DIR
"""

import hashlib
import json
import re
import sys
from html import escape
from pathlib import Path

LINK = re.compile(r"\[([^\]]+)\]\(([^)]+)\)")
# Text links open in a new tab, as the Rune app's mirror opens them.
NEW_TAB = ' target="_blank" rel="noopener"'
# A live app's page says what it simulates: its recipe's [web] note, or this.
NOTE = "Anything it would need from your computer is simulated."
# Each app's icon as the Rune app draws it (src/icons.rs: same grid, strokes and coordinates),
# its moving parts classed for web/index.html's CSS, which moves them as the app does. Keep the
# three in step. A recipe without an `icon` gets "app".
DOT = 'fill="currentColor" stroke="none"'
ICONS = {
    "waveform": '<line class="b0" x1="4" y1="10" x2="4" y2="14"/><line class="b1" x1="8" y1="7" x2="8" y2="17"/>'
    '<line class="b2" x1="12" y1="4" x2="12" y2="20"/><line class="b3" x1="16" y1="8" x2="16" y2="16"/>'
    '<line class="b4" x1="20" y1="10.5" x2="20" y2="13.5"/>',
    "record": '<path class="tl" d="M3 9.5V7a2 2 0 0 1 2-2h2.5"/><path class="tr" d="M16.5 5H19a2 2 0 0 1 2 2v2.5"/>'
    '<path class="br" d="M21 14.5V17a2 2 0 0 1-2 2h-2.5"/><path class="bl" d="M7.5 19H5a2 2 0 0 1-2-2v-2.5"/>'
    f'<circle class="dot" cx="12" cy="12" r="3" {DOT}/>',
    "branch": f'<path d="M7 5v14"/><circle cx="7" cy="5" r="2" {DOT}/><circle cx="7" cy="19" r="2" {DOT}/>'
    f'<g class="shoot"><path pathLength="1" d="M7 15C7 10.5 17 12 17 7"/><circle cx="17" cy="7" r="2" {DOT}/></g>',
    "light": '<path d="M4 8 12 5.5v9L4 12z"/><path d="M8 13.25V21M5 21h6"/>'
    '<path class="r0" d="M15 6.5 18.5 4"/><path class="r1" d="M15.5 10H20"/><path class="r2" d="M15 13.5 18.5 16"/>',
    "gimbal": '<path d="M4 7.5V12a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7.5M12 14v7"/>'
    '<g class="cam"><rect x="6" y="3.5" width="12" height="8" rx="2"/><circle cx="12" cy="7.5" r="2"/></g>',
    "app": '<g class="win"><rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 8.5h18"/></g>',
}


def icon(name):
    """An app's icon as inline SVG, 28 px across; its name beside it says what it is."""
    name = name if name in ICONS else "app"
    return (
        f'<svg class="icon icon-{name}" viewBox="0 0 24 24" width="28" height="28" fill="none" stroke="currentColor" '
        f'stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false">{ICONS[name]}</svg>'
    )


def plain(s):
    return LINK.sub(r"\1", s)


def linked(s):
    """`s` as HTML, its [label](url) links as <a>."""
    out, at = [], 0
    for m in LINK.finditer(s):
        out.append(escape(s[at : m.start()]))
        out.append(f'<a href="{escape(m.group(2))}"{NEW_TAB}>{escape(m.group(1))}</a>')
        at = m.end()
    out.append(escape(s[at:]))
    return "".join(out)


def names(apps):
    n = [a["name"] for a in apps]
    return n[0] if len(n) == 1 else ", ".join(n[:-1]) + " and " + n[-1]


def picture(shot, prefix="", lazy=True):
    """The screenshot as <img>, in a <picture> with its dark version when it has one. Not lazy: the
    page's first, its largest paint, asked for first."""
    e = escape
    load = ' loading="lazy" decoding="async"' if lazy else ' fetchpriority="high"'
    img = f'<img src="{e(prefix + shot["src"])}" width="{shot["width"]}" height="{shot["height"]}" alt="{e(shot["alt"])}"{load}>'
    if shot.get("dark"):
        return f'<picture><source srcset="{e(prefix + shot["dark"])}" media="(prefers-color-scheme: dark)">{img}</picture>'
    return img


def app_html(app, first=False):
    e = escape
    links = []
    if app["download"]:
        links.append(f'<a class="button" href="{e(app["download"])}" aria-label="Download {e(app["name"])}">Download</a>')
    if app["live"]:
        links.append(f'<a href="{e(app["live"]["path"])}">Full window</a>')
    links.append(f'<a href="{e(app["source"])}"{NEW_TAB} aria-label="{e(app["name"])} source">Source</a>')
    # Under the text, across both columns on a wide page. A live app's still is a link to its page;
    # where the Rune page is up, boot.js runs the app over it.
    media = ""
    if app["shot"] and app["live"]:
        media = f'\n<a class="media shot" href="{e(app["live"]["path"])}">{picture(app["shot"], lazy=not first)}</a>'
    elif app["shot"]:
        media = f'\n<div class="media">{picture(app["shot"], lazy=not first)}</div>'
    return f"""<article class="app" id="{e(app["slug"])}">
<div><div class="name">{icon(app.get("icon"))}<h2>{e(app["name"])}</h2></div>
<p class="meta">{e(", ".join(app["platforms"]))}</p></div>
<div><p class="tagline">{e(app["tagline"])}</p>
<p class="desc">{e(app["description"])}</p>
<p class="links">{"".join(links)}</p></div>{media}
</article>"""


def jsonld(site):
    """The site and whose it is, as JSON-LD for search engines."""
    a = site["author"]
    data = {
        "@context": "https://schema.org",
        "@type": "WebSite",
        "name": site["name"],
        "url": site["url"],
        "author": {"@type": "Person", "name": a["name"], "url": a["x"], "sameAs": [a["x"], a["youtube"], a["site"], a["github"]]},
    }
    return '<script type="application/ld+json">' + json.dumps(data, ensure_ascii=False, separators=(",", ":")).replace("</", "<\\/") + "</script>"


def live_page(app, site, template, out):
    """<slug>/index.html: the app full window (or, with ?embed, in place of its still), over a
    plain page with its still, text and links."""
    e = escape
    slug, shot = app["slug"], app["shot"]
    links = []
    if app["download"]:
        links.append(f'<a href="{e(app["download"])}">Download</a>')
    links.append(f'<a href="{e(app["source"])}"{NEW_TAB}>Source</a>')
    h = hashlib.sha256()
    for name in ("live.js", f"{slug}/app.js", f"{slug}/app_bg.wasm"):
        h.update((out / name).read_bytes())
    fields = {
        "title": f"{app['name']} · {site['name']}",
        "name": app["name"],
        "tagline": app["tagline"],
        "description": app["description"],
        "url": site["url"] + app["live"]["path"],
        "image": site["url"] + shot["src"],
        "image_width": str(shot["width"]),
        "image_height": str(shot["height"]),
        "alt": shot["alt"],
        "note": app["live"].get("note") or NOTE,
        "author": site["author"]["name"],
        "handle": site["author"]["handle"],
        "picture": site["author"]["picture"],
        "version": h.hexdigest()[:12],
    }
    page = template.replace("<!-- links -->", "".join(links)).replace("<!-- jsonld -->", jsonld(site))
    page = page.replace("<!-- still -->", picture(shot, "../", lazy=False))
    # Under the app until it draws: the still for the visitor's appearance, as on the home page.
    page = page.replace("<!-- poster -->", picture({**shot, "alt": ""}, "../", lazy=False))
    for key, value in fields.items():
        page = page.replace("{{" + key + "}}", escape(value))
    left = re.findall(r"\{\{\w+\}\}", page)
    if left:
        sys.exit(f"page: web/live.html has unfilled {', '.join(sorted(set(left)))}")
    (out / slug / "index.html").write_text(page, encoding="utf-8")


def main():
    if len(sys.argv) != 4:
        sys.exit(__doc__)
    catalog = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
    template = Path(sys.argv[2]).read_text(encoding="utf-8")
    out = Path(sys.argv[3])
    site, apps = catalog["site"], catalog["apps"]
    url, repo = site["url"], site["repo"]
    intro, author = plain(site["intro"]), site["author"]
    description = f"{site['about'].rstrip('.')}: {names(apps)}."
    e = escape
    elsewhere = [("X", author["x"]), ("YouTube", author["youtube"]), ("ryan.ceo", author["site"]), ("GitHub", repo)]
    body = f"""<div class="page" data-rune-static>
<header class="top">
<div class="who">
<div class="title"><img class="me" src="{e(author["picture"])}" width="28" height="28" alt=""><h1>{e(site["name"])}</h1></div>
<p class="by">by {e(author["name"])} · <a href="{e(author["x"])}"{NEW_TAB}>{e(author["handle"])}</a></p>
</div>
<p class="intro">{linked(site["intro"])}</p>
</header>
<main>
{chr(10).join(app_html(a, first=i == 0) for i, a in enumerate(apps))}
</main>
<footer><p class="elsewhere">{"".join(f'<a href="{e(link)}"{NEW_TAB}>{e(label)}</a>' for label, link in elsewhere)}</p></footer>
</div>"""
    # The app's files change together; the page asks for this build's.
    h = hashlib.sha256()
    for name in ("boot.js", "app.js", "app_bg.wasm"):
        h.update((out / name).read_bytes())
    fields = {
        "title": site["title"],
        "name": site["name"],
        "description": description,
        "url": url,
        "card_alt": f"{author['name']}'s picture beside {site['name']}, by {author['name']} · {author['handle']}. {intro} {', '.join(a['name'] for a in apps)}",
        "author": author["name"],
        "handle": author["handle"],
        "version": h.hexdigest()[:12],
    }
    page = template.replace("<!-- body -->", body).replace("<!-- jsonld -->", jsonld(site))
    for key, value in fields.items():
        page = page.replace("{{" + key + "}}", escape(value))
    left = re.findall(r"\{\{\w+\}\}", page)
    if left:
        sys.exit(f"page: the template has unfilled {', '.join(sorted(set(left)))}")
    (out / "index.html").write_text(page, encoding="utf-8")
    live = [a for a in apps if a["live"]]
    if live:
        template = (Path(sys.argv[2]).parent / "live.html").read_text(encoding="utf-8")
        for app in live:
            live_page(app, site, template, out)

    (out / "robots.txt").write_text(f"User-agent: *\nAllow: /\n\nSitemap: {url}sitemap.xml\n", encoding="utf-8")
    (out / "sitemap.xml").write_text(
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n'
        f"  <url><loc>{escape(url)}</loc></url>\n"
        + "".join(f"  <url><loc>{escape(url + a['live']['path'])}</loc></url>\n" for a in live)
        + "</urlset>\n",
        encoding="utf-8",
    )
    llms = [
        f"# {site['name']}",
        "",
        f"> {site['about']}",
        "",
        f"By {author['name']} ({author['handle']}): [X]({author['x']}), [YouTube]({author['youtube']}), [{author['site'].removeprefix('https://')}]({author['site']}), [GitHub]({author['github']}).",
        "",
        f"The source of every app is in {repo}, each in its own folder under `apps/`.",
        "",
        "## Apps",
        "",
    ]
    for a in apps:
        extra = f" Download: {a['download']}" if a["download"] else ""
        if a["live"]:
            extra += f" Runs in a browser with WebGPU: {url}{a['live']['path']}"
        llms.append(f"- [{a['name']}]({a['source']}): {a['tagline']} {a['description']} {', '.join(a['platforms'])}.{extra}")
    llms += ["", "## Links", "", f"- [Rune]({site['rune']}): the framework", f"- [{repo.removeprefix('https://')}]({repo}): the repo", ""]
    (out / "llms.txt").write_text("\n".join(llms), encoding="utf-8")
    manifest = {
        "name": site["name"],
        "short_name": site["name"],
        "description": description,
        "start_url": "/",
        "scope": "/",
        "display": "browser",
        "background_color": "#fbfbfa",
        "theme_color": "#fbfbfa",
        "icons": [
            {"src": "icon-192.png", "sizes": "192x192", "type": "image/png"},
            {"src": "icon-512.png", "sizes": "512x512", "type": "image/png"},
        ],
    }
    (out / "manifest.webmanifest").write_text(json.dumps(manifest, indent=1) + "\n", encoding="utf-8")
    pages = "".join(f", {a['slug']}/index.html" for a in live)
    print(f"page: index.html ({len(page.encode())} bytes){pages}, robots.txt, sitemap.xml, llms.txt, manifest.webmanifest")


main()