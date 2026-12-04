"""Read release recipes, build Cargo app bundles, and install completed release artifacts."""
import ctypes
import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import tomllib


def read_toml(path):
    with path.open("rb") as f:
        return tomllib.load(f)


def package_version(manifest):
    version = read_toml(manifest)["package"]["version"]
    if version == {"workspace": True}:
        workspace = subprocess.check_output(
            ["cargo", "locate-project", "--workspace", "--message-format", "plain",
             "--manifest-path", manifest], cwd=manifest.parent, text=True,
        ).strip()
        version = read_toml(Path(workspace))["workspace"]["package"]["version"]
    if not isinstance(version, str) or not re.fullmatch(r"[0-9][0-9a-zA-Z.+-]*", version):
        raise ValueError("invalid package.version")
    return version


def read_recipe(root, slug):
    if not re.fullmatch(r"[a-z][a-z0-9-]{0,31}", slug):
        raise ValueError("invalid recipe slug")
    root = Path(root).resolve()
    data = read_toml(root / "recipes" / f"{slug}.toml")
    mac = data["macos"]
    if "bundle_command" not in mac and not mac.get("package"):
        raise ValueError("configure macos.package or macos.bundle_command with bundle_dir")
    project = root / data["path"]
    if not isinstance(mac.get("bundle_id"), str) or not mac["bundle_id"].strip():
        raise ValueError("macos.bundle_id is required")
    version = package_version(project / mac["version_manifest"])
    return data["name"], project, mac, version


def shared_settings(project, mac):
    package = mac["package"]
    binary = mac.get("binary", package)
    for key, value in (("package", package), ("binary", binary)):
        if not isinstance(value, str) or not re.fullmatch(r"[A-Za-z0-9_][A-Za-z0-9_-]*", value):
            raise ValueError(f"invalid macos.{key}: expected a Cargo target name")
    minimum = mac.get("min_macos", "13.0")
    if not isinstance(minimum, str) or not re.fullmatch(r"[0-9]+(?:\.[0-9]+){1,2}", minimum):
        raise ValueError("macos.min_macos must be a version string such as \"13.0\"")
    if "agent" in mac and not isinstance(mac["agent"], bool):
        raise ValueError("macos.agent must be a boolean")
    usage = mac.get("usage", {})
    if not isinstance(usage, dict):
        raise ValueError("macos.usage must be a TOML table")
    for key, prompt in usage.items():
        if not re.fullmatch(r"NS[A-Za-z]+UsageDescription", key):
            raise ValueError(f"invalid macos.usage key {key!r}: expected NS…UsageDescription")
        if not isinstance(prompt, str) or not prompt.strip():
            raise ValueError(f"macos.usage.{key} must be a nonempty prompt string")

    icon = None
    if "icon" in mac:
        icon = (project / mac["icon"]).resolve()
        if not icon.is_relative_to(project.resolve()) or not icon.is_file():
            raise ValueError("macos.icon must be a file inside the app folder")
        suffix = icon.suffix.lower()
        with icon.open("rb") as f:
            header = f.read(24)
        if suffix == ".png" and header.startswith(b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR") and len(header) == 24:
            width, height = struct.unpack(">II", header[16:])
            if width != height or width < 1024:
                raise ValueError(f"macos.icon must be a square PNG of at least 1024 px; got {width}x{height}")
        elif suffix != ".icns" or not header.startswith(b"icns"):
            raise ValueError("macos.icon must be an .icns or a square PNG of at least 1024 px")
    return binary, minimum, usage, icon


def filenames(name, app):
    if any(Path(s).name != s or not s.strip() or any(c in s for c in "\r\n\0")
           for s in (name, app)) or not app.endswith(".app"):
        raise ValueError("name and macos.app must be plain filenames")


BUNDLE_DIR = "target/bundle"


def recipe(root, slug):
    name, project, mac, version = read_recipe(root, slug)
    custom = "bundle_command" in mac
    if not custom:
        shared_settings(project, mac)
    app = mac["app"] if custom else f"{name}.app"
    filenames(name, app)
    fields = [name, str(project), app, mac["bundle_id"]]
    if custom:
        fields.extend([mac["bundle_command"], mac["bundle_dir"]])
    for value in fields:
        if not isinstance(value, str) or not value.strip() or any(c in value for c in "\r\n\0"):
            raise ValueError("release recipe fields must be nonempty, single-line strings")
        print(value)
    if not custom:
        print()
        print(BUNDLE_DIR)
    for key in ("entitlements", "requirement"):
        if key not in mac:
            print()
            continue
        path = project / mac[key]
        if not path.is_file() or "\n" in str(path) or "\r" in str(path):
            raise ValueError(f"invalid {key} file: {path}")
        print(path)
    print(version)


def make_icon(source, output, scratch):
    if source.suffix.lower() == ".icns":
        shutil.copyfile(source, output)
        return
    iconset = scratch / "AppIcon.iconset"
    iconset.mkdir()
    for size in (16, 32, 128, 256, 512):
        for scale, suffix in ((1, ""), (2, "@2x")):
            pixels = str(size * scale)
            dest = iconset / f"icon_{size}x{size}{suffix}.png"
            subprocess.run(["sips", "-z", pixels, pixels, source, "--out", dest],
                           check=True, stdout=subprocess.DEVNULL)
    subprocess.run(["iconutil", "-c", "icns", iconset, "-o", output], check=True)


def bundle(root, slug):
    name, project, mac, version = read_recipe(root, slug)
    if "bundle_command" in mac:
        raise ValueError("this recipe supplies its own bundle_command")
    app_name = f"{name}.app"
    filenames(name, app_name)
    binary, minimum, usage, icon = shared_settings(project, mac)
    target = project / "target"
    output = project / BUNDLE_DIR
    if target.is_symlink() or output.is_symlink():
        raise ValueError("target and target/bundle must be directories inside the app folder")
    cargo = ["cargo", "gc"] if shutil.which("cargo-gc") else ["cargo"]
    subprocess.run([*cargo, "build", "--locked", "--release", "--package", mac["package"],
                    "--bin", binary, "--target-dir", target],
                   cwd=project, env=dict(os.environ, MACOSX_DEPLOYMENT_TARGET=minimum), check=True)
    info = {
        "CFBundleName": name, "CFBundleDisplayName": name, "CFBundleIdentifier": mac["bundle_id"],
        "CFBundleExecutable": binary, "CFBundleShortVersionString": version,
        "CFBundleVersion": re.split(r"[-+]", version, maxsplit=1)[0],
        "CFBundlePackageType": "APPL", "LSMinimumSystemVersion": minimum,
        "NSHighResolutionCapable": True, "NSPrincipalClass": "NSApplication", **usage,
    }
    if "agent" in mac:
        info["LSUIElement"] = mac["agent"]

    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output) as temporary:
        scratch = Path(temporary)
        app = scratch / app_name
        contents = app / "Contents"
        (contents / "MacOS").mkdir(parents=True)
        shutil.copy2(target / "release" / binary, contents / "MacOS" / binary)
        if icon:
            (contents / "Resources").mkdir()
            make_icon(icon, contents / "Resources/AppIcon.icns", scratch)
            info["CFBundleIconFile"] = "AppIcon.icns"
        plist = contents / "Info.plist"
        with plist.open("wb") as f:
            plistlib.dump(info, f)
        subprocess.run(["plutil", "-lint", plist], check=True)
        install_directory(app, output / app_name)
    print(output / app_name)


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
    if destination.exists():
        # A release made before the update ZIP was added has only the DMG and metadata.
        previous = {p.name for p in destination.iterdir()}
        expected = {p.name for p in staged.iterdir()}
        if destination.is_symlink() or previous not in (expected, expected - {zip_path.name}):
            sys.exit(f"mac.sh: refusing to replace unexpected release contents: {destination}")
    install_directory(staged, destination)


def install_directory(staged, destination):
    if not destination.exists():
        staged.rename(destination)
        return
    # Darwin RENAME_SWAP moves the old directory into staging for cleanup.
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.renamex_np(os.fsencode(staged), os.fsencode(destination), 2) != 0:
        raise OSError(ctypes.get_errno(), "cannot atomically replace the previous release")


try:
    if sys.argv[1] == "recipe":
        recipe(*sys.argv[2:])
    elif sys.argv[1] == "bundle":
        bundle(*sys.argv[2:])
    else:
        finish(*sys.argv[2:])
except (OSError, KeyError, ValueError, TypeError, subprocess.CalledProcessError) as error:
    sys.exit(f"mac.sh: {sys.argv[1]} failed: {error}")
