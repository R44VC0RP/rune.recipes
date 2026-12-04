"""Read release TOML and publish the completed artifacts together. Called by mac.sh."""
import ctypes
import hashlib
import json
import os
from pathlib import Path
import re
import sys
import tomllib


def recipe(root, slug):
    root = Path(root)
    with (root / "recipes" / f"{slug}.toml").open("rb") as f:
        data = tomllib.load(f)
    mac = data["macos"]
    project = root / data["path"]
    app = mac["app"]
    name = data["name"]
    if any(Path(s).name != s or not s.strip() for s in (name, app)) or not app.endswith(".app"):
        sys.exit("mac.sh: name and macos.app must be plain filenames")
    with (project / mac["version_manifest"]).open("rb") as f:
        version = tomllib.load(f)["package"]["version"]
    if not re.fullmatch(r"[0-9][0-9a-zA-Z.+-]*", version):
        sys.exit("mac.sh: invalid package.version")
    fields = [name, str(project), app, mac["bundle_id"], mac["bundle_command"], mac["bundle_dir"]]
    for value in fields:
        if not isinstance(value, str) or not value or any(c in value for c in "\r\n\0"):
            sys.exit("mac.sh: release recipe fields must be nonempty, single-line strings")
        print(value)
    for key in ("entitlements", "requirement"):
        if key not in mac:
            print()
            continue
        path = project / mac[key]
        if not path.is_file() or "\n" in str(path) or "\r" in str(path):
            sys.exit(f"mac.sh: invalid {key} file: {path}")
        print(path)
    print(version)


def artifact(path, target):
    with path.open("rb") as f:
        sha256 = hashlib.file_digest(f, "sha256").hexdigest()
    return {"target": target, "file": path.name, "size": path.stat().st_size, "sha256": sha256}


def finish(dmg, zip_path, destination, slug, name, version, bundle_id, commit, fingerprint, team, app_id, dmg_id, channel):
    dmg, zip_path, destination = Path(dmg), Path(zip_path), Path(destination)
    staged = dmg.parent
    installer = artifact(dmg, "macos-arm64-dmg")
    files = [artifact(zip_path, "macos-arm64"), installer]
    manifest = {
        "slug": slug, "name": name, "version": version, "channel": channel, "bundle_id": bundle_id,
        "git_commit": commit, "signing_certificate_sha1": fingerprint, "team_id": team,
        "notarized": bool(app_id and dmg_id), "file": dmg.name, "size": installer["size"],
        "sha256": installer["sha256"], "files": files,
    }
    if manifest["notarized"]:
        manifest["notarization_submission_ids"] = {"app": app_id, "dmg": dmg_id}
    sums = "".join(f"{f['sha256']}  {f['file']}\n" for f in files)
    (staged / "SHA256SUMS").write_text(sums, encoding="utf-8")
    (staged / "release.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    if not destination.exists():
        staged.rename(destination)
        return
    # A release made before the update ZIP was added has only the DMG and metadata.
    previous = {p.name for p in destination.iterdir()}
    expected = {p.name for p in staged.iterdir()}
    if destination.is_symlink() or previous not in (expected, expected - {zip_path.name}):
        sys.exit(f"mac.sh: refusing to replace unexpected release contents: {destination}")
    # Darwin RENAME_SWAP replaces the entire previous release atomically on rerun.
    # The old files move into the private staging directory for the EXIT trap.
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.renamex_np(os.fsencode(staged), os.fsencode(destination), 2) != 0:
        raise OSError(ctypes.get_errno(), "cannot atomically replace the previous release")


try:
    if sys.argv[1] == "recipe":
        recipe(*sys.argv[2:])
    else:
        finish(*sys.argv[2:])
except (OSError, KeyError, ValueError, TypeError) as error:
    sys.exit(f"mac.sh: {sys.argv[1]} failed: {error}")
