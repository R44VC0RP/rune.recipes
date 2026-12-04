#!/usr/bin/env python3
"""Build a self-contained local macOS app without modifying the vendor install."""

import argparse
import json
import os
import plistlib
import shutil
import subprocess
import sys
from datetime import datetime
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def run(*args, **kwargs):
    subprocess.run([str(a) for a in args], check=True, **kwargs)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/release/amaran-control-app")
    parser.add_argument("--python", type=Path, default=ROOT / ".venv/bin/python")
    parser.add_argument("--vendor", type=Path, default=Path("/Applications/amaran Desktop.app"))
    parser.add_argument("--sdk", type=Path, help="Previously extracted PyMeshSDK.so (no vendor install required)")
    parser.add_argument("--catalog", type=Path, help="Updated fixture capability catalog directory")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--identity", default="Developer ID Application: Ryan Vogel (9G68SMNHEU)")
    parser.add_argument("--unsigned", action="store_true", help="Development only")
    parser.add_argument("--skip-engine-check", action="store_true",
                        help="Package without running the engine (for external signing and verification)")
    parser.add_argument("--engine-only", action="store_true", help="Package the signed CLI/engine for Bluetooth verification")
    args = parser.parse_args()
    if sys.platform != "darwin":
        parser.error("The macOS bundle must be built on macOS")
    if not args.engine_only and not args.binary.is_file():
        parser.error("Build the Rune executable with cargo build --release first")
    sdk = args.sdk or ROOT / ".runtime/vendor/PyMeshSDK.so"
    if not sdk.is_file() and args.sdk is None:
        sdk = args.vendor / "Contents/MacOS/PyMeshSDK/PyMeshSDK.so"
    if not sdk.is_file():
        parser.error("The one-time SDK extraction source is missing")
    runtime = Path(subprocess.check_output(
        [str(args.python), "-c", "import sys;print(sys.base_prefix)"], text=True).strip())
    if not (runtime / "bin/python3.11").exists():
        parser.error("The standalone SDK requires a relocatable Python 3.11 runtime")
    bundle_name = "Glam Engine" if args.engine_only else "Glam"
    output = args.output or ROOT / "dist" / datetime.now().strftime("%Y%m%d-%H%M%S") / f"{bundle_name}.app"
    if output.exists():
        parser.error("Output already exists; choose a fresh path (existing bundles are never overwritten)")
    macos = output / "Contents/MacOS"
    resources = output / "Contents/Resources"
    macos.mkdir(parents=True)
    resources.mkdir()
    if not args.engine_only:
        shutil.copy2(args.binary, macos / "glam-app")
    shutil.copytree(runtime, resources / "runtime", symlinks=True,
                    ignore=shutil.ignore_patterns("__pycache__", "*.pyc"))
    run("install_name_tool", "-id", "@rpath/libpython3.11.dylib",
        resources / "runtime/lib/libpython3.11.dylib")
    backend = resources / "backend"
    # Install into the fresh bundle only; nothing touches the developer's global Python.
    run("uv", "pip", "install", "--python", args.python, "--target", backend, ROOT,
        cwd=ROOT)
    # uv may reuse a same-version local wheel; the app must contain this exact
    # working tree, not stale Python code cached during an earlier build.
    shutil.rmtree(backend / "amaran_cli")
    shutil.copytree(ROOT / "src/amaran_cli", backend / "amaran_cli",
                    ignore=shutil.ignore_patterns("__pycache__", "*.pyc"))
    (resources / "vendor").mkdir()
    shutil.copy2(sdk, resources / "vendor/PyMeshSDK.so")
    catalog = resources / "catalog"
    catalog.mkdir()
    catalog_source = args.catalog or Path.home() / "Library/Application Support/amaran Desktop/config"
    if not (catalog_source / "fixture_config.json").is_file():
        catalog_source = ROOT / ".runtime/catalog"
        if not (catalog_source / "fixture_config.json").is_file():
            catalog_source = args.vendor / "Contents/Resources/config"
    for name in ("fixture_config.json", "product.json", "source_types.json"):
        source = catalog_source / name
        if not source.is_file():
            source = args.vendor / "Contents/Resources/config" / name
        if source.is_file():
            shutil.copy2(source, catalog / name)
    metadata = {"source_app": "amaran Desktop", "source_version": None, "catalog_schema": 1}
    if (catalog_source / "metadata.json").is_file():
        metadata.update(json.loads((catalog_source / "metadata.json").read_text()))
    elif (args.vendor / "Contents/Info.plist").is_file():
        with (args.vendor / "Contents/Info.plist").open("rb") as f:
            metadata["source_version"] = plistlib.load(f).get("CFBundleShortVersionString")
    (catalog / "metadata.json").write_text(json.dumps(metadata))
    run(args.python, ROOT / "scripts/make-icon.py", resources / "AppIcon.icns")
    info = {
        "CFBundleName": bundle_name,
        "CFBundleDisplayName": bundle_name,
        "CFBundleIdentifier": "dev.vogel.glam.engine" if args.engine_only else "dev.vogel.glam",
        "CFBundleExecutable": "amaran-engine" if args.engine_only else "glam-app",
        "CFBundlePackageType": "APPL",
        "CFBundleIconFile": "AppIcon.icns",
        "CFBundleShortVersionString": "0.2.0",
        "CFBundleVersion": "2",
        "LSMinimumSystemVersion": "12.0",
        "NSHighResolutionCapable": True,
        "NSBluetoothAlwaysUsageDescription": "Connect directly to your amaran and Aputure lights.",
        "NSCameraUsageDescription": "Preview your lighting through a camera in Live View.",
        "NSMicrophoneUsageDescription": "Use audio when previewing a selected capture device.",
        "NSPrincipalClass": "NSApplication",
    }
    if args.engine_only:
        info["LSUIElement"] = True
    with (output / "Contents/Info.plist").open("wb") as f:
        plistlib.dump(info, f)
    gui_sign_options = []
    if not args.engine_only:
        entitlements = resources / "gui-entitlements.plist"
        shutil.copyfile(ROOT / "desktop/Glam.entitlements", entitlements)
        gui_sign_options = ["--entitlements", entitlements]
    # TCC requires the executable that reaches CoreBluetooth to have a usage
    # description. A bare standalone Python subprocess otherwise aborts, even
    # when its parent window has the right Info.plist.
    engine_info = dict(info, CFBundleIdentifier="dev.vogel.glam.engine",
                       CFBundleExecutable="amaran-engine")
    engine_plist = resources / "engine-info.plist"
    with engine_plist.open("wb") as f:
        plistlib.dump(engine_info, f)
    run("clang", "-O2", ROOT / "scripts/engine-launcher.c", "-I", runtime / "include/python3.11",
        "-L", resources / "runtime/lib", "-lpython3.11",
        "-framework", "Security", "-framework", "CoreFoundation",
        "-Wno-deprecated-declarations",
        "-Wl,-rpath,@executable_path/../Resources/runtime/lib",
        "-Wl,-exported_symbol,_amaran_ephemeral_key_hook_ready",
        f"-Wl,-sectcreate,__TEXT,__info_plist,{engine_plist}", "-o", macos / "amaran-engine")
    helper = None
    if not args.engine_only:
        helper = output / "Contents/Helpers/Glam Engine.app"
        helper_macos = helper / "Contents/MacOS"
        helper_macos.mkdir(parents=True)
        shutil.copy2(macos / "amaran-engine", helper_macos / "amaran-engine")
        run("install_name_tool", "-rpath", "@executable_path/../Resources/runtime/lib",
            "@executable_path/../../../../Resources/runtime/lib", helper_macos / "amaran-engine")
        helper_info = dict(engine_info, CFBundleName="Glam Engine",
                          CFBundleDisplayName="Glam Engine", LSUIElement=True)
        helper_info.pop("CFBundleIconFile", None)
        with (helper / "Contents/Info.plist").open("wb") as f:
            plistlib.dump(helper_info, f)
    # The bundled CLI uses the same interpreter, code, socket and data as the app.
    (macos / "glam").symlink_to("amaran-engine")
    (macos / "glam-mcp").symlink_to("amaran-engine")
    # Transitional aliases from the pre-Glam bundle.
    (macos / "amaran-control").symlink_to("amaran-engine")
    (macos / "amaran-mcp").symlink_to("amaran-engine")
    if not args.unsigned:
        # Sign leaf Mach-O files before the parent, including Python extensions and dylibs.
        leaves = []
        for path in output.rglob("*"):
            if path.is_symlink() or not path.is_file():
                continue
            with path.open("rb") as stream:
                magic = stream.read(4)
            if magic in (b"\xcf\xfa\xed\xfe", b"\xce\xfa\xed\xfe", b"\xca\xfe\xba\xbe", b"\xca\xfe\xba\xbf"):
                leaves.append(path)
        main_binary = macos / info["CFBundleExecutable"]
        for path in sorted((p for p in leaves if p != main_binary), key=lambda p: len(p.parts), reverse=True):
            run("codesign", "--force", "--sign", args.identity, "--options", "runtime", "--timestamp", path)
        if helper:
            run("codesign", "--force", "--sign", args.identity, "--options", "runtime", "--timestamp", helper)
        run("codesign", "--force", "--sign", args.identity, "--options", "runtime", "--timestamp", *gui_sign_options, main_binary)
        run("codesign", "--force", "--sign", args.identity, "--options", "runtime", "--timestamp", *gui_sign_options, output)
        run("codesign", "--verify", "--deep", "--strict", output)
    # Verify relocation using the bundled runtime, without opening the UI or Bluetooth.
    if not args.skip_engine_check:
        env = dict(os.environ, PYTHONPATH=str(backend), AMARAN_SDK_PATH=str(resources / "vendor/PyMeshSDK.so"))
        run(macos / "amaran-engine", "-c",
            "import sys;assert sys.dont_write_bytecode;import amaran_cli,bleak,cryptography,websockets;print('Bundled runtime imports OK; bundle writes disabled')", env=env)
    if not args.unsigned:
        run("codesign", "--verify", "--deep", "--strict", output)
    print(json.dumps({"bundle": str(output.resolve()), "signed": not args.unsigned,
                      "notarized": False, "vendor_app_runtime_dependency": False}))


if __name__ == "__main__":
    main()
