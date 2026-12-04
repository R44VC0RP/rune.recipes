#!/bin/bash
# release/ship.sh <slug> [stable|dev] — notarize and publish; stable also rebuilds and deploys the site.
# Default channel: stable. Requires macOS, Python 3.11+, and the app's Developer ID signing identity.
# If any notary variable is missing, fill unset credentials from RUNE_RECIPES_ENV
# (default ~/.config/rune.recipes/release.env). Use literal KEY=VALUE lines, no quotes or
# shell syntax; blank lines and # comments are allowed. Own the file and chmod it 600.
# Keys: APPLE_NOTARY_KEY (.p8 path, may begin with ~/ or $HOME/), APPLE_NOTARY_KEY_ID,
# APPLE_NOTARY_ISSUER_ID, CLOUDFLARE_API_TOKEN. An explicit environment value takes priority.
# Without an explicit token, refresh cf's default profile before preflight, publish and deploy.
# RELEASE_NO_CF_FALLBACK=1 requires an explicit token. Wrangler's own login is never used.
# RELEASE_SIGN_IDENTITY overrides the signing identity. RELEASE_ALLOW_DIRTY=1 skips only
# the Git check; RELEASE_SKIP_SITE=1 skips the stable site refresh. RELEASE_DRY_RUN=1
# checks credentials, recipe, Git state, identity and account, installs missing worker
# dependencies with npm ci, then prints the release commands without running them.
set +x
set -eu
root=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
cd "$root"
exec python3 -I - "$@" <<'PY'
import fcntl
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import sys

ROOT = Path.cwd()
WORKER = ROOT / "worker"
NOTARY = ("APPLE_NOTARY_KEY", "APPLE_NOTARY_KEY_ID", "APPLE_NOTARY_ISSUER_ID")
TOKEN = "CLOUDFLARE_API_TOKEN"
KEYS = (*NOTARY, TOKEN)
# Pass each child only the credentials it needs, including npm and the site build.
base = {k: v for k, v in os.environ.items() if k not in KEYS}


def fail(message):
    sys.exit(f"ship.sh: {message}")


def load_credentials():
    values = {key: os.environ.get(key, "") for key in KEYS}
    if not all(values[key] for key in NOTARY):
        path = Path(os.getenv("RUNE_RECIPES_ENV", Path.home() / ".config/rune.recipes/release.env"))
        private_file = ('release.env must be a private regular file owned by you; '
                        'use chown "$(id -un)" and chmod 600 on the file')
        try:
            fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK)
        except PermissionError:
            fail(private_file)
        except OSError:
            fail("cannot open release.env; set the three APPLE_NOTARY_* variables or configure RUNE_RECIPES_ENV")
        with os.fdopen(fd, encoding="utf-8") as env_file:
            info = os.fstat(env_file.fileno())
            if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077):
                fail(private_file)
            for number, line in enumerate(env_file, 1):
                line = line.rstrip("\n")
                if not line.strip() or line.lstrip().startswith("#"):
                    continue
                key, sep, value = line.partition("=")
                if not sep or key not in KEYS or "\0" in value:
                    fail(f"unknown key or invalid KEY=VALUE at release.env line {number}")
                if not values[key]:
                    values[key] = value
    missing = [key for key in NOTARY if not values[key]]
    if missing:
        fail("missing credentials: " + ", ".join(missing))
    key_path = values["APPLE_NOTARY_KEY"]
    for prefix in ("~", "$HOME"):
        if key_path == prefix or key_path.startswith(prefix + "/"):
            key_path = str(Path.home()) + key_path[len(prefix):]
            break
    if not Path(key_path).is_file() or not os.access(key_path, os.R_OK):
        fail("APPLE_NOTARY_KEY must name a readable .p8 file")
    values["APPLE_NOTARY_KEY"] = str(Path(key_path).absolute())
    return values


def cloud_env(account, token):
    if not token:
        if os.getenv("RELEASE_NO_CF_FALLBACK") == "1":
            fail("CLOUDFLARE_API_TOKEN is missing and cf fallback is disabled; refusing Wrangler's saved login")
        result = subprocess.run(["cf", "auth", "whoami", "--profile", "default"], cwd=Path.home(),
                                env=base, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        if result.returncode:
            fail("could not refresh cf's default profile; refusing Wrangler's saved login")
        try:
            profile = Path.home() / "Library/Preferences/cloudflare/config/default.json"
            token = json.loads(profile.read_bytes())["oauth_token"]
            if not isinstance(token, str) or not token.strip() or "\0" in token:
                raise ValueError
        except (OSError, ValueError, KeyError, TypeError):
            fail("no usable OAuth token in cf's default profile; refusing Wrangler's saved login")
    return dict(base, CLOUDFLARE_API_TOKEN=token, CLOUDFLARE_ACCOUNT_ID=account)


def preflight(slug, creds):
    recipe = Path("recipes") / f"{slug}.toml"
    if not recipe.is_file():
        fail(f"unknown recipe: {slug}")
    metadata = subprocess.run([sys.executable, "-I", "release/mac-metadata.py", "recipe", ROOT, slug],
                              env=base, capture_output=True, text=True)
    if metadata.returncode:
        fail(f"{recipe} has no usable [macos] build: {metadata.stderr.strip()}")
    project = Path(metadata.stdout.splitlines()[1]).resolve().relative_to(ROOT)
    if os.getenv("RELEASE_ALLOW_DIRTY") == "1":
        print("Skipping Git cleanliness check (RELEASE_ALLOW_DIRTY=1).", flush=True)
    else:
        status = subprocess.check_output(["git", "--literal-pathspecs", "status", "--porcelain",
                                          "--untracked-files=all", "--", project, recipe, "release/"],
                                         env=base, text=True)
        if status:
            fail("uncommitted release inputs:\n" + status.rstrip())

    identity = os.getenv("RELEASE_SIGN_IDENTITY") or "Developer ID Application: Ryan Vogel (9G68SMNHEU)"
    identities = subprocess.check_output(["security", "find-identity", "-v", "-p", "codesigning"],
                                         env=base, text=True)
    certificates = re.findall(r'^\s*\d+\)\s+([0-9A-Fa-f]{40})\s+"([^"]+)"', identities, re.M)
    if not any(identity == name or identity.upper() == sha.upper() for sha, name in certificates):
        fail("requested Developer ID signing identity not found in the keychain")

    if not (WORKER / "node_modules").is_dir():
        subprocess.run(["npm", "ci"], cwd=WORKER, env=base, check=True)
    # Read the actual JSONC file (including comments/trailing commas), not a Wrangler
    # profile or inherited account. TypeScript is already a pinned Worker dependency.
    read_account = """const ts = require('typescript');
const {config, error} = ts.readConfigFile('wrangler.jsonc', ts.sys.readFile);
if (error || !/^[0-9a-f]{32}$/.test(config?.account_id)) process.exit(1);
process.stdout.write(config.account_id);"""
    account = subprocess.check_output(["node", "-e", read_account], cwd=WORKER, env=base, text=True)
    check = subprocess.run(["npx", "wrangler", "whoami", "--json"], cwd=WORKER,
                           env=cloud_env(account, creds[TOKEN]), capture_output=True, text=True)
    if check.returncode:
        fail("Wrangler could not verify the supplied Cloudflare token")
    try:
        who = json.loads(check.stdout)
    except ValueError:
        fail("Wrangler's account check did not return valid JSON")
    if (who.get("loggedIn") is not True or who.get("authType") not in ("User API Token", "Account API Token")
            or not any(row.get("id") == account for row in who.get("accounts", []))):
        fail("Wrangler did not list the pinned account using the supplied token")
    print(f"Preflight passed: {slug}, signing identity available, Cloudflare account {account}.", flush=True)
    return account


def ship():
    args = sys.argv[1:]
    if (not 1 <= len(args) <= 2 or not re.fullmatch(r"[a-z][a-z0-9-]{0,31}", args[0])
            or (len(args) == 2 and args[1] not in ("stable", "dev"))):
        fail("usage: release/ship.sh <slug> [stable|dev]")
    slug, channel = args[0], args[1] if len(args) == 2 else "stable"
    creds = load_credentials()
    account = preflight(slug, creds)
    build = ["release/mac.sh", slug, channel]
    publish = ["release/publish.sh", slug, channel]
    refresh = channel == "stable" and os.getenv("RELEASE_SKIP_SITE") != "1"
    if os.getenv("RELEASE_DRY_RUN") == "1":
        print("Dry run; would run:\n" + " ".join(build) + "\n" + " ".join(publish))
        if refresh:
            print("site/build.sh\n(cd worker && npx wrangler deploy)")
        return

    # A second ship from this checkout must not replace our build before publication
    # or race site/build.sh for its shared site/dist directory.
    dist = ROOT / "dist/release"
    dist.mkdir(parents=True, exist_ok=True)
    with (dist / ".ship.lock").open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            fail("another ship is running from this checkout")
        signing = dict(base, **{key: creds[key] for key in NOTARY}, RELEASE_SKIP_NOTARIZE="0")
        subprocess.run(build, env=signing, check=True)
        result = subprocess.run(publish, env=dict(cloud_env(account, creds[TOKEN]), RELEASE_ALLOW_UNNOTARIZED="0"),
                                stdout=subprocess.PIPE, text=True)
        if result.returncode:
            print(result.stdout, end="")
            fail("feed publication failed")
        try:
            if refresh:
                subprocess.run(["site/build.sh"], env=base, check=True)
                subprocess.run(["npx", "wrangler", "deploy"], cwd=WORKER, env=cloud_env(account, creds[TOKEN]), check=True)
        finally:
            # Show the publisher's content-addressed URLs even if the site refresh fails.
            print(result.stdout, end="", flush=True)
    if channel == "stable":
        print("https://rune.recipes/")


try:
    ship()
except subprocess.CalledProcessError as error:
    fail(f"{Path(error.cmd[0]).name} failed (exit {error.returncode})")
except (OSError, ValueError) as error:
    # Credential file contents and tool responses must never be included in diagnostics.
    fail(f"preflight input or command unavailable ({type(error).__name__})")
PY
