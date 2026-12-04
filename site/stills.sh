#!/bin/sh
# Renders each live app's still from the app itself: its recipe's [web] still_command, run in the
# app's folder (a native debug build of the app, headless, so it needs a GPU). The stills are
# committed with the app, so site/build.sh never builds a native app.
#
# usage: site/stills.sh [slug ...]   (without a slug: every app with a [web] table)
set -eu
root=$(cd "$(dirname "$0")/.." && pwd -P)
python3 -I - "$root" "$@" <<'EOF'
import shutil, subprocess, sys, tomllib
from pathlib import Path

root, wanted = Path(sys.argv[1]), set(sys.argv[2:])
done = set()
for file in sorted((root / "recipes").glob("*.toml")):
    recipe = tomllib.loads(file.read_text(encoding="utf-8"))
    web, slug = recipe.get("web"), recipe["slug"]
    if not web or (wanted and slug not in wanted):
        continue
    command = web.get("still_command") or sys.exit(f"stills: {slug}: [web] has no still_command")
    # Cargo through cargo-gc where it's installed, as site/build.sh runs it.
    if shutil.which("cargo-gc") and command.startswith("cargo "):
        command = "cargo gc " + command[len("cargo "):]
    print(f"stills: {slug}: {command}", file=sys.stderr)
    subprocess.run(command, shell=True, cwd=root / recipe["path"], check=True)
    done.add(slug)
missing = wanted - done
if missing:
    sys.exit(f"stills: no [web] table for {', '.join(sorted(missing))}")
EOF