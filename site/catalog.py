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
"""

import json
import os
import re
import shutil
import struct
import sys
import tomllib
import urllib.error
import urllib.request
from pathlib import Path

SITE = {
    "name": "rune.recipes",
    "title": "rune.recipes · Apps made with Rune",
    "url": "https://rune.recipes/",
    "repo": "https://github.com/R44VC0RP/rune.recipes",
    "rune": "https://github.com/anomalyco/rune",
}
# The header's one sentence, with [label](url) links.
INTRO = f"Apps made with [Rune]({SITE['rune']}), a Rust UI framework with its own GPU renderer, all in [one repo]({SITE['repo']})."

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
            "status": entry["status"][:1].upper() + entry["status"][1:],
            "released": entry["status"] == "released",
            "platforms": [PLATFORMS.get(p, p[:1].upper() + p[1:]) for p in entry["platforms"]],
            "source": f"{SITE['repo']}/tree/main/{entry['path'].strip('/')}",
            "download": download,
            "shot": None,
        }
        found = screenshot(entry, folder)
        if found:
            path, alt = found
            name = f"{slug}{path.suffix.lower()}"
            shutil.copyfile(path, shots / name)
            w, h = size(path)
            app["shot"] = {"src": f"shots/{name}", "width": w, "height": h, "alt": alt or f"A screenshot of {entry['name']}"}
        apps.append(app)
    # Released apps first, then by name.
    apps.sort(key=lambda a: (not a["released"], a["name"].casefold()))
    catalog = {"site": {**SITE, "intro": INTRO}, "apps": apps}
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(catalog, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    print(f"catalog: {len(apps)} apps, {sum(1 for a in apps if a['shot'])} with a screenshot, {sum(1 for a in apps if a['download'])} with a download")


main()