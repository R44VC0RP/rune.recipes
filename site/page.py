#!/usr/bin/env python3
"""Writes the static page and what goes with it from the catalog (catalog.py's JSON): index.html,
robots.txt, sitemap.xml, llms.txt and manifest.webmanifest. index.html is the whole page as plain
HTML, read before (and without) the Rune app: its body here, its head and CSS in web/index.html.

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


def app_html(app):
    e = escape
    links = []
    if app["download"]:
        links.append(f'<a class="button" href="{e(app["download"])}" aria-label="Download {e(app["name"])}">Download</a>')
    links.append(f'<a href="{e(app["source"])}"{NEW_TAB} aria-label="{e(app["name"])} source">Source</a>')
    shot = ""
    if app["shot"]:
        s = app["shot"]
        shot = f'\n<img src="{e(s["src"])}" width="{s["width"]}" height="{s["height"]}" alt="{e(s["alt"])}" loading="lazy" decoding="async">'
    return f"""<article class="app" id="{e(app["slug"])}">
<div><h2>{e(app["name"])}</h2>
<p class="meta"><span>{e(", ".join(app["platforms"]))}</span> <span>{e(app["status"])}</span></p></div>
<div><p class="tagline">{e(app["tagline"])}</p>
<p class="desc">{e(app["description"])}</p>
<p class="links">{"".join(links)}</p>{shot}</div>
</article>"""


def main():
    if len(sys.argv) != 4:
        sys.exit(__doc__)
    catalog = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
    template = Path(sys.argv[2]).read_text(encoding="utf-8")
    out = Path(sys.argv[3])
    site, apps = catalog["site"], catalog["apps"]
    url, repo = site["url"], site["repo"]
    intro = plain(site["intro"])
    description = f"{intro.rstrip('.')}: {names(apps)}."
    body = f"""<div class="page" data-rune-static>
<header class="top">
<h1>{escape(site["name"])}</h1>
<p>{linked(site["intro"])}</p>
</header>
<main>
{chr(10).join(app_html(a) for a in apps)}
</main>
<footer><a href="{escape(repo)}"{NEW_TAB}>{escape(repo.removeprefix("https://"))}</a></footer>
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
        "card_alt": f"{site['name']}: {intro} {', '.join(a['name'] for a in apps)}",
        "version": h.hexdigest()[:12],
    }
    page = template.replace("<!-- body -->", body)
    for key, value in fields.items():
        page = page.replace("{{" + key + "}}", escape(value))
    left = re.findall(r"\{\{\w+\}\}", page)
    if left:
        sys.exit(f"page: the template has unfilled {', '.join(sorted(set(left)))}")
    (out / "index.html").write_text(page, encoding="utf-8")

    (out / "robots.txt").write_text(f"User-agent: *\nAllow: /\n\nSitemap: {url}sitemap.xml\n", encoding="utf-8")
    (out / "sitemap.xml").write_text(
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n'
        f"  <url><loc>{escape(url)}</loc></url>\n"
        "</urlset>\n",
        encoding="utf-8",
    )
    llms = [f"# {site['name']}", "", f"> {intro}", "", f"The source of every app is in {repo}, each in its own folder under `apps/`.", "", "## Apps", ""]
    for a in apps:
        extra = f" Download: {a['download']}" if a["download"] else ""
        llms.append(f"- [{a['name']}]({a['source']}): {a['tagline']} {a['description']} {', '.join(a['platforms'])}. {a['status']}.{extra}")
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
    print(f"page: index.html ({len(page.encode())} bytes), robots.txt, sitemap.xml, llms.txt, manifest.webmanifest")


main()