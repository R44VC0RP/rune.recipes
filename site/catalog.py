#!/usr/bin/env python3
"""The catalog (recipes/*.toml) as one JSON file, the only data the page has: page.py writes the
static HTML from it and the Rune app compiles it in (RUNE_RECIPES_CATALOG). Copies each app's
screenshot beside the page as shots/<slug>.<ext>.

usage: catalog.py REPO_ROOT OUT_JSON SHOTS_DIR

An app gets a Download button when the release feed has a stable release of it with a DMG
(https://rune.recipes/release/<slug>/desktop/stable.json, written by release/publish.sh), or when
its entry carries an explicit `download` URL. The feed is read over the network: a failure other
than "no such release" stops the build, so a deploy never silently loses its buttons.
SITE_OFFLINE=1 skips the lookup.

An app's screenshot is its catalog entry's `screenshot` (a path in the app's folder) when it has
one, else the first local image its README shows, else the first image in its shots/, docs/images/
or docs/ folder. An app with none shows none.

An app with a [web] table has a live instance (site/README.md, "Giving an app a live instance"):
its still, or its light and dark stills, take the screenshot's place, and the catalog says where
its web crate is, the size its window was made at, and its note (what the live instance
simulates).

An app's entry may name the icon drawn beside its name (`icon`, one of ICONS: site/src/icons.rs
draws them); an app without one gets a plain window.
"""

import json
import os
import re
import shutil
import struct
import subprocess
import sys
import tomllib
import urllib.error
import urllib.request
from pathlib import Path

SITE = {
    "name": "rune.recipes",
    "title": "rune.recipes · Apps by Ryan Vogel, made with Rune",
    "url": "https://rune.recipes/",
    "repo": "https://github.com/R44VC0RP/rune.recipes",
    "rune": "https://github.com/anomalyco/rune",
}
# Whose shelf it is, and where else he is. His picture is site/assets/ryanvogel.jpg (square);
# the build writes the page's copy, PICTURE_SIZE pixels a side, to img/ryanvogel.jpg.
AUTHOR = {
    "name": "Ryan Vogel",
    "handle": "@ryanvogel",
    "x": "https://x.com/ryanvogel",
    "youtube": "https://youtube.com/@vogeldev",
    "site": "https://ryan.ceo",
    "github": "https://github.com/R44VC0RP",
    "picture": "img/ryanvogel.jpg",
}
PICTURE_SIZE = 128
# The header's one sentence, in his words, with [label](url) links; and the same in the third
# person, for descriptions and link previews.
INTRO = f"Apps I make with [Rune]({SITE['rune']}), a Rust UI framework with its own GPU renderer, all in [one repo]({SITE['repo']})."
ABOUT = "Apps Ryan Vogel makes with Rune, a Rust UI framework with its own GPU renderer, all in one repo."

# The drawings site/src/icons.rs (and page.py, as SVG) have, by name.
ICONS = ("waveform", "record", "branch", "light", "gimbal")

PLATFORMS = {"macos": "macOS", "ios": "iOS", "windows": "Windows", "linux": "Linux", "android": "Android", "web": "Web"}
REQUIRED = ("name", "slug", "tagline", "description", "status", "platforms", "path")
IMAGE = (".png", ".jpg", ".jpeg", ".gif")
SHOT_DIRS = ("shots", "docs/images", "docs")


def fail(message):
    sys.exit(f"catalog: {message}")


FEED = "https://rune.recipes/release"
DMG = "macos-arm64-dmg"


def published(slug):
    """The stable DMG's latest link and version when the feed has one, else None."""
    if os.environ.get("SITE_OFFLINE") == "1":
        return None
    url = f"{FEED}/{slug}/desktop/stable.json"
    try:
        request = urllib.request.Request(url, headers={"User-Agent": "rune.recipes-site-build"})
        with urllib.request.urlopen(request, timeout=20) as response:
            manifest = json.load(response)
    except urllib.error.HTTPError as error:
        if error.code == 404:
            return None
        fail(f"{url}: HTTP {error.code}")
    except (urllib.error.URLError, TimeoutError, ValueError) as error:
        fail(f"{url}: {error} (SITE_OFFLINE=1 builds without Download buttons)")
    release = manifest.get("release", {})
    if DMG not in release.get("targets", {}):
        return None
    return f"{FEED}/{slug}/desktop/stable/{DMG}", release.get("version")


def size(path):
    """An image's width and height in pixels, from its header (PNG, JPEG or GIF)."""
    data = path.read_bytes()
    if data[:8] == b"\x89PNG\r\n\x1a\n":
        return struct.unpack(">II", data[16:24])
    if data[:6] in (b"GIF87a", b"GIF89a"):
        return struct.unpack("<HH", data[6:10])
    if data[:2] == b"\xff\xd8":
        at = 2
        while at + 9 < len(data):
            marker, length = data[at + 1], struct.unpack(">H", data[at + 2 : at + 4])[0]
            if marker in (0xC0, 0xC1, 0xC2, 0xC3, 0xC5, 0xC6, 0xC7, 0xC9, 0xCA, 0xCB, 0xCD, 0xCE, 0xCF):
                h, w = struct.unpack(">HH", data[at + 5 : at + 9])
                return w, h
            at += 2 + length
    fail(f"{path}: not a PNG, JPEG or GIF whose size could be read")


def readme_images(folder):
    """(path, alt) of each local image the folder's README shows, in order."""
    readme = folder / "README.md"
    if not readme.is_file():
        return []
    text = readme.read_text(encoding="utf-8")
    found = []
    for m in re.finditer(r"!\[([^\]]*)\]\(([^)\s]+)[^)]*\)|<img\b[^>]*>", text):
        if m.group(2) is not None:
            alt, src = m.group(1), m.group(2)
        else:
            tag = m.group(0)
            src = (re.search(r'\bsrc="([^"]+)"', tag) or [None, None])[1]
            alt = (re.search(r'\balt="([^"]*)"', tag) or [None, ""])[1]
        if src and not re.match(r"[a-z]+:", src):
            found.append((folder / src, alt))
    return found


def screenshot(entry, folder):
    if "screenshot" in entry:
        path = folder / entry["screenshot"]
        if not path.is_file():
            fail(f"{entry['slug']}: screenshot {entry['screenshot']} isn't in {folder}")
        alts = {p.resolve(): a for p, a in readme_images(folder)}
        return path, alts.get(path.resolve(), "")
    for path, alt in readme_images(folder):
        if path.is_file() and path.suffix.lower() in IMAGE:
            return path, alt
    for sub in SHOT_DIRS:
        d = folder / sub
        if d.is_dir():
            for path in sorted(d.iterdir()):
                if path.is_file() and path.suffix.lower() in IMAGE:
                    return path, ""
    return None


def png_size(path):
    data = path.read_bytes()[:24]
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        fail(f"{path}: a still is a PNG")
    return struct.unpack(">II", data[16:24])


def live(entry, folder, root, shots):
    """The [web] table, checked: (live, shot) for the catalog, the stills copied into shots/."""
    web, slug = entry["web"], entry["slug"]
    known = {"crate", "size", "still", "still_light", "still_dark", "still_alt", "still_command", "note"}
    unknown = set(web) - known
    if unknown:
        fail(f"{slug}: [web] has unknown keys {', '.join(sorted(unknown))}")
    crate = folder / web.get("crate", "")
    if "crate" not in web or not (crate / "Cargo.toml").is_file() or not (crate / "Cargo.lock").is_file():
        fail(f"{slug}: [web] crate is the web crate's folder in {folder}, with its Cargo.toml and Cargo.lock")
    size = web.get("size")
    if not (isinstance(size, list) and len(size) == 2 and all(isinstance(v, int) and v > 0 for v in size)):
        fail(f"{slug}: [web] size is the window's [width, height] in points")
    note = web.get("note")
    if note is not None and not (isinstance(note, str) and note.strip()):
        fail(f"{slug}: [web] note is one sentence saying what the live instance simulates")
    pair = "still_light" in web or "still_dark" in web
    if pair == ("still" in web) or (pair and not ("still_light" in web and "still_dark" in web)):
        fail(f"{slug}: [web] has a still, or a still_light and a still_dark")
    files = {}
    for key, suffix in (("still", ""), ("still_light", ""), ("still_dark", "-dark")):
        if key not in web:
            continue
        path = folder / web[key]
        if not path.is_file():
            fail(f"{slug}: [web] {key} {web[key]} isn't in {folder}")
        w, h = png_size(path)
        if (w, h) != (size[0] * 2, size[1] * 2):
            fail(f"{slug}: [web] {key} is {w}x{h}; at 2x a {size[0]}x{size[1]} window it is {size[0] * 2}x{size[1] * 2} (its still_command makes it)")
        name = f"{slug}{suffix}.png"
        shutil.copyfile(path, shots / name)
        files[key] = f"shots/{name}"
    light = files.get("still") or files["still_light"]
    alt = web.get("still_alt") or f"{entry['name']}'s window"
    shot = {"src": light, "dark": files.get("still_dark"), "width": size[0] * 2, "height": size[1] * 2, "alt": alt}
    live = {"path": f"{slug}/", "crate": str(crate.relative_to(root)), "size": size, "note": note and note.strip()}
    return live, shot


def picture(source, out):
    """The author's picture at PICTURE_SIZE, cropped square, as a small JPEG (ImageMagick, else
    macOS's sips, which keeps the file's profiles and comes out larger)."""
    if not source.is_file():
        fail(f"no picture at {source}")
    out.parent.mkdir(parents=True, exist_ok=True)
    w, h = size(source)
    side, n = str(min(w, h)), str(PICTURE_SIZE)
    if shutil.which("magick"):
        run = ["magick", str(source), "-resize", f"{n}x{n}^", "-gravity", "center", "-extent", f"{n}x{n}", "-strip", "-quality", "80", str(out)]
    elif shutil.which("sips"):
        run = ["sips", "-s", "format", "jpeg", "-s", "formatOptions", "60", "--cropToHeightWidth", side, side, "-Z", n, str(source), "--out", str(out)]
    else:
        fail("the author's picture needs ImageMagick's magick or macOS's sips")
    if subprocess.run(run, capture_output=True).returncode != 0 or not out.is_file():
        fail(f"couldn't write {out} from {source}")


def main():
    if len(sys.argv) != 4:
        sys.exit(__doc__)
    root, out, shots = Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3])
    files = sorted((root / "recipes").glob("*.toml"))
    if not files:
        fail(f"no recipes in {root / 'recipes'}")
    shots.mkdir(parents=True, exist_ok=True)
    apps = []
    for file in files:
        entry = tomllib.loads(file.read_text(encoding="utf-8"))
        missing = [k for k in REQUIRED if not entry.get(k)]
        if missing:
            fail(f"{file.name}: missing {', '.join(missing)}")
        slug = entry["slug"]
        if not re.fullmatch(r"[a-z0-9][a-z0-9-]*", slug):
            fail(f"{file.name}: slug {slug!r} isn't lowercase letters, digits and hyphens")
        folder = root / entry["path"]
        if not folder.is_dir():
            fail(f"{file.name}: path {entry['path']} isn't a folder")
        icon = entry.get("icon")
        if icon is not None and icon not in ICONS:
            fail(f"{file.name}: icon {icon!r} isn't one of {', '.join(ICONS)} (site/src/icons.rs); without one the app gets a plain window")
        download = entry.get("download")
        if download is not None and not str(download).startswith("https://"):
            fail(f"{file.name}: download isn't an https URL")
        if download is None:
            found = published(slug)
            if found:
                download = found[0]
        app = {
            "name": entry["name"],
            "slug": slug,
            "tagline": entry["tagline"],
            "description": entry["description"],
            "icon": icon,
            # Released apps come first; the status itself isn't shown.
            "released": entry["status"] == "released",
            "platforms": [PLATFORMS.get(p, p[:1].upper() + p[1:]) for p in entry["platforms"]],
            "source": f"{SITE['repo']}/tree/main/{entry['path'].strip('/')}",
            "download": download,
            "shot": None,
            "live": None,
        }
        found = None if "web" in entry else screenshot(entry, folder)
        if "web" in entry:
            app["live"], app["shot"] = live(entry, folder, root, shots)
        if found:
            path, alt = found
            name = f"{slug}{path.suffix.lower()}"
            shutil.copyfile(path, shots / name)
            w, h = size(path)
            app["shot"] = {"src": f"shots/{name}", "width": w, "height": h, "alt": alt or f"A screenshot of {entry['name']}"}
        apps.append(app)
    # Released apps first, then by name.
    apps.sort(key=lambda a: (not a["released"], a["name"].casefold()))
    picture(Path(__file__).resolve().parent / "assets" / "ryanvogel.jpg", shots.parent / AUTHOR["picture"])
    catalog = {"site": {**SITE, "intro": INTRO, "about": ABOUT, "author": AUTHOR}, "apps": apps}
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(catalog, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    print(
        f"catalog: {len(apps)} apps, {sum(1 for a in apps if a['shot'])} with a screenshot, "
        f"{sum(1 for a in apps if a['download'])} with a download, {sum(1 for a in apps if a['live'])} live"
    )


main()