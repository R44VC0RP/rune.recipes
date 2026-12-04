"""Local application protocol shared by the command line and Rune client."""

import json
import os
import socket
import subprocess
import sys
import time
from pathlib import Path

MAX_FRAME = 1024 * 1024


def app_home() -> Path:
    return Path(os.environ.get("AMARAN_HOME", Path.home() / "Library/Application Support/Glam"))


class RemoteError(RuntimeError):
    def __init__(self, code: str, message: str):
        super().__init__(message)
        self.code = code


def request(action: str, args: dict | None = None, *, home: Path | None = None,
            timeout: float = 45) -> object:
    if not isinstance(action, str) or not action:
        raise ValueError("Action must be a non-empty string")
    if args is not None and not isinstance(args, dict):
        raise ValueError("args must be an object")
    path = (home or app_home()) / "control.sock"
    frame = json.dumps({"id": time.monotonic_ns(), "action": action, "args": args or {}},
                       allow_nan=False).encode() + b"\n"
    if len(frame) > MAX_FRAME:
        raise ValueError("Request exceeds the 1 MiB limit")
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as conn:
        conn.settimeout(timeout)
        conn.connect(str(path))
        conn.sendall(frame)
        with conn.makefile("rb") as reader:
            raw = reader.readline(MAX_FRAME + 1)
        if len(raw) > MAX_FRAME or not raw.endswith(b"\n"):
            raise RemoteError("invalid_response", "Control engine returned an invalid response")
    response = json.loads(raw)
    if not response.get("ok"):
        error = response.get("error", {})
        raise RemoteError(error.get("code", "error"), error.get("message", "Request failed"))
    return response.get("result")


def start_daemon(home: Path | None = None) -> dict:
    home = home or app_home()
    try:
        return request("ping", home=home, timeout=1)
    except (OSError, RemoteError):
        pass
    home.mkdir(parents=True, exist_ok=True, mode=0o700)
    home.chmod(0o700)
    env = dict(os.environ, AMARAN_HOME=str(home))
    engine_app = os.environ.get("AMARAN_ENGINE_APP")
    if not engine_app and sys.platform == "darwin":
        executable = Path(sys.executable).resolve()
        for parent in executable.parents:
            if parent.suffix == ".app":
                nested = parent / "Contents/Helpers/Glam Engine.app"
                if nested.is_dir():
                    engine_app = str(nested)
                elif (parent / "Contents/MacOS/amaran-engine").resolve() == executable:
                    engine_app = str(parent)
                break
    fd = os.open(home / "engine.log", os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600)
    with os.fdopen(fd, "ab") as log:
        command = [sys.executable, "-m", "amaran_cli.daemon", "--home", str(home)]
        if engine_app:
            # LaunchServices attributes Bluetooth permission to our signed helper,
            # rather than the terminal/agent app that happens to invoke the CLI.
            command = ["/usr/bin/open", "-g", "-n", "-a", engine_app,
                       "--env", f"AMARAN_HOME={home}", "--stderr", str(home / "engine.log"),
                       "--args", "-m", "amaran_cli.daemon", "--home", str(home)]
        child = subprocess.Popen(command,
                                 stdin=subprocess.DEVNULL, stdout=log, stderr=log,
                                 start_new_session=True, env=env)
    # A bounded readiness handshake, not a long-running status monitor.
    end = time.monotonic() + 8
    while time.monotonic() < end:
        try:
            return request("ping", home=home, timeout=0.25)
        except (OSError, RemoteError):
            status = child.poll()
            if status is not None and (not engine_app or status != 0):
                # A concurrent launch may have won the lock.
                try:
                    return request("ping", home=home, timeout=0.5)
                except (OSError, RemoteError):
                    raise RemoteError("startup_failed", "Control engine did not start; inspect its private engine.log") from None
            time.sleep(0.05)
    raise RemoteError("startup_timeout", "Control engine did not become ready within eight seconds")
