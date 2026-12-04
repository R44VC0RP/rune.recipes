"""Agent-friendly client for the standalone control engine."""

import argparse
import json
import os
import sys
from pathlib import Path

from .rpc import RemoteError, app_home, request, start_daemon


def number(low, high):
    def parse(value):
        try:
            result = float(value)
        except ValueError:
            raise argparse.ArgumentTypeError("Expected a number") from None
        if not low <= result <= high:
            raise argparse.ArgumentTypeError(f"Must be between {low} and {high}")
        return result
    return parse


def json_object(value):
    try:
        parsed = json.loads(value)
    except json.JSONDecodeError as exc:
        raise argparse.ArgumentTypeError("Expected valid JSON") from exc
    if not isinstance(parsed, dict):
        raise argparse.ArgumentTypeError("Expected a JSON object")
    return parsed


def parser():
    p = argparse.ArgumentParser(prog="glam", description="Glam lighting control — shared with the Rune app")
    p.add_argument("--home", type=Path, help="Private application data directory")
    p.add_argument("--json", action="store_true", help="Machine-readable result and errors")
    p.add_argument("--timeout", type=number(1, 3600), default=45)
    s = p.add_subparsers(dest="command", required=True)
    d = s.add_parser("daemon", help="Manage the persistent Bluetooth engine")
    d.add_argument("operation", choices=["start", "stop", "status", "run"])
    s.add_parser("snapshot")
    s.add_parser("lights")
    s.add_parser("connect")
    s.add_parser("disconnect")
    s.add_parser(
        "scan",
        help="Legacy native BLE transport scan (not the SDK provisioning scan)",
    )
    s.add_parser("mcp", help="Run the agent MCP server over stdio")
    net = s.add_parser("network", help="Create the local mesh network")
    net.add_argument("operation", choices=["create"])
    net.add_argument("--name", help="Network display name")
    dev = s.add_parser(
        "devices", help="Provision, rename and remove devices through the SDK lifecycle"
    )
    dev.add_argument(
        "operation", choices=["scan", "pair", "rename", "remove", "forget"]
    )
    dev.add_argument(
        "value",
        nargs="?",
        help="Device reference for pair; fixture id for rename/remove/forget",
    )
    dev.add_argument("--name", help="Display name for pair or rename")
    dev.add_argument(
        "--confirm",
        action="store_true",
        help="Required for pair, remove and forget; there is no default",
    )
    st = s.add_parser("status", help="Read physical fixture state")
    st.add_argument("target", nargs="?", default="all")
    imp = s.add_parser("import", help="One-time migration from the desktop app; originals are preserved")
    imp.add_argument("--database", type=Path)
    for action in ("on", "off"):
        item = s.add_parser(action)
        item.add_argument("target", nargs="?", default="all")
    item = s.add_parser("brightness")
    item.add_argument("value", type=number(0, 100))
    item.add_argument("target", nargs="?", default="all")
    item = s.add_parser("cct")
    item.add_argument("kelvin", type=number(1000, 20000))
    item.add_argument("--brightness", type=number(0, 100), required=True)
    item.add_argument("--gm", type=number(-100, 100), default=0)
    item.add_argument("target", nargs="?", default="all")
    item = s.add_parser("hsi")
    item.add_argument("hue", type=number(0, 360))
    item.add_argument("saturation", type=number(0, 100))
    item.add_argument("--brightness", type=number(0, 100), required=True)
    item.add_argument("target", nargs="?", default="all")
    item = s.add_parser("control", help="Structured control request, using user-facing units")
    item.add_argument("parameters", type=json_object)
    item = s.add_parser("collection", help="Saved groups, scenes, looks and workspaces")
    item.add_argument("kind", choices=["groups", "scenes", "presets", "quick_actions", "workspaces"])
    item.add_argument("operation", choices=["list", "put", "delete", "apply"])
    item.add_argument("value", nargs="?", help="Item JSON for put; ID for delete/apply")
    item.add_argument("--target", default="all")
    item = s.add_parser("sdk", help="Advanced device operations with exact typed SDK parameters")
    item.add_argument("operation", choices=["catalog", "call"])
    item.add_argument("method", nargs="?")
    item.add_argument("parameters", nargs="?", type=json_object, default={})
    item = s.add_parser("effects", help="List supported fixture effects")
    item.add_argument("operation", choices=["list"])
    item.add_argument("target", nargs="?", default="all")
    item = s.add_parser("settings")
    item.add_argument("values", nargs="?", type=json_object)
    item = s.add_parser(
        "firmware",
        help="Check, download, prepare or queue authentic vendor firmware updates",
    )
    item.add_argument(
        "operation", choices=["check", "download", "prepare", "update"]
    )
    item.add_argument("target", nargs="?", default="all")
    item.add_argument(
        "--component",
        choices=["ctr", "dr", "ble", "bt", "rf"],
        help="Firmware component; prepare/update accept ble, dr, ctr",
    )
    item.add_argument(
        "--components",
        help="Comma-separated components; prepare/update accept ble, dr, ctr",
    )
    item.add_argument("--language", help="Vendor language code")
    item.add_argument(
        "--fixture-id",
        action="append",
        dest="fixture_ids",
        help="Limit to a fixture id (repeatable)",
    )
    item.add_argument(
        "--confirm",
        action="store_true",
        help="Required for prepare/update; must be supplied literally",
    )
    item.add_argument(
        "--allow-reinstall",
        action="store_true",
        help="Allow installing the same version during prepare/update",
    )
    item.add_argument(
        "--allow-downgrade",
        action="store_true",
        help="Allow installing an older version during prepare/update",
    )
    item.add_argument(
        "--version", help="Expected target version for prepare/update validation"
    )
    item.add_argument(
        "--sha256", help="Expected package SHA-256 for prepare/update validation"
    )
    item = s.add_parser("jobs", help="Inspect long-running device operations")
    item.add_argument("id", nargs="?")
    job_action = item.add_mutually_exclusive_group()
    job_action.add_argument(
        "--verify",
        action="store_true",
        help="Verify expected firmware versions for this job id",
    )
    job_action.add_argument("--cancel", action="store_true", help="Request cancellation and stop remaining batch steps")
    job_action.add_argument("--wait", action="store_true", help="Wait for the result, up to --timeout seconds")
    item = s.add_parser("account", help="Manage the vendor account without exposing its session tokens")
    item.add_argument("operation", choices=["status", "import", "login", "code", "refresh", "logout"])
    item.add_argument("identity", nargs="?", help="Email or phone for login/code")
    item.add_argument("--region", type=int, choices=[1, 2, 3], help="1: Americas, 2: Europe, 3: China")
    item.add_argument("--phone", action="store_true")
    item.add_argument("--verify", action="store_true", help="Check the saved session with the vendor")
    item.add_argument("--overwrite", action="store_true", help="Explicitly replace an imported account session")
    item.add_argument("--send-code", action="store_true")
    item.add_argument("--password-stdin", action="store_true")
    item.add_argument("--code-stdin", action="store_true")
    item = s.add_parser("cloud", help="Inspect vendor cloud setups (sync write support is reported explicitly)")
    item.add_argument("operation", choices=["import-list", "inspect"])
    item.add_argument("--store-private", action="store_true", help="Keep the raw cloud snapshot in private application data")
    item = s.add_parser("request", help="Send a structured action through the same API as the UI")
    item.add_argument("action")
    item.add_argument("args", nargs="?", type=json_object, default={})
    return p


def perform(args):
    home = args.home or app_home()
    if args.command == "daemon":
        if args.operation == "start":
            return start_daemon(home)
        if args.operation == "run":
            os.environ["AMARAN_HOME"] = str(home)
            from .daemon import main
            main()
            return {"stopped": True}
        return request("shutdown" if args.operation == "stop" else "ping", home=home, timeout=3)
    # Spawning the service doesn't connect Bluetooth; only connect/status/control does.
    start_daemon(home)
    call = lambda action, values=None: request(action, values, home=home, timeout=args.timeout)
    cmd = args.command
    if cmd in {"snapshot", "connect", "disconnect", "scan"}:
        return call(cmd)
    if cmd == "lights":
        return call("snapshot")["fixtures"]
    if cmd == "network":
        values = {}
        if args.name:
            values["name"] = args.name
        return call("network.create", values)
    if cmd == "devices":
        operation = args.operation
        if operation == "scan":
            return call("devices.scan")
        if operation == "pair":
            if not args.value:
                raise ValueError("A device reference from devices scan is required")
            if not args.confirm:
                raise ValueError("Use --confirm to provision this device; there is no default")
            values = {"device_ref": args.value, "confirm": True}
            if args.name:
                values["name"] = args.name
            return call("devices.pair", values)
        if operation == "rename":
            if not args.value:
                raise ValueError("A fixture id is required")
            if not args.name:
                raise ValueError("Use --name for the new fixture name")
            return call("devices.rename", {"id": args.value, "name": args.name})
        if operation in {"remove", "forget"}:
            if not args.value:
                raise ValueError("A fixture id is required")
            if not args.confirm:
                raise ValueError(f"Use --confirm to {operation} this fixture; there is no default")
            return call(f"devices.{operation}", {"id": args.value, "confirm": True})
        raise ValueError("Unknown devices operation")
    if cmd == "effects":
        return call("effects.list", {"target": args.target})
    if cmd == "status":
        return call("status", {"target": args.target})
    if cmd == "import":
        return call("import_desktop", {"path": str(args.database)} if args.database else {})
    if cmd in {"on", "off"}:
        return call("control", {"mode": "power", "target": args.target, "on": cmd == "on"})
    if cmd == "brightness":
        return call("control", {"mode": "brightness", "target": args.target, "brightness": args.value})
    if cmd == "cct":
        return call("control", {"mode": "cct", "target": args.target, "cct": args.kelvin,
                                "brightness": args.brightness, "gm": args.gm})
    if cmd == "hsi":
        return call("control", {"mode": "hsi", "target": args.target, "hue": args.hue,
                                "saturation": args.saturation, "brightness": args.brightness})
    if cmd == "control":
        return call("control", args.parameters)
    if cmd == "collection":
        if args.operation == "list":
            return call("snapshot")[args.kind]
        if args.value is None:
            raise ValueError("An item JSON object or ID is required")
        values = {"kind": args.kind}
        if args.operation == "put":
            values["item"] = json_object(args.value)
        else:
            values.update(id=args.value, target=args.target)
        return call(f"collection.{args.operation}", values)
    if cmd == "sdk":
        if args.operation == "catalog":
            return call("sdk.catalog")
        if not args.method:
            raise ValueError("An SDK method is required")
        return call("sdk.call", {"method": args.method, "params": args.parameters})
    if cmd == "settings":
        return call("settings.set", {"values": args.values}) if args.values is not None else call("snapshot")["settings"]
    if cmd == "firmware":
        values = {"target": args.target}
        components = []
        if args.component:
            components.append(args.component)
        if args.components:
            components.extend(
                part.strip() for part in args.components.split(",") if part.strip()
            )
        if args.components:
            values["components"] = components
        elif args.component:
            values["component"] = args.component
        if args.fixture_ids:
            values["fixture_ids"] = args.fixture_ids
        if args.language and args.operation in {"check", "download"}:
            values["language"] = args.language
        if args.operation in {"prepare", "update"}:
            if not args.confirm:
                raise ValueError(
                    "Use --confirm to prepare or start a firmware update; there is no default"
                )
            values["confirm"] = True
            if args.allow_reinstall:
                values["allow_reinstall"] = True
            if args.allow_downgrade:
                values["allow_downgrade"] = True
            if args.version:
                values["version"] = args.version
            if args.sha256:
                values["sha256"] = args.sha256
        return call(f"firmware.{args.operation}", values)
    if cmd == "jobs":
        if args.wait:
            if not args.id:
                raise ValueError("A job id is required with --wait")
            return call("jobs.wait", {"id": args.id, "timeout": max(1, min(1800, args.timeout - 1))})
        if args.cancel:
            if not args.id:
                raise ValueError("A job id is required with --cancel")
            return call("jobs.cancel", {"id": args.id})
        if args.verify:
            if not args.id:
                raise ValueError("A job id is required with --verify")
            return call("jobs.verify", {"id": args.id})
        return call("jobs.get", {"id": args.id} if args.id else {})
    if cmd == "account":
        values = {}
        if args.operation == "status":
            values["verify"] = args.verify
        elif args.operation == "import":
            values["overwrite"] = args.overwrite
        elif args.operation in {"login", "code"}:
            if not args.identity:
                raise ValueError("An account email or phone number is required")
            values.update(account=args.identity, is_phone=args.phone)
            if args.region:
                values["region"] = args.region
            if args.operation == "code" and args.send_code:
                values["request"] = True
            else:
                if args.operation == "login" and not args.password_stdin:
                    raise ValueError("Use --password-stdin to supply the password")
                if args.operation == "code" and not args.code_stdin:
                    raise ValueError("Use --code-stdin to supply the verification code")
                secret = sys.stdin.readline(8193).rstrip("\r\n")
                if not secret or len(secret) > 8192:
                    raise ValueError("A non-empty credential of at most 8192 characters is required")
                values["password" if args.operation == "login" else "code"] = secret
        return call(f"account.{args.operation}", values)
    if cmd == "cloud":
        return call("cloud.import_list" if args.operation == "import-list" else "cloud.sync_pull",
                    {"store_raw": args.store_private} if args.operation == "inspect" else {})
    if cmd == "request":
        return call(args.action, args.args)
    raise ValueError("Unknown command")


def main():
    args = parser().parse_args()
    if args.command == "mcp":
        if args.home:
            os.environ["AMARAN_HOME"] = str(args.home)
        from .mcp_server import main as serve_mcp
        serve_mcp()
        return
    try:
        result = perform(args)
        if args.json:
            print(json.dumps({"ok": True, "result": result}, allow_nan=False))
        else:
            print(json.dumps(result, indent=2, ensure_ascii=False, allow_nan=False))
    except (RemoteError, OSError, ValueError, argparse.ArgumentTypeError) as exc:
        if args.json:
            print(json.dumps({"ok": False, "error": {"code": getattr(exc, "code", "client_error"),
                                                     "message": str(exc)}}))
        else:
            print(f"error: {exc}", file=sys.stderr)
        raise SystemExit(1) from None


if __name__ == "__main__":
    main()
