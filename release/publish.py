"""Validate and publish a desktop release. Entry point: release/publish.sh."""
from datetime import datetime, timezone
import fcntl
import filecmp
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
from urllib.parse import quote

ROOT = Path(__file__).resolve().parents[1]
BUCKET = "rune-recipes-releases"
ORIGIN = "https://rune.recipes"
MIME = {"macos-arm64": "application/zip", "macos-arm64-dmg": "application/x-apple-diskimage"}
MAX_SEQUENCE = (1 << 53) - 1


def fail(message):
    sys.exit(f"publish.sh: {message}")


def timestamp():
    return datetime.now(timezone.utc).isoformat(timespec="seconds").replace("+00:00", "Z")


def snapshot(directory, temp, app, name, version, channel, allow_unnotarized):
    info = json.loads((directory / "release.json").read_bytes())
    if (info["slug"], info["name"], info["version"]) != (app, name, version):
        fail("release.json does not match the recipe")
    if "channel" not in info:
        fail("release.json has no build channel; rebuild with release/mac.sh")
    if info["channel"] != channel:
        fail(f"built for {info['channel']}; refusing to publish {app} {version} to {channel}")
    if info["notarized"] is not True and not (info["notarized"] is False and allow_unnotarized):
        fail(f"refusing un-notarized release {app} {version}")
    filenames = {"macos-arm64": f"{name}-{version}-macos-arm64.zip", "macos-arm64-dmg": f"{name}.dmg"}
    records = info["files"]
    if not isinstance(records, list) or len(records) != len(filenames):
        fail("release.json must list the update ZIP and installer DMG")
    sums = (directory / "SHA256SUMS").read_text().splitlines()
    targets = {}
    expected_sums = []
    for item in records:
        target, filename = item["target"], item["file"]
        if filenames.get(target) != filename or target in targets:
            fail("unexpected target or filename in release.json")
        # mac.sh can replace the version directory on a rebuild. Upload only these
        # private copies, whose bytes match both independent metadata files.
        path = temp / filename
        shutil.copyfile(directory / filename, path)
        with path.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        size = path.stat().st_size
        if item["sha256"] != digest or item["size"] != size or size <= 0:
            fail(f"release.json size or SHA-256 mismatch: {filename}")
        expected_sums.append(f"{digest}  {filename}")
        targets[target] = {"url": f"/release/{app}/files/{digest}/{quote(filename, safe='')}",
                           "size": size, "sha256": digest}
    if sorted(expected_sums) != sorted(sums):
        fail("SHA256SUMS does not match the release files")
    return filenames, targets


def wrangler_error(output, token):
    output = re.sub(r"\x1b\[[0-9;]*m", "", output)
    if token:
        output = output.replace(token, "[redacted]")
    if re.search(r"\b(?:authentication (?:error|failure|failed)|unauthorized|forbidden|"
                 r"(?:invalid|expired) (?:api |access )?token|401|403|10000)\b", output, re.I):
        return "authentication failed: the Cloudflare token is expired or lacks R2 access"

    for line in output.splitlines():
        if re.search(r"\b(?:error|failed|fatal)\b|\w+Error:", line, re.I):
            # Drop credential fields (including the whole Authorization value), URLs
            # that may be signed, and unlabelled opaque tokens before shortening.
            line = re.sub(r"\b(?:authorization|bearer|basic|(?:[\w-]+[_-])?token|"
                          r"(?:api|x-auth)[_-]?key|password|secret)\b.*", "[redacted]", line, flags=re.I)
            line = re.sub(r"https?://\S+|[A-Za-z0-9_./+=-]{24,}", "[redacted]", line)
            return line.strip()[:200]
    return "no Wrangler error detail"


class Bucket:
    def __init__(self, mode, temp):
        self.mode = mode
        self.temp = temp
        self.env = dict(os.environ, CI="1", NO_COLOR="1", npm_config_offline="true",
                        WRANGLER_SEND_METRICS="false", WRANGLER_NO_SKILLS_UPDATE_PROMPTS="true",
                        WRANGLER_HIDE_BANNER="true", CLOUDFLARE_CF_FETCH_ENABLED="false")
        if mode == "--local":
            self.env.pop("CLOUDFLARE_API_TOKEN", None)
        elif not self.env.get("CLOUDFLARE_API_TOKEN"):
            fail("CLOUDFLARE_API_TOKEN is required for a remote publish")

    def run(self, action, key, *args):
        result = subprocess.run(["npx", "wrangler", "r2", "object", action, f"{BUCKET}/{key}",
                                 self.mode, *args], cwd=ROOT / "worker", env=self.env, text=True,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        if result.returncode:
            if action == "get" and "The specified key does not exist." in result.stdout:
                return False
            reason = wrangler_error(result.stdout, self.env.get("CLOUDFLARE_API_TOKEN"))
            fail(f"Wrangler {action} failed for {key} (exit {result.returncode}): {reason}")
        return True

    def get(self, key, path):
        return self.run("get", key, "--file", path)

    def json(self, key):
        path = self.temp / "read.json"
        if not self.get(key, path):
            return None
        data = json.loads(path.read_bytes())
        if not isinstance(data, dict):
            fail(f"expected a JSON object at {key}")
        return data

    def put(self, key, path, mime):
        self.run("put", key, "--file", path, "--content-type", mime)
        readback = self.temp / "readback"
        if not self.get(key, readback) or not filecmp.cmp(path, readback, shallow=False):
            fail(f"uploaded bytes failed verification: {key}")
        print(f"Wrote {key}", flush=True)

    def put_json(self, key, data):
        path = self.temp / "write.json"
        path.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
        self.put(key, path, "application/json")


def check_manifest(manifest, identity, key):
    if any(manifest.get(k) != v for k, v in identity.items()):
        fail(f"manifest identity mismatch at {key}")
    sequence = manifest["sequence"]
    if type(sequence) is not int or not 1 <= sequence <= MAX_SEQUENCE:
        fail(f"invalid sequence at {key}")


def publish(bucket, temp, app, channel, version, filenames, targets):
    channel_key = f"{app}/desktop/{channel}.json"
    index_key = f"{app}/index.json"
    identity = {"schema": 1, "app": app, "artifact": "desktop", "channel": channel}
    current = bucket.json(channel_key)
    if current is not None:
        check_manifest(current, identity, channel_key)
    index = bucket.json(index_key)
    if index is None:
        index = {"schema": 1, "app": app, "artifacts": {}}
    if index["schema"] != 1 or index["app"] != app:
        fail(f"index identity mismatch at {index_key}")
    channels = index["artifacts"].setdefault("desktop", {}).setdefault("channels", {})
    sequence = current["sequence"] if current else 0
    if channel in channels and channels[channel]["sequence"] > sequence:
        fail(f"{index_key} is ahead of {channel_key}; refusing to reuse a sequence")

    unchanged = (current is not None and current["release"]["version"] == version
                 and current["release"]["targets"] == targets)
    if not unchanged:
        sequence += 1
        if sequence > MAX_SEQUENCE:
            fail(f"sequence exhausted for {channel_key}")
        release = {"version": version, "rollout_percent": 100, "targets": targets,
                   "distributions": [{"kind": "direct"}], "revoked_versions": []}
        history_key = f"{app}/history/desktop/{channel}/{sequence}.json"
        archived = bucket.json(history_key)
        if archived is not None:
            # Resume an interruption between the history write and the channel write.
            check_manifest(archived, identity, history_key)
            if archived["sequence"] != sequence or archived["release"] != release:
                fail(f"{history_key} already exists with another release; finish that publish first")
            current = archived
        else:
            current = dict(identity, sequence=sequence, published_at=timestamp(), release=release)
        for target, filename in filenames.items():
            key = f"{app}/files/{targets[target]['sha256']}/{filename}"
            existing = temp / "existing"
            if not bucket.get(key, existing):
                bucket.put(key, temp / filename, MIME[target])
            elif not filecmp.cmp(temp / filename, existing, shallow=False):
                fail(f"immutable file differs at {key}")
        if archived is None:
            bucket.put_json(history_key, current)
        bucket.put_json(channel_key, current)

    summary = {"version": version, "sequence": sequence, "published_at": current["published_at"]}
    if channels.get(channel) != summary:
        # Also repairs a previous run interrupted after updating the manifest.
        channels[channel] = summary
        index["updated_at"] = timestamp()
        bucket.put_json(index_key, index)
        outcome = "Repaired index" if unchanged else "Published"
    else:
        outcome = "No change" if unchanged else "Published"
    print(f"{outcome} ({bucket.mode[2:]}): {app} {channel} {version}, sequence {sequence}")
    print(f"{ORIGIN}/release/{channel_key}")
    for target in targets.values():
        print(ORIGIN + target["url"])


def main(app, channel, mode, name, version):
    directory = ROOT / "dist" / "release" / app / version
    allow = mode == "--local" and os.getenv("RELEASE_ALLOW_UNNOTARIZED") == "1"
    with tempfile.TemporaryDirectory() as scratch:
        temp = Path(scratch)
        filenames, targets = snapshot(directory, temp, app, name, version, channel, allow)
        with (directory.parent / ".publish.lock").open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            publish(Bucket(mode, temp), temp, app, channel, version, filenames, targets)


if __name__ == "__main__":
    try:
        main(*sys.argv[1:])
    except (OSError, KeyError, TypeError, ValueError, AttributeError) as error:
        fail(error)
