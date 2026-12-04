"""Standalone bridge to the vendor PyMeshSDK extension.

The bridge never loads the vendor library in the engine process.  It launches
`sdk_worker.py` under a Python 3.11 interpreter with a private copy of
PyMeshSDK (AMARAN_SDK_PATH).  AMARAN_PYTHON/AMARAN_SDK_PYTHON may name the
bundled Contents/MacOS/amaran-engine launcher, which is used at its real path
so its Info.plist and Bluetooth usage description remain in force.  A plain
Python gets a private CoreFoundation home and a uniquely named symlink for a
dedicated NSUserDefaults domain.  The original application bundle and its
preferences are never used at runtime.

The native transport must be disconnected before start(); stop() refuses while
a firmware operation is active unless force=True.  Every successful call
returns the SDK's initial acceptance separately from any terminal callback
result; send commands never claim a physical light change without a readback.
"""

from __future__ import annotations

import asyncio
import contextlib
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

from .mesh import MAX_SEQUENCE, MeshStateError, MeshStateStore, network_id_from_net_key
from .sdk_catalog import catalog as _catalog
from .sdk_catalog import method as _catalog_method

MAX_FRAME = 4 * 1024 * 1024
OTA_METHODS = {"firmwareUpdate", "updateOtaBle"}
# These are intentionally not serialized behind an in-flight OTA request:
# the worker starts the OTA and returns to its command loop while the terminal
# callback is pending, so a cancel command is processed immediately.
CONCURRENT_DURING_FIRMWARE = frozenset({"firmwareUpdateStop", "stopUpdateOtaBle"})
WORKER_NAME = "amaran-sdk-python3.11"
SDK_STARTUP_RESERVE = 4_096
SDK_OTA_RESERVE = 100_000
_NORMAL_MAX_TIMEOUT = 120.0
_OTA_MAX_TIMEOUT = 1800.0


class SDKError(ValueError):
    """A bridge error with a stable wire code."""

    def __init__(self, code: str, message: str):
        self.code = code
        super().__init__(message)


def _scrub(value: Any) -> str:
    text = str(value)
    text = re.sub(r"(?i)\b[0-9a-f]{32,}\b", "<redacted>", text)
    text = re.sub(r"(?i)\b(?:[0-9a-f]{2}[:-]){5}[0-9a-f]{2}\b", "<redacted>", text)
    return text[:800]


def _candidate_sdk_paths(home: Path) -> list[Path]:
    candidates: list[Path] = []
    configured = os.environ.get("AMARAN_SDK_PATH", "").strip()
    if configured:
        path = Path(configured).expanduser()
        candidates.append(path / "PyMeshSDK.so" if path.is_dir() else path)
    candidates.extend([
        home / "runtime" / "vendor" / "PyMeshSDK.so",
        home / "runtime" / "PyMeshSDK" / "PyMeshSDK.so",
        home / "runtime" / "PyMeshSDK.so",
        Path(__file__).resolve().parent / "vendor" / "PyMeshSDK.so",
        Path(__file__).resolve().parents[2] / ".runtime" / "vendor" / "PyMeshSDK.so",
    ])
    return candidates


def resolve_sdk_path(home: Path) -> Path:
    configured = os.environ.get("AMARAN_SDK_PATH", "").strip()
    if configured:
        path = Path(configured).expanduser()
        candidate = path / "PyMeshSDK.so" if path.is_dir() else path
        try:
            if candidate.is_file():
                return candidate.resolve()
        except OSError:
            pass
        raise SDKError("sdk_missing", "AMARAN_SDK_PATH does not point to a readable PyMeshSDK.so")
    for candidate in _candidate_sdk_paths(home):
        try:
            if candidate.is_file():
                return candidate.resolve()
        except OSError:
            continue
    raise SDKError(
        "sdk_missing",
        "The private PyMeshSDK copy is missing; run the packaging extraction step and set AMARAN_SDK_PATH if needed",
    )


def _is_python311(path: Path) -> bool:
    if not path.is_file() or not os.access(path, os.X_OK):
        return False
    try:
        result = subprocess.run(
            [str(path), "-c", "import sys; raise SystemExit(0 if sys.version_info[:2] == (3, 11) else 1)"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=8,
            check=False,
        )
        return result.returncode == 0
    except (OSError, subprocess.SubprocessError):
        return False


def is_bundled_engine(path: Path) -> bool:
    text = str(path)
    return ".app/Contents/" in text or path.name in ("amaran-engine", "Amaran Engine")


def resolve_python(home: Path) -> Path:
    explicit: list[Path] = []
    for variable in ("AMARAN_SDK_PYTHON", "AMARAN_PYTHON"):
        configured = os.environ.get(variable, "").strip()
        if configured:
            path = Path(configured).expanduser()
            try:
                path = path.absolute()
            except OSError:
                pass
            if not path.is_file() or not os.access(path, os.X_OK):
                raise SDKError(
                    "python_invalid",
                    f"{variable} does not point to an executable file",
                )
            if not is_bundled_engine(path) and not _is_python311(path):
                raise SDKError(
                    "python_invalid",
                    f"{variable} must point to an executable Python 3.11 or the bundled engine (preferred for Bluetooth TCC)",
                )
            explicit.append(path)
    if explicit:
        return explicit[0]
    candidates: list[Path] = []
    candidates.extend([
        Path.home() / ".local" / "share" / "uv" / "python" / "cpython-3.11-macos-aarch64-none" / "bin" / "python3.11",
        Path(sys.executable),
        Path(shutil.which("python3.11") or ""),
        Path("/opt/homebrew/bin/python3.11"),
        Path("/usr/local/bin/python3.11"),
    ])
    for candidate in candidates:
        if not str(candidate) or str(candidate) == ".":
            continue
        try:
            candidate = candidate.resolve()
        except OSError:
            continue
        if _is_python311(candidate):
            return candidate
    raise SDKError(
        "python_missing",
        "A Python 3.11 interpreter is required for the vendor SDK; set AMARAN_SDK_PYTHON to one",
    )



def _net_key_bytes(config: dict[str, Any]) -> bytes:
    value = config.get("netKey") or config.get("net_key")
    if not isinstance(value, str):
        raise SDKError("invalid_argument", "A 16-byte netKey is required for shared sequence state")
    text = value.strip().lower().replace(":", "").replace("-", "").replace(" ", "")
    if len(text) != 32:
        raise SDKError("invalid_argument", "netKey must be 16 bytes of hex")
    try:
        return bytes.fromhex(text)
    except ValueError as exc:
        raise SDKError("invalid_argument", "netKey must be 16 bytes of hex") from exc


def _sdk_ledger_fingerprint(net_key_hex: str) -> str:
    return hashlib.sha256(("amaran-sdk-sequence:" + net_key_hex.lower()).encode("utf-8")).hexdigest()[:16]


def _read_sdk_ledger_floor(home: Path, net_key_hex: str) -> int:
    """Read the old SDK-only ledger so migration never lowers its high-water."""
    path = home / "runtime" / "sdk_sequence.json"
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return 0
    if not isinstance(data, dict) or data.get("mesh") != _sdk_ledger_fingerprint(net_key_hex):
        return 0
    value = data.get("sequenceNumber")
    if isinstance(value, bool) or not isinstance(value, int) or not 0 <= value <= MAX_SEQUENCE + 1:
        return 0
    return value


def _fixture_addresses(config: dict[str, Any]) -> list[int]:
    addresses: list[int] = []
    lights = config.get("lights")
    if not isinstance(lights, list):
        return addresses
    for light in lights:
        if not isinstance(light, dict):
            continue
        address = light.get("address")
        if isinstance(address, int) and not isinstance(address, bool) and 2 <= address <= 0x7FFF:
            addresses.append(address)
    return addresses


def _make_shared_state_store(home: Path, config: dict[str, Any]) -> MeshStateStore:
    net_key = _net_key_bytes(config)
    try:
        return MeshStateStore(
            home,
            fixture_addresses=_fixture_addresses(config),
            network_id=network_id_from_net_key(net_key),
            source_address=1,
        )
    except MeshStateError as exc:
        raise SDKError("state_error", str(exc)) from exc


def _sequence_reserve_count(method: str, entry: dict[str, Any]) -> int:
    if method in OTA_METHODS:
        return SDK_OTA_RESERVE
    if method in ("provisionDevice", "fastProvisionDevice"):
        return 256
    if method in ("connectProvisionDevice", "reConnectMeshNetwork", "disconnectNetwork"):
        return 32
    if method in ("resetNode", "factoryReset"):
        return 32
    if method in ("addNodeToGroup", "removeNodeToGroup"):
        return 16
    if method == "scanUnprovisionedDevice":
        return 8
    if method in ("firmwareUpdateStop", "stopUpdateOtaBle"):
        # Cancellation must not jump the SDK sequence while the OTA is live;
        # the stop call uses the OTA's current sequence safely.
        return 0
    if method in ("getMenuInfoByHexCmd", "isBLEInit", "setLogLevel", "setDumpPath",
                  "bleReset", "stopScan", "init", "exit",
                  "set_proxy_connected_callback", "set_proxy_disconnected_callback"):
        return 0
    if method.startswith("send") or method.startswith("get") or method == "setFanSpeed":
        return 16
    return 16


class SDKBridge:
    """Async bridge around one isolated sdk_worker.py process."""

    def __init__(self, home: Path, config: dict[str, Any] | None = None):
        self.home = Path(home).expanduser().resolve()
        self.config = dict(config or {})
        self._runtime = self.home / "runtime"
        self._config_path = self._runtime / "sdk_mesh_config.json"
        self._proc: asyncio.subprocess.Process | None = None
        self._stdin_lock = asyncio.Lock()
        self._pending: dict[int, tuple[asyncio.Future[dict[str, Any]], str | None, float]] = {}
        self._seq = 0
        self._reader_tasks: list[asyncio.Task[Any]] = []
        self._stderr_task: asyncio.Task[Any] | None = None
        self._ready = asyncio.Event()
        self._fatal: str | None = None
        self._stopping = False
        self._closed = False
        self._ota_active = False
        self._proxy_attempt_at = 0.0
        self._state_store: MeshStateStore | None = None
        self._net_key_hex = ""
        self._shared_iv = 0
        self._stderr_tail = ""
        self._progress: dict[str, Any] = {
            "active": False, "method": None, "percent": None, "stage": None,
            "accepted": None, "completed": None, "success": None, "message": None,
            "updated_at": None,
        }
        self._state: dict[str, Any] = {
            "backend": "sdk",
            "state": "stopped",
            "error": None,
            "initialized": None,
            "initCallback": None,
            "worker": None,
            "proxy": None,
        }

    # ------------------------------------------------------------------
    # public surface
    # ------------------------------------------------------------------
    @staticmethod
    def catalog() -> dict[str, Any]:
        return _catalog()

    @property
    def progress(self) -> dict[str, Any]:
        """Latest safe progress snapshot (firmware percent, state, result)."""
        return dict(self._progress)

    @property
    def state(self) -> dict[str, Any]:
        return dict(self._state)

    @property
    def private_config_path(self) -> str | None:
        """Path to the 0600 private config updated after provisioning."""
        try:
            return str(self._config_path) if self._config_path.is_file() else None
        except OSError:
            return None

    @property
    def running(self) -> bool:
        return self._proc is not None and self._proc.returncode is None

    async def start(self) -> dict[str, Any]:
        if self.running:
            return dict(self._state)
        self._closed = False
        self._fatal = None
        self._ready = asyncio.Event()
        self._state = {
            "backend": "sdk",
            "state": "starting",
            "error": None,
            "initialized": None,
            "initCallback": None,
            "worker": None,
            "proxy": None,
        }
        self._prepare_directories()
        sdk_path = resolve_sdk_path(self.home)
        python = resolve_python(self.home)
        if sys.platform == "darwin" and not is_bundled_engine(python):
            raise SDKError(
                "python_unbundled",
                "Bluetooth SDK start requires the signed bundled engine via AMARAN_PYTHON; refusing a bare Python interpreter",
            )
        launcher = self._make_launcher(python)
        env = self._worker_env(sdk_path)
        worker_path = Path(__file__).resolve().with_name("sdk_worker.py")
        if not worker_path.is_file():
            raise SDKError("worker_missing", "The SDK worker file is missing")
        net_key_hex = _net_key_bytes(self.config).hex()
        self._net_key_hex = net_key_hex
        state_store = _make_shared_state_store(self.home, self.config)
        ledger_floor = _read_sdk_ledger_floor(self.home, net_key_hex)
        try:
            startup_start, startup_end = state_store.reserve_block(
                SDK_STARTUP_RESERVE, minimum=ledger_floor
            )
        except MeshStateError as exc:
            raise SDKError("state_error", str(exc)) from exc
        shared_iv = max(
            int(self.config.get("ivIndex") or 0) if not isinstance(self.config.get("ivIndex"), bool) else 0,
            state_store.iv_index,
        )
        if shared_iv > state_store.iv_index:
            try:
                state_store.set_iv_index(shared_iv)
            except MeshStateError as exc:
                raise SDKError("state_error", str(exc)) from exc
        self._state_store = state_store
        self._shared_iv = shared_iv
        init_config = dict(self.config)
        init_config["sequenceStart"] = startup_start
        init_config["sequenceEnd"] = startup_end
        init_config["ivIndex"] = shared_iv
        try:
            self._proc = await asyncio.create_subprocess_exec(
                str(launcher),
                str(worker_path),
                stdin=asyncio.subprocess.PIPE,
                stdout=asyncio.subprocess.PIPE,
                stderr=asyncio.subprocess.PIPE,
                cwd=str(self._runtime),
                env=env,
                limit=MAX_FRAME,
                start_new_session=True,
            )
        except OSError as exc:
            self._state_store = None
            raise SDKError("worker_start", "Could not start the SDK worker: " + _scrub(exc))
        self._reader_tasks = [
            asyncio.create_task(self._read_stdout()),
            asyncio.create_task(self._drain_stderr()),
        ]
        try:
            await asyncio.wait_for(self._ready.wait(), timeout=12)
            if self._fatal:
                raise SDKError("worker_start", self._fatal)
            result = await self._request({"op": "init", "config": init_config}, timeout=30)
        except BaseException:
            await self._shutdown(force=True)
            if self._state_store is not None:
                try:
                    self._advance_shared_from_ledger()
                except SDKError:
                    pass
            self._state_store = None
            self._state["state"] = "error"
            raise
        safe_result = result if isinstance(result, dict) else {}
        connected = False
        connect_error: str | None = None
        lights = self.config.get("lights") if isinstance(self.config.get("lights"), list) else []
        if lights and self.config.get("autoConnect", True) is not False:
            try:
                await self._connect_known_proxy()
                connected = True
            except Exception as exc:
                connect_error = _scrub(exc)
        self._state = {
            "backend": "sdk",
            "state": "sdk_ready",
            "error": None,
            "initialized": safe_result.get("initialized"),
            "initCallback": safe_result.get("initCallback"),
            "worker": safe_result,
            "proxy": self._state.get("proxy"),
            "connected": connected,
            "connect_error": connect_error,
            "autoConnect": self.config.get("autoConnect", True) is not False,
        }
        return dict(self._state)

    async def _connect_known_proxy(self) -> None:
        lights = self.config.get("lights") if isinstance(self.config.get("lights"), list) else []
        macs = list(dict.fromkeys(str(light["mac"]) for light in lights
                                 if isinstance(light, dict) and light.get("mac")))
        if not macs:
            raise SDKError("not_connected", "Pair a light before connecting to its mesh")
        self._proxy_attempt_at = time.monotonic()
        # A single connected fixture is the proxy for the whole mesh. Trying
        # candidates individually avoids treating a rejected multi-MAC attempt
        # as a usable connection. Retry only explicit connection rejections,
        # never a lighting command or an uncertain timed-out SDK request.
        for mac in macs[:3]:
            response = await self.call("connectProvisionDevice", {"macs": [mac], "timeout": 10})
            if response.get("completed") is True and response.get("success") is True:
                return
            if response.get("accepted") is False or response.get("success") is False:
                continue
            break
        self._state["connect_error"] = "The SDK could not connect to an available mesh proxy"
        raise SDKError("not_connected", self._state["connect_error"])

    async def call(self, method: str, params: dict[str, Any] | None = None, *, cancel_if=None) -> dict[str, Any]:
        entry = _catalog_method(method)
        if entry is None:
            raise SDKError("unknown_method", f"Unknown SDK method: {str(method)[:80]}")
        if not entry.get("callable", False):
            reason = entry.get("unsupportedReason")
            if reason:
                raise SDKError("unsupported_method", str(reason))
            raise SDKError("managed_method", f"{method} is managed by the bridge and cannot be called directly")
        if params is None:
            params = {}
        if not isinstance(params, dict):
            raise SDKError("invalid_argument", "params must be an object")
        if entry.get("requiresConfirm") and params.get("confirm") is not True:
            raise SDKError("confirmation_required", f"{method} requires params.confirm=true")
        allowed = {spec["name"] for spec in entry.get("params", [])} | {
            "confirm", "timeout", "device_ref", "device_refs", "fixture_ids", "macs", "firmware",
        }
        unknown = set(params) - allowed
        if unknown:
            raise SDKError("invalid_argument", "Unsupported parameter(s): " + ", ".join(sorted(unknown)[:8]))
        for spec in entry.get("params", []):
            if spec.get("kind") == "callback" and spec["name"] in params:
                raise SDKError("invalid_argument", "Callback parameters are installed by the bridge")
        timeout = params.get("timeout", entry.get("timeout", 30))
        if isinstance(timeout, bool) or not isinstance(timeout, (int, float)) or timeout <= 0:
            raise SDKError("invalid_argument", "timeout must be a positive number of seconds")
        timeout = float(timeout)
        # Cancellation methods intentionally have no _ota_active gate: they
        # must remain callable while the long OTA request awaits its callback.
        if method in OTA_METHODS:
            if self._ota_active:
                raise SDKError("busy", "A firmware operation is already running")
            timeout = min(timeout, _OTA_MAX_TIMEOUT)
        elif timeout > _NORMAL_MAX_TIMEOUT:
            raise SDKError("invalid_argument", f"timeout for {method} must be <= {int(_NORMAL_MAX_TIMEOUT)} seconds")
        if self._state_store is None:
            raise SDKError("not_ready", "SDK sequence state is not initialized")
        if method == "firmwareUpdate":
            # The installed 1.0.41 firmware service disconnects the mesh
            # network before firmwareUpdate. DisconnectNetwork is queued and
            # its accepted=True is not physical completion; the SDK FIFO
            # guarantees firmwareUpdate is sent after it. Do this before
            # marking OTA active, and do not reconnect a proxy afterwards.
            if cancel_if is not None and cancel_if():
                raise SDKError("cancelled_before_start", "Firmware update was cancelled before disconnect")
            disconnected = await self.call(
                "disconnectNetwork", {"timeout": min(timeout, 30.0)}
            )
            if disconnected.get("accepted") is not True:
                raise SDKError(
                    "disconnect_failed",
                    "The SDK rejected disconnectNetwork before firmwareUpdate",
                )
            if cancel_if is not None and cancel_if():
                raise SDKError("cancelled_before_start", "Firmware update was cancelled after disconnect")
        needs_proxy = (entry.get("category") in {"control", "effect", "query", "reset", "groups"}
                       and method != "getMenuInfoByHexCmd") or method == "updateOtaBle" or method == "bleReset"
        if needs_proxy and not self._state.get("connected"):
            # A failed startup already tried its candidates; report that
            # failure instead of immediately repeating the connection sweep.
            if self._state.get("connect_error") and time.monotonic() - self._proxy_attempt_at < 1:
                raise SDKError("not_connected", self._state["connect_error"])
            await self._connect_known_proxy()
        if cancel_if is not None and cancel_if():
            raise SDKError("cancelled_before_start", "Firmware update was cancelled before sending")
        reserve_count = _sequence_reserve_count(method, entry)
        sequence_start: int | None = None
        sequence_end: int | None = None
        if reserve_count:
            try:
                ledger_floor = (
                    _read_sdk_ledger_floor(self.home, self._net_key_hex)
                    if self._net_key_hex else 0
                )
                sequence_start, sequence_end = self._state_store.reserve_block(
                    reserve_count, minimum=ledger_floor
                )
            except MeshStateError as exc:
                raise SDKError("sequence_error", _scrub(exc)) from exc
            self._shared_iv = max(self._shared_iv, self._state_store.iv_index)
        worker_params = dict(params)
        if sequence_start is not None:
            worker_params["sequenceStart"] = sequence_start
            worker_params["sequenceEnd"] = sequence_end
        if method in OTA_METHODS:
            self._ota_active = True
            self._progress = {
                "active": True, "method": method, "percent": 0.0, "stage": "queued",
                "accepted": None, "completed": False, "success": None, "message": None,
                "updated_at": None,
            }
        try:
            result = await self._request({"op": "call", "method": method, "params": worker_params}, timeout=timeout + 5.0)
        except SDKError as exc:
            if method in OTA_METHODS and exc.code != "timeout":
                self._ota_active = False
            if method in OTA_METHODS and exc.code == "timeout":
                self._progress.update({
                    "active": True, "stage": "timeout", "completed": False,
                    "message": "Firmware result callback did not arrive before the deadline",
                })
            raise
        if not isinstance(result, dict):
            result = {"value": result}
        result = dict(result)
        result.setdefault("method", method)
        result["transport"] = "sdk"
        if method == "connectProvisionDevice":
            connected = result.get("completed") is True and result.get("success") is True
            self._state["connected"] = connected
            self._state["connect_error"] = None if connected else "The SDK did not confirm the proxy connection"
        elif method == "disconnectNetwork" and result.get("accepted") is not False:
            self._state["connected"] = False
        if method in OTA_METHODS:
            self._ota_active = False
            if isinstance(result.get("progress"), dict):
                self._progress = dict(result["progress"])
            else:
                self._progress.update({
                    "active": False,
                    "stage": "result",
                    "completed": True,
                    "success": result.get("success"),
                    "message": result.get("message"),
                })
        if isinstance(result.get("private_config_path"), str):
            self._config_path = Path(result["private_config_path"])
        self._state["last_call"] = {
            "method": method,
            "at": time.time(),
            "accepted": result.get("accepted"),
            "completed": result.get("completed"),
            "success": result.get("success"),
        }
        return result


    def _advance_shared_from_ledger(self) -> None:
        """Advance the shared floor past the SDK's final mirrored high-water.

        The worker writes its conservative high-water before returning from a
        call; reading it here prevents the native transport from reusing a
        sequence the SDK may have consumed beyond its reserved block.
        """
        store = self._state_store
        if store is None or not self._net_key_hex:
            return
        ledger = _read_sdk_ledger_floor(self.home, self._net_key_hex)
        if ledger <= 0:
            return
        try:
            store.reserve_block(1, minimum=ledger)
        except MeshStateError as exc:
            raise SDKError("sequence_error", _scrub(exc)) from exc
        self._shared_iv = max(self._shared_iv, store.iv_index)

    async def snapshot(self) -> dict[str, Any]:
        if not self.running:
            return {"running": False}
        result = await self._request({"op": "snapshot"}, timeout=5)
        return dict(result, running=True)

    async def stop(self, force: bool = False) -> dict[str, Any]:
        if self._ota_active and not force:
            raise SDKError("busy", "A firmware operation is still running; refusing to stop the SDK")
        if self._proc is None:
            self._state["state"] = "stopped"
            return dict(self._state)
        self._stopping = True
        busy = False
        try:
            if self.running:
                try:
                    await self._request({"op": "stop", "force": bool(force)}, timeout=15)
                except SDKError as exc:
                    if exc.code == "busy":
                        busy = True
                        raise
                except Exception:
                    pass
        finally:
            if busy:
                self._stopping = False
            else:
                await self._shutdown(force=force)
                if self._state_store is not None:
                    self._advance_shared_from_ledger()
                self._state_store = None
        self._state = {
            "backend": "sdk",
            "state": "disconnected",
            "error": None,
            "initialized": False,
            "initCallback": None,
            "worker": None,
            "proxy": None,
            "connected": False,
            "connect_error": None,
        }
        return dict(self._state)

    # ------------------------------------------------------------------
    # process / runtime
    # ------------------------------------------------------------------
    def _prepare_directories(self) -> None:
        for directory in (
            self.home,
            self._runtime,
            self._runtime / "bin",
            self._runtime / "sdk-home",
            self._runtime / "sdk-home" / "Library",
            self._runtime / "sdk-home" / "Library" / "Preferences",
            self._runtime / "sdk-home" / "Library" / "Application Support",
            self._runtime / "sdk-home" / "Library" / "Caches",
            self._runtime / "sdk-home" / "Library" / "Logs",
            self._runtime / "sdk-home" / "Documents",
            self._runtime / "tmp",
            self._runtime / "dumps",
        ):
            directory.mkdir(parents=True, exist_ok=True)
            try:
                os.chmod(directory, 0o700)
            except OSError:
                pass

    def _make_launcher(self, python: Path) -> Path:
        """Isolate the NSUserDefaults domain without breaking a signed bundle.

        A plain stand-alone Python executable gets a symlink with a dedicated
        name; its NSUserDefaults domain becomes "amaran-sdk-python3.11".  A
        bundled launch engine (for example AMARAN_PYTHON=.../Contents/MacOS/
        amaran-engine) must be launched at its real path so its Info.plist,
        NSBluetoothAlwaysUsageDescription and embedded Python runtime remain
        discoverable.  Its bundle identifier is already separate from the
        original amaran Desktop app.
        """
        path_text = str(python)
        if ".app/Contents/" in path_text or path_text.endswith("/amaran-engine"):
            return python
        launcher = self._runtime / "bin" / WORKER_NAME
        try:
            if launcher.is_symlink() or launcher.exists():
                launcher.unlink()
            os.symlink(str(python), str(launcher))
            return launcher
        except OSError:
            return python

    def _worker_env(self, sdk_path: Path) -> dict[str, str]:
        sdk_home = self._runtime / "sdk-home"
        env = os.environ.copy()
        env.pop("AMARAN_SDK_EPHEMERAL_KEYS", None)
        env.update({
            "AMARAN_SDK_WORKER": "1",
            "AMARAN_HOME": str(self.home),
            "AMARAN_SDK_PATH": str(sdk_path),
            "AMARAN_SDK_DEFAULTS_DOMAIN": WORKER_NAME,
            "CFFIXED_USER_HOME": str(sdk_home),
            "HOME": str(sdk_home),
            "TMPDIR": str(self._runtime / "tmp"),
            "PYTHONNOUSERSITE": "1",
            "PYTHONDONTWRITEBYTECODE": "1",
            "PYTHONUNBUFFERED": "1",
            "PYTHONIOENCODING": "utf-8",
        })
        for variable in ("PYTHONPATH", "PYTHONHOME", "PYTHONSTARTUP", "PYTHONEXECUTABLE", "__PYVENV_LAUNCHER__"):
            env.pop(variable, None)
        return env

    # ------------------------------------------------------------------
    # worker wire
    # ------------------------------------------------------------------
    async def _request(self, payload: dict[str, Any], timeout: float) -> dict[str, Any]:
        proc = self._proc
        if proc is None or proc.returncode is not None:
            raise SDKError("not_ready", "The SDK worker is not running")
        self._seq += 1
        ident = self._seq
        loop = asyncio.get_running_loop()
        future: asyncio.Future[dict[str, Any]] = loop.create_future()
        method = payload.get("method") if isinstance(payload.get("method"), str) else None
        self._pending[ident] = (future, method, time.monotonic())
        request = dict(payload)
        request["id"] = ident
        try:
            raw = (json.dumps(request, ensure_ascii=False, separators=(",", ":")) + "\n").encode("utf-8")
        except (TypeError, ValueError) as exc:
            self._pending.pop(ident, None)
            raise SDKError("invalid_argument", "SDK request is not JSON-serializable: " + _scrub(exc))
        if len(raw) > MAX_FRAME:
            self._pending.pop(ident, None)
            raise SDKError("frame_too_large", "SDK request exceeds the frame limit")
        try:
            async with self._stdin_lock:
                if proc.stdin is None:
                    raise SDKError("not_ready", "The SDK worker stdin is closed")
                proc.stdin.write(raw)
                await proc.stdin.drain()
        except (BrokenPipeError, ConnectionError, OSError) as exc:
            self._pending.pop(ident, None)
            raise SDKError("worker_exited", "The SDK worker stopped: " + _scrub(exc))
        waiter = asyncio.ensure_future(asyncio.wait_for(asyncio.shield(future), timeout))

        def cleanup(task: asyncio.Future[Any]) -> None:
            if task.cancelled():
                self._pending.pop(ident, None)
                return
            exc = task.exception()
            if isinstance(exc, asyncio.TimeoutError):
                self._pending.pop(ident, None)

        waiter.add_done_callback(cleanup)
        try:
            return await asyncio.shield(waiter)
        except asyncio.TimeoutError:
            raise SDKError("timeout", f"{method or 'SDK operation'} did not complete before its deadline")

    async def _read_stdout(self) -> None:
        proc = self._proc
        if proc is None or proc.stdout is None:
            return
        while True:
            try:
                line = await proc.stdout.readline()
            except (asyncio.LimitOverrunError, ValueError):
                self._fatal = "The SDK worker produced an oversized protocol line"
                self._ready.set()
                break
            except asyncio.CancelledError:
                raise
            except Exception as exc:
                self._fatal = "The SDK worker protocol failed: " + _scrub(exc)
                self._ready.set()
                break
            if not line:
                break
            try:
                message = json.loads(line.decode("utf-8"))
            except (UnicodeDecodeError, json.JSONDecodeError):
                continue
            if not isinstance(message, dict):
                continue
            if "event" in message:
                self._handle_event(message)
                continue
            ident = message.get("id")
            item = self._pending.pop(ident, None) if isinstance(ident, int) else None
            if item is None:
                continue
            future, method, _started = item
            if future.done():
                continue
            if message.get("ok") is True:
                result = message.get("result")
                if not isinstance(result, dict):
                    result = {"value": result}
                future.set_result(result)
            else:
                error = message.get("error") if isinstance(message.get("error"), dict) else {}
                code = _map_error_code(str(error.get("code") or "operation_failed"))
                text = _scrub(error.get("message") or "The SDK operation failed")
                future.set_exception(SDKError(code, text))
        await self._handle_worker_exit()

    def _handle_event(self, message: dict[str, Any]) -> None:
        event = str(message.get("event") or "")
        data = message.get("data")
        if event == "ready":
            self._ready.set()
            return
        if event == "fatal":
            self._fatal = _scrub((data or {}).get("message") if isinstance(data, dict) else data)
            self._ready.set()
            return
        if event == "state" and isinstance(data, dict):
            self._state["worker"] = data
            self._state["initialized"] = data.get("initialized")
            self._state["initCallback"] = data.get("initCallback")
            return
        if event == "proxy" and isinstance(data, dict):
            self._state["proxy"] = data
            if data.get("connected"):
                self._state["connected"] = True
            elif data.get("connected") is False:
                self._state["connected"] = False
            return
        if event == "progress" and isinstance(data, dict):
            self._progress = dict(data)
            self._state["progress"] = dict(data)
            return
        if event == "iv_index" and isinstance(data, dict):
            try:
                iv = int(data.get("ivIndex"))
            except (TypeError, ValueError):
                return
            if iv <= self._shared_iv:
                return
            store = self._state_store
            if store is None:
                return
            try:
                store.set_iv_index(iv)
            except MeshStateError:
                return
            self._shared_iv = max(self._shared_iv, store.iv_index)
            self._state["ivIndex"] = self._shared_iv
            return
        if event == "ota_result" and isinstance(data, dict):
            self._ota_active = False
            payload = data.get("progress") if isinstance(data.get("progress"), dict) else None
            if payload:
                self._progress = dict(payload)
            else:
                self._progress.update({
                    "active": False,
                    "stage": "result",
                    "completed": True,
                    "success": data.get("success"),
                    "message": data.get("message"),
                })
            self._state["last_ota_result"] = {
                "method": message.get("method"),
                "success": data.get("success"),
                "completed": data.get("completed"),
                "message": data.get("message"),
            }
            return

    async def _drain_stderr(self) -> None:
        proc = self._proc
        if proc is None or proc.stderr is None:
            return
        log_path = self._runtime / "sdk-worker.log"
        log_file = None
        if os.environ.get("AMARAN_SDK_DEBUG", "").strip() in ("1", "true", "yes"):
            try:
                log_file = open(log_path, "ab", buffering=0)
                os.chmod(log_path, 0o600)
            except OSError:
                log_file = None
        try:
            while True:
                try:
                    chunk = await proc.stderr.read(4096)
                except asyncio.CancelledError:
                    raise
                except Exception:
                    break
                if not chunk:
                    break
                self._stderr_tail = (self._stderr_tail + chunk.decode("utf-8", "replace"))[-16384:]
                if log_file is not None:
                    with contextlib.suppress(OSError):
                        log_file.write(chunk)
        finally:
            if log_file is not None:
                with contextlib.suppress(OSError):
                    log_file.close()

    async def _handle_worker_exit(self) -> None:
        proc = self._proc
        code = proc.returncode if proc is not None else None
        reason = "The SDK worker stopped" + (f" (exit {code})" if code is not None else "")
        for future, _method, _started in list(self._pending.values()):
            if not future.done():
                future.set_exception(SDKError("worker_exited", reason))
        self._pending.clear()
        self._ota_active = False
        if not self._ready.is_set():
            self._fatal = reason
            self._ready.set()
        if not self._stopping:
            try:
                self._advance_shared_from_ledger()
            except SDKError:
                pass
            self._state.update({
                "state": "error",
                "error": reason,
            })
            self._progress.update({
                "active": False,
                "stage": "worker_exited",
                "completed": False,
                "success": False,
                "message": reason,
            })

    async def _shutdown(self, force: bool = False) -> None:
        proc = self._proc
        if proc is None:
            return
        self._stopping = True
        with contextlib.suppress(Exception):
            if proc.stdin is not None:
                proc.stdin.close()
        if proc.returncode is None:
            try:
                await asyncio.wait_for(proc.wait(), timeout=3 if not force else 2)
            except asyncio.TimeoutError:
                with contextlib.suppress(ProcessLookupError):
                    proc.terminate()
                try:
                    await asyncio.wait_for(proc.wait(), timeout=2)
                except asyncio.TimeoutError:
                    with contextlib.suppress(ProcessLookupError):
                        proc.kill()
                    with contextlib.suppress(Exception):
                        await proc.wait()
        for task in list(self._reader_tasks):
            if not task.done():
                task.cancel()
        if self._reader_tasks:
            await asyncio.gather(*self._reader_tasks, return_exceptions=True)
        self._reader_tasks = []
        self._proc = None
        self._pending.clear()
        self._ota_active = False
        self._ready.clear()
        self._stopping = False


def _map_error_code(code: str) -> str:
    return {
        "ETIMEDOUT": "timeout",
        "EBUSY": "busy",
        "ENOTREADY": "not_ready",
        "EUNKNOWN": "unknown_method",
        "EMANAGED": "managed_method",
        "EUNSUPPORTED": "unsupported_method",
        "ECONFIRM": "confirmation_required",
        "EDEVICE_REF": "device_ref_required",
        "EFIRMWARE": "firmware_path",
        "EINVALID": "invalid_argument",
        "ECONFLICT": "conflict",
        "EOVERFLOW": "range_overflow",
        "EIDENTITY": "identity_mismatch",
        "ESDK": "sdk_missing",
        "EINIT": "sdk_init",
        "ECONNECT": "connect_failed",
        "EDISCONNECT": "disconnect_failed",
        "ECALL": "operation_failed",
        "ECALLBACK": "callback_failed",
        "ESEQUENCE": "sequence_error",
        "ESEQUENCE_CONFLICT": "sequence_reservation",
        "ENOTFOUND": "not_found",
    }.get(code, code.lower() or "operation_failed")
